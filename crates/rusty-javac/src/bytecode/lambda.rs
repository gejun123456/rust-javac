use crate::bytecode::codegen::{ClassMemberTables, CodegenCtx};
use crate::bytecode::expr_gen;
use crate::bytecode::local_var::return_opcode;
use crate::bytecode::nest_bridges::NestBridgeTable;
use crate::call_resolver::{ClassCatalog, MethodRef};
use crate::classfile::{ClassFileWriter, MethodWriter};
use crate::hir::infer::{self, TypeEnvironment};
use crate::hir::{Body, CapturedField, Expr, ExprId, LambdaBody, LambdaParam, TypeDecl};
use crate::ty::MethodSig;
use crate::ty::Ty;
use rust_asm::insn::{BootstrapArgument, Handle};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const LAMBDA_METAFACTORY: &str = "java/lang/invoke/LambdaMetafactory";
const METAFACTORY_NAME: &str = "metafactory";
const METAFACTORY_DESC: &str = "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodHandle;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;";
const ALT_METAFACTORY_DESC: &str = "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;[Ljava/lang/Object;)Ljava/lang/invoke/CallSite;";
const OBJECT_DESCRIPTOR: &str = "Ljava/lang/Object;";
const SUPPLIER_INTERFACE: &str = "java/util/function/Supplier";
const FUNCTION_INTERFACE: &str = "java/util/function/Function";
const BIFUNCTION_INTERFACE: &str = "java/util/function/BiFunction";

pub(crate) type LambdaTable = HashMap<ExprId, LambdaInfo>;

#[derive(Clone)]
pub(crate) struct LambdaInfo {
    pub sam_method_name: String,
    pub sam_method_type: String,
    pub instantiated_method_type: String,
    pub factory_method_descriptor: String,
    pub synthetic_method_handle: Handle,
    pub captured_locals: Vec<CapturedField>,
    pub captures_this: bool,
    pub serializable: bool,
    pub markers: Vec<String>,
    pub bridges: Vec<String>,
    pub receiver_capture: Option<(ustr::Ustr, ExprId, Ty)>,
}

pub(crate) fn emit_body_lambda_methods(
    writer: &mut ClassFileWriter,
    type_decl: &TypeDecl,
    super_name: &str,
    catalog: &ClassCatalog,
    owner_body: &Body,
    owner_name: &str,
    counter: &mut u32,
    bridges: Option<&Rc<RefCell<NestBridgeTable>>>,
    members: &ClassMemberTables<'_>,
) -> LambdaTable {
    let mut lambdas = LambdaTable::new();
    let mut pending = Vec::new();
    for (expr_id, expr) in owner_body.exprs.iter() {
        let Expr::Lambda {
            params,
            body,
            captured_locals,
            captures_this,
            ..
        } = expr
        else {
            continue;
        };

        let inferred = inferred_lambda_return_type(
            type_decl,
            super_name,
            catalog,
            owner_body,
            captured_locals,
            params,
            body,
        );
        let is_void_expr = matches!(body, LambdaBody::Expr(_)) && inferred.is_none();
        let target =
            FunctionalInterfaceTarget::from_expr(expr, catalog, params.len(), is_void_expr);
        let target_ty = match expr {
            Expr::Lambda { target_ty, .. } => target_ty.as_ref(),
            _ => None,
        };
        let receiver_capture = match expr {
            Expr::Lambda {
                reference:
                    Some(crate::hir::LambdaReference::BoundMethod {
                        receiver,
                        capture: Some(capture),
                        ..
                    }),
                ..
            } => Some((capture.name, *receiver, capture.ty.clone())),
            _ => None,
        };
        // Invocation inference can leave its functional intersection on a
        // method variable rather than materializing a Ty::Intersection.
        let bounds = match target_ty {
            Some(Ty::Intersection(bounds) | Ty::TypeVar(_, bounds)) => bounds.iter().collect::<Vec<_>>(),
            Some(ty) => vec![ty],
            None => Vec::new(),
        };
        let serializable = bounds
            .iter()
            .any(|ty| catalog.is_subtype(&ty.internal_name(), "java/io/Serializable"));
        let mut markers = Vec::new();
        let overall_sam = target_ty.and_then(|ty| catalog.functional_method_for_type(ty));
        let mut bridge_descriptors = Vec::new();
        if let Some(ty) = target_ty {
            bridge_descriptors = catalog
                .functional_bridge_descriptors(ty)
                .into_iter()
                .filter(|descriptor| *descriptor != target.method_type)
                .collect();
        }
        for bound in &bounds {
            let name = bound.internal_name();
            if name != target.interface
                && name != "java/io/Serializable"
                && catalog.is_interface(&name)
                && !markers.contains(&name)
            {
                markers.push(name.clone());
            }
            if let Some(sam) = catalog.functional_method_for_type(bound)
                && sam.name == target.method_name
                && overall_sam.as_ref().is_some_and(|overall| sam.params.len() == overall.params.len()
                    && sam.params.iter().zip(&overall.params).all(|(a, b)| a.erasure() == b.erasure()))
                && sam.descriptor != target.method_type
                && !bridge_descriptors.contains(&sam.descriptor)
            {
                bridge_descriptors.push(sam.descriptor);
            }
        }
        let synthetic_name = synthetic_lambda_name(owner_name, counter);
        let synthetic_return_type = target.return_type.clone();
        let captured_descriptors: String = captured_locals
            .iter()
            .map(|capture| capture.ty.erasure().descriptor())
            .collect();
        let param_descriptors = erased_param_descriptors(params);
        let return_descriptor = synthetic_return_type.erasure().descriptor();
        let synthetic_method_descriptor =
            format!("({captured_descriptors}{param_descriptors}){return_descriptor}");
        let instantiated_method_type = format!("({param_descriptors}){return_descriptor}");
        let this_descriptor = if *captures_this {
            Ty::Class(type_decl.name).descriptor()
        } else {
            String::new()
        };
        let factory_method_descriptor = format!(
            "({this_descriptor}{captured_descriptors})L{};",
            target.interface
        );
        let reference_kind = if *captures_this {
            rust_asm::constants::REF_INVOKE_SPECIAL
        } else {
            rust_asm::constants::REF_INVOKE_STATIC
        };
        let synthetic_method_handle = Handle {
            reference_kind,
            owner: type_decl.name.to_string(),
            name: synthetic_name.clone(),
            descriptor: synthetic_method_descriptor.clone(),
            is_interface: matches!(type_decl.kind, crate::hir::TypeDeclKind::Interface),
        };

        pending.push((expr_id, synthetic_return_type));

        lambdas.insert(
            expr_id,
            LambdaInfo {
                sam_method_name: target.method_name,
                sam_method_type: target.method_type,
                instantiated_method_type,
                factory_method_descriptor,
                synthetic_method_handle,
                captured_locals: captured_locals.clone(),
                captures_this: *captures_this,
                serializable,
                markers,
                bridges: bridge_descriptors,
                receiver_capture,
            },
        );
    }
    // Nested lambda bodies need the same complete factory table as ordinary
    // method bodies. Register every handle before emitting any synthetic body.
    for (expr_id, return_type) in pending {
        let Expr::Lambda {
            params,
            body,
            captured_locals,
            captures_this,
            ..
        } = &owner_body.exprs[expr_id]
        else {
            unreachable!()
        };
        let info = &lambdas[&expr_id];
        emit_synthetic_lambda_method(
            writer,
            type_decl,
            super_name,
            catalog,
            owner_body,
            bridges,
            &lambdas,
            LambdaMethod {
                name: &info.synthetic_method_handle.name,
                descriptor: &info.synthetic_method_handle.descriptor,
                return_type: &return_type,
                captured_locals,
                captures_this: *captures_this,
                params,
                body,
            },
            members,
        );
    }
    lambdas
}

pub(crate) fn emit_invokedynamic(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    expr_id: ExprId,
) {
    let Some(info) = ctx.lambdas.get(&expr_id).cloned() else {
        ctx.writer
            .visit_error("missing lambda factory metadata".to_owned());
        mw.visit_insn(rust_asm::opcodes::ACONST_NULL);
        return;
    };

    if info.captures_this {
        mw.visit_var_insn(rust_asm::opcodes::ALOAD, 0);
    }
    for capture in &info.captured_locals {
        if let Some((name, expr, _)) = &info.receiver_capture
            && *name == capture.name
        {
            expr_gen::gen_expr(mw, ctx, body, *expr);
            // Retain the evaluated receiver's verifier type without casting
            // Objects.requireNonNull's erased Object result back to that type.
            mw.visit_insn(rust_asm::opcodes::DUP);
            // Modern javac attributes the eager bound-reference null check to
            // its qualifier, rather than the preceding invocation in a chain.
            // The Java 8 profile retains the historical JDK 8 source positions.
            if ctx.writer.major_version() > 52 && let Some(line) = body.expr_lines.get(&expr_id).copied() {
                let check = crate::classfile::Label::new();
                mw.visit_label(check);
                mw.visit_line_number(line, check);
            }
            mw.visit_method_insn(
                rust_asm::opcodes::INVOKESTATIC,
                "java/util/Objects",
                "requireNonNull",
                "(Ljava/lang/Object;)Ljava/lang/Object;",
                false,
            );
            mw.visit_insn(rust_asm::opcodes::POP);
        } else {
            expr_gen::values::emit_name(mw, ctx, capture.name);
        }
    }

    emit_factory(mw, &info);
}

fn emit_factory(mw: &mut MethodWriter, info: &LambdaInfo) {
    let alternate = info.serializable || !info.markers.is_empty() || !info.bridges.is_empty();
    let bootstrap_method = Handle {
        reference_kind: rust_asm::constants::REF_INVOKE_STATIC,
        owner: LAMBDA_METAFACTORY.to_string(),
        name: if alternate {
            "altMetafactory"
        } else {
            METAFACTORY_NAME
        }
        .to_string(),
        descriptor: if alternate {
            ALT_METAFACTORY_DESC
        } else {
            METAFACTORY_DESC
        }
        .to_string(),
        is_interface: false,
    };
    let mut bootstrap_args = vec![
        BootstrapArgument::MethodType(info.sam_method_type.clone()),
        BootstrapArgument::Handle(info.synthetic_method_handle.clone()),
        BootstrapArgument::MethodType(info.instantiated_method_type.clone()),
    ];
    if alternate {
        let flags = i32::from(info.serializable)
            | if info.markers.is_empty() { 0 } else { 2 }
            | if info.bridges.is_empty() { 0 } else { 4 };
        bootstrap_args.push(BootstrapArgument::Integer(flags));
        if !info.markers.is_empty() {
            bootstrap_args.push(BootstrapArgument::Integer(info.markers.len() as i32));
            bootstrap_args.extend(info.markers.iter().cloned().map(BootstrapArgument::Class));
        }
        if !info.bridges.is_empty() {
            bootstrap_args.push(BootstrapArgument::Integer(info.bridges.len() as i32));
            bootstrap_args.extend(
                info.bridges
                    .iter()
                    .cloned()
                    .map(BootstrapArgument::MethodType),
            );
        }
    }

    mw.visit_invoke_dynamic_insn(
        &info.sam_method_name,
        &info.factory_method_descriptor,
        bootstrap_method,
        &bootstrap_args,
    );
}

pub(crate) fn emit_deserializer(writer: &mut ClassFileWriter, mut lambdas: Vec<LambdaInfo>) {
    lambdas.retain(|info| info.serializable);
    if lambdas.is_empty() {
        return;
    }
    lambdas.sort_by(|a, b| {
        a.synthetic_method_handle
            .name
            .cmp(&b.synthetic_method_handle.name)
    });
    let serialized = "java/lang/invoke/SerializedLambda";
    let mut mw = writer.visit_method(
        0x0002 | 0x0008 | 0x1000,
        "$deserializeLambda$",
        "(Ljava/lang/invoke/SerializedLambda;)Ljava/lang/Object;",
    );
    mw.visit_code();
    for info in lambdas {
        let factory = crate::ty::descriptor::method_descriptor_to_sig(
            "factory",
            &info.factory_method_descriptor,
        )
        .unwrap();
        let next = crate::classfile::Label::new();
        let handle = &info.synthetic_method_handle;
        for (getter, expected) in [
            ("getCapturingClass", handle.owner.as_str()),
            ("getImplClass", handle.owner.as_str()),
            ("getImplMethodName", handle.name.as_str()),
            ("getImplMethodSignature", handle.descriptor.as_str()),
            (
                "getFunctionalInterfaceClass",
                factory.return_type.internal_name().as_str(),
            ),
            (
                "getFunctionalInterfaceMethodName",
                info.sam_method_name.as_str(),
            ),
            (
                "getFunctionalInterfaceMethodSignature",
                info.sam_method_type.as_str(),
            ),
            (
                "getInstantiatedMethodType",
                info.instantiated_method_type.as_str(),
            ),
        ] {
            mw.visit_ldc_insn_string(expected);
            mw.visit_var_insn(rust_asm::opcodes::ALOAD, 0);
            mw.visit_method_insn(
                rust_asm::opcodes::INVOKEVIRTUAL,
                serialized,
                getter,
                "()Ljava/lang/String;",
                false,
            );
            mw.visit_method_insn(
                rust_asm::opcodes::INVOKEVIRTUAL,
                "java/lang/String",
                "equals",
                "(Ljava/lang/Object;)Z",
                false,
            );
            mw.visit_jump_insn(rust_asm::opcodes::IFEQ, next);
        }
        for (getter, expected) in [
            ("getImplMethodKind", handle.reference_kind as i32),
            ("getCapturedArgCount", factory.params.len() as i32),
        ] {
            mw.visit_var_insn(rust_asm::opcodes::ALOAD, 0);
            mw.visit_method_insn(
                rust_asm::opcodes::INVOKEVIRTUAL,
                serialized,
                getter,
                "()I",
                false,
            );
            mw.visit_ldc_insn_int(expected);
            mw.visit_jump_insn(rust_asm::opcodes::IF_ICMPNE, next);
        }
        for (index, ty) in factory.params.iter().enumerate() {
            mw.visit_var_insn(rust_asm::opcodes::ALOAD, 0);
            mw.visit_ldc_insn_int(index as i32);
            mw.visit_method_insn(
                rust_asm::opcodes::INVOKEVIRTUAL,
                serialized,
                "getCapturedArg",
                "(I)Ljava/lang/Object;",
                false,
            );
            expr_gen::cast(&mut mw, &Ty::object(), ty);
        }
        emit_factory(&mut mw, &info);
        mw.visit_insn(rust_asm::opcodes::ARETURN);
        mw.visit_label(next);
    }
    mw.visit_type_insn(rust_asm::opcodes::NEW, "java/lang/IllegalArgumentException");
    mw.visit_insn(rust_asm::opcodes::DUP);
    mw.visit_ldc_insn_string("Invalid lambda deserialization");
    mw.visit_method_insn(
        rust_asm::opcodes::INVOKESPECIAL,
        "java/lang/IllegalArgumentException",
        "<init>",
        "(Ljava/lang/String;)V",
        false,
    );
    mw.visit_insn(rust_asm::opcodes::ATHROW);
    mw.visit_maxs(0, 0);
    mw.visit_end(writer);
}

struct FunctionalInterfaceTarget {
    interface: String,
    method_name: String,
    method_type: String,
    return_type: Ty,
}

impl FunctionalInterfaceTarget {
    fn from_expr(
        expr: &Expr,
        catalog: &ClassCatalog,
        param_count: usize,
        is_void_expr: bool,
    ) -> Self {
        if let Expr::Lambda {
            target_ty: Some(ty),
            ..
        } = expr
            && let Some(instantiated) = catalog.functional_method_for_type(ty)
        {
            let bounds = match ty {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds.as_slice(),
                other => std::slice::from_ref(other),
            };
            if let Some((interface, raw_method)) = bounds.iter().find_map(|bound| {
                let name = bound.internal_name();
                catalog.methods_in_hierarchy(&name, &instantiated.name).into_iter()
                    .find(|raw| raw.owner == instantiated.owner && raw.name == instantiated.name
                        && raw.descriptor == instantiated.descriptor)
                    .map(|raw| (name, raw))
            }) {
                return Self::from_functional_method(&interface, &raw_method, instantiated);
            }
        }

        Self::fallback_for_param_count(param_count, is_void_expr)
    }

    fn from_functional_method(
        interface: &str,
        raw_method: &MethodRef,
        instantiated: MethodRef,
    ) -> Self {
        Self {
            interface: interface.to_string(),
            method_name: raw_method.name.clone(),
            method_type: raw_method.descriptor.clone(),
            return_type: instantiated.return_ty.erasure(),
        }
    }

    fn fallback_for_param_count(param_count: usize, is_void_expr: bool) -> Self {
        if is_void_expr {
            return match param_count {
                0 => Self {
                    interface: "java/lang/Runnable".to_string(),
                    method_name: "run".to_string(),
                    method_type: "()V".to_string(),
                    return_type: Ty::Void,
                },
                1 => Self {
                    interface: "java/util/function/Consumer".to_string(),
                    method_name: "accept".to_string(),
                    method_type: format!("({})V", OBJECT_DESCRIPTOR),
                    return_type: Ty::Void,
                },
                _ => Self {
                    interface: "java/util/function/BiConsumer".to_string(),
                    method_name: "accept".to_string(),
                    method_type: format!("({}{})V", OBJECT_DESCRIPTOR, OBJECT_DESCRIPTOR),
                    return_type: Ty::Void,
                },
            };
        }
        match param_count {
            0 => Self {
                interface: SUPPLIER_INTERFACE.to_string(),
                method_name: "get".to_string(),
                method_type: format!("(){}", OBJECT_DESCRIPTOR),
                return_type: Ty::object(),
            },
            1 => Self {
                interface: FUNCTION_INTERFACE.to_string(),
                method_name: "apply".to_string(),
                method_type: format!("({}){}", OBJECT_DESCRIPTOR, OBJECT_DESCRIPTOR),
                return_type: Ty::object(),
            },
            _ => Self {
                interface: BIFUNCTION_INTERFACE.to_string(),
                method_name: "apply".to_string(),
                method_type: format!(
                    "({}{}){}",
                    OBJECT_DESCRIPTOR, OBJECT_DESCRIPTOR, OBJECT_DESCRIPTOR
                ),
                return_type: Ty::object(),
            },
        }
    }
}

struct LambdaMethod<'a> {
    name: &'a str,
    descriptor: &'a str,
    return_type: &'a Ty,
    captured_locals: &'a [CapturedField],
    captures_this: bool,
    params: &'a [LambdaParam],
    body: &'a LambdaBody,
}

fn emit_synthetic_lambda_method(
    writer: &mut ClassFileWriter,
    type_decl: &TypeDecl,
    super_name: &str,
    catalog: &ClassCatalog,
    owner_body: &Body,
    bridges: Option<&Rc<RefCell<NestBridgeTable>>>,
    lambdas: &LambdaTable,
    lambda: LambdaMethod<'_>,
    members: &ClassMemberTables<'_>,
) {
    let mut access_flags = crate::classfile::ACC_PRIVATE | crate::classfile::ACC_SYNTHETIC;
    if !lambda.captures_this {
        access_flags |= crate::classfile::ACC_STATIC;
    }
    let mut mw = writer.visit_method(access_flags, lambda.name, lambda.descriptor);
    mw.visit_code();

    let mut ctx = CodegenCtx::with_class_members(writer, type_decl.name, catalog, members);
    ctx.set_super_name(ustr::Ustr::from(super_name));
    ctx.set_anonymous_info(type_decl.anonymous.as_ref());
    ctx.bridges = bridges.cloned();
    ctx.lambdas = lambdas.clone();
    begin_lambda_method(
        &mut mw,
        &mut ctx,
        type_decl,
        lambda.return_type,
        lambda.captures_this,
        lambda.captured_locals,
        lambda.params,
    );

    match lambda.body {
        LambdaBody::Expr(body_expr_id) => {
            let body_type = expr_gen::expr_ty(&ctx, owner_body, *body_expr_id);
            if *lambda.return_type == Ty::Void {
                expr_gen::gen_expr_for_effect(&mut mw, &mut ctx, owner_body, *body_expr_id);
                mw.visit_insn(rust_asm::opcodes::RETURN);
            } else if body_type != Ty::Void {
                expr_gen::gen_expr_as(&mut mw, &mut ctx, owner_body, *body_expr_id, lambda.return_type);
                emit_lambda_return(&mut mw, lambda.return_type, lambda.return_type);
            } else {
                expr_gen::gen_expr(&mut mw, &mut ctx, owner_body, *body_expr_id);
                emit_lambda_return(&mut mw, &body_type, lambda.return_type);
            }
        }
        LambdaBody::Block(block) => {
            crate::bytecode::method_gen::gen_method_body(&mut mw, &mut ctx, owner_body, block);
        }
    }

    mw.visit_maxs(0, 0);
    mw.visit_end(writer);
}

fn emit_lambda_return(mw: &mut MethodWriter, body_type: &Ty, return_type: &Ty) {
    if matches!(return_type, Ty::Void) {
        expr_gen::pop_ty(mw, body_type);
        mw.visit_insn(rust_asm::opcodes::RETURN);
        return;
    }
    if matches!(body_type, Ty::Void) {
        if !return_type.is_primitive() {
            mw.visit_insn(rust_asm::opcodes::ACONST_NULL);
            mw.visit_insn(rust_asm::opcodes::ARETURN);
        } else {
            mw.visit_insn(rust_asm::opcodes::RETURN);
        }
        return;
    }

    expr_gen::coerce(mw, body_type, return_type);
    mw.visit_insn(return_opcode(return_type));
}

fn inferred_lambda_return_type(
    type_decl: &TypeDecl,
    super_name: &str,
    catalog: &ClassCatalog,
    owner_body: &Body,
    captured_locals: &[CapturedField],
    params: &[LambdaParam],
    body: &LambdaBody,
) -> Option<Ty> {
    let mut local_types = HashMap::new();
    for capture in captured_locals {
        local_types.insert(capture.name, capture.ty.clone());
    }
    for param in params {
        local_types.insert(param.name, param.ty.clone().unwrap_or_else(Ty::object));
    }

    let env = LambdaTypeEnv {
        catalog,
        class_name: type_decl.name,
        super_name: ustr::Ustr::from(super_name),
        local_types,
        fields: type_decl
            .fields
            .iter()
            .map(|field| (field.name, field.ty.clone()))
            .collect(),
        methods: type_decl
            .methods
            .iter()
            .map(|method| {
                let mut sig = method.signature.clone();
                sig.access_flags = method.access_flags;
                (method.name, sig)
            })
            .collect(),
    };
    let inferred = infer::lambda_body_ty(&env, owner_body, body);
    (!matches!(inferred, Ty::Void)).then_some(inferred)
}

struct LambdaTypeEnv<'a> {
    catalog: &'a ClassCatalog,
    class_name: ustr::Ustr,
    super_name: ustr::Ustr,
    local_types: HashMap<ustr::Ustr, Ty>,
    fields: HashMap<ustr::Ustr, Ty>,
    methods: HashMap<ustr::Ustr, MethodSig>,
}

impl TypeEnvironment for LambdaTypeEnv<'_> {
    fn class_catalog(&self) -> Option<&crate::call_resolver::ClassCatalog> { Some(self.catalog) }
    fn refine_call(&self, receiver: Option<&Ty>, static_call: bool, name: &str, arguments: &[Ty], originals: &[Ty], result: Ty) -> Ty {
        self.catalog.refine_call_return(self.class_name.as_str(), receiver, static_call, name, arguments, originals, result)
    }
    fn capture_type(&self, ty: Ty, scope: usize, expression: ExprId) -> Ty {
        self.catalog.capture_type(ty, scope, expression)
    }
    fn least_upper_bound(&self, left: &Ty, right: &Ty) -> Ty {
        self.catalog.least_upper_bound(left, right)
    }

    fn local_ty(&self, name: ustr::Ustr) -> Option<Ty> {
        self.local_types.get(&name).cloned()
    }

    fn field_ty(&self, name: ustr::Ustr) -> Option<Ty> {
        self.fields.get(&name).cloned()
    }

    fn resolve_static_field(&self, owner: &str, name: &str) -> Option<Ty> {
        self.catalog
            .resolve_static_field(owner, name)
            .map(|field| field.ty)
    }

    fn resolve_instance_method(&self, receiver: &Ty, name: &str, args: &[Ty]) -> Option<Ty> {
        self.catalog
            .resolve_instance_method(receiver, name, args)
            .map(|method| method.return_ty)
    }

    fn resolve_static_method(&self, owner: &str, name: &str, args: &[Ty]) -> Option<Ty> {
        self.catalog
            .resolve_static_method(owner, name, args)
            .map(|method| method.return_ty)
    }

    fn resolve_current_method(&self, name: ustr::Ustr, _args: &[Ty]) -> Option<Ty> {
        if let Some(method) =
            self.catalog
                .enclosing_method(self.class_name.as_str(), name.as_str(), _args)
        {
            return Some(method.return_ty);
        }
        self.methods.get(&name).map(|sig| sig.return_type.clone())
    }

    fn this_ty(&self) -> Ty {
        self.catalog.symbolic_type(self.class_name.as_str())
    }

    fn super_ty(&self) -> Ty {
        Ty::Class(self.super_name)
    }
}

fn begin_lambda_method(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    type_decl: &TypeDecl,
    return_type: &Ty,
    captures_this: bool,
    captured_locals: &[CapturedField],
    params: &[LambdaParam],
) {
    ctx.return_ty = return_type.clone();
    ctx.next_local = 0;
    ctx.locals.clear();
    ctx.local_types.clear();

    if captures_this {
        mw.visit_local_variable("this", &Ty::Class(type_decl.name).descriptor(), 0);
        ctx.next_local = 1;
    }

    for capture in captured_locals {
        let slot = ctx.alloc_local(capture.name, capture.ty.clone());
        mw.visit_local_variable(
            capture.name.as_str(),
            &capture.ty.erasure().descriptor(),
            slot,
        );
    }

    for param in params {
        let ty = param.ty.clone().unwrap_or_else(Ty::object);
        let slot = ctx.alloc_local(param.name, ty.clone());
        mw.visit_local_variable(param.name.as_str(), &ty.erasure().descriptor(), slot);
    }
}

fn synthetic_lambda_name(owner_name: &str, counter: &mut u32) -> String {
    let base = match owner_name {
        "<init>" => "new",
        "<clinit>" => "static",
        other => other,
    };
    let name = format!("lambda${base}${}", *counter);
    *counter += 1;
    name
}

fn erased_param_descriptors(params: &[LambdaParam]) -> String {
    params
        .iter()
        .map(|param| {
            param
                .ty
                .clone()
                .unwrap_or_else(Ty::object)
                .erasure()
                .descriptor()
        })
        .collect()
}
