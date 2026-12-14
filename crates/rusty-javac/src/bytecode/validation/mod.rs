mod access;
pub(crate) mod annotations;
mod diagnostic;
mod diamond;
mod definite;
mod hierarchy;
mod initializers;
pub(crate) use initializers::prepare as prepare_anonymous_initializers;
pub(crate) use annotations::enum_constant as annotation_enum_constant;
mod scope;
mod types;

use crate::bytecode::error::BytecodeError;
use crate::call_resolver::ClassCatalog;
use crate::hir::constant::ConstantValue;
use crate::hir::infer::{self, TypeEnvironment};
use crate::hir::*;
use crate::ty::{MethodSig, Ty};
use diagnostic::{display_internal_name, unresolved_field, unresolved_method, unresolved_variable};
use scope::{MethodScope, LocalFinality};
use std::collections::{HashMap, HashSet};
use ustr::Ustr;

type ValidateResult<T> = Result<T, BytecodeError>;

pub(crate) fn validate_type_decl(
    type_decl: &TypeDecl,
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    let signatures = type_decl.generic_signature.iter()
        .chain(type_decl.fields.iter().filter_map(|field| field.generic_signature.as_ref()))
        .chain(type_decl.methods.iter().filter_map(|method| method.generic_signature.as_ref()));
    if signatures.into_iter().any(|signature| signature.contains("<captured:")) {
        return Err(BytecodeError::new("inferred type arguments are not denotable in an anonymous class signature").with_code("B0106"));
    }
    if catalog.has_inheritance_cycle(type_decl.name.as_str()) {
        return Err(BytecodeError::new(format!(
            "cyclic inheritance involving {}",
            display_internal_name(type_decl.name.as_str())
        ))
        .with_code("B0106"));
    }
    if type_decl.access_flags & crate::classfile::ACC_ENUM != 0
        && type_decl
            .methods
            .iter()
            .any(|method| method.name == "finalize" && method.params.is_empty())
    {
        return Err(BytecodeError::new("enums cannot have finalize methods").with_code("B0106"));
    }
    let validator = Validator::new(type_decl, catalog);
    if matches!(type_decl.kind, TypeDeclKind::Class) && !validator.is_anonymous
        && type_decl.methods.iter().all(|method| method.name != "<init>")
        && let Some(ctor) = catalog.resolve_constructor(validator.super_name.as_str(), &[]) {
        validator.check_method_throws(&MethodScope::default(), &ctor,
            Some(&Ty::class(validator.super_name)), &[])?;
    }
    if matches!(type_decl.kind, TypeDeclKind::Interface)
        && catalog.has_incompatible_abstract_returns(type_decl.name.as_str())
    {
        return Err(
            BytecodeError::new("incompatible inherited abstract method return types")
                .with_code("B0106"),
        );
    }
    hierarchy::validate_hierarchy(type_decl, catalog)?;
    access::implicit_outer(type_decl, catalog)?;
    annotations::validate_decl(type_decl, catalog)?;

    let class_bounds = type_decl
        .type_params
        .iter()
        .map(|p| (p.id, p.bounds.clone()))
        .collect();
    let mut class_variables = type_decl
        .type_params
        .iter()
        .map(|p| p.id)
        .collect::<HashSet<_>>();
    let mut lexical = type_decl.name.as_str();
    while let Some((outer, _)) = lexical.rsplit_once('$') {
        let flags = catalog
            .inner_class(lexical)
            .map(|info| info.access_flags)
            .unwrap_or_else(|| catalog.class_access_flags(lexical));
        if flags & crate::classfile::ACC_STATIC != 0 {
            break;
        }
        class_variables.extend(catalog.class_type_parameters(outer).iter().map(|p| p.id));
        lexical = outer;
    }
    for field in &type_decl.fields {
        if field.access_flags & crate::classfile::ACC_STATIC != 0 {
            validate_static_type_variables(&field.ty, &class_variables)?;
        }
    }
    let types = type_decl
        .super_class
        .iter()
        .chain(&type_decl.interfaces)
        .chain(type_decl.type_params.iter().flat_map(|p| &p.bounds))
        .chain(type_decl.fields.iter().map(|f| &f.ty));
    for ty in types {
        validate_type_arguments(&crate::ty::generic::hydrate(ty, &class_bounds), catalog)?;
    }
    for method in &type_decl.methods {
        let mut bounds = class_bounds.clone();
        bounds.extend(
            method
                .signature
                .type_params
                .iter()
                .map(|p| (p.id, p.bounds.clone())),
        );
        let mut forbidden = class_variables.clone();
        for parameter in &method.signature.type_params {
            forbidden.remove(&parameter.id);
        }
        let types = method
            .params
            .iter()
            .map(|p| &p.ty)
            .chain(std::iter::once(&method.signature.return_type))
            .chain(method.signature.type_params.iter().flat_map(|p| &p.bounds));
        for ty in types {
            validate_type_arguments(&crate::ty::generic::hydrate(ty, &bounds), catalog)?;
            if method.access_flags & crate::classfile::ACC_STATIC != 0 {
                validate_static_type_variables(ty, &forbidden)?;
            }
        }
    }

    // Lowering fixes every lambda target before validation. Check those types
    // once per arena, outside the recursive expression validator's stack.
    for body in type_decl.fields.iter().map(|field| &field.body)
        .chain(type_decl.methods.iter().map(|method| &method.body))
        .chain(type_decl.initializers.iter().map(|init| &init.body))
    {
        validator.validate_functional_targets(body)?;
    }
    for (index, field) in type_decl.fields.iter().enumerate() {
        validator.validate_field(field, index)?;
        definite::field(field, catalog, type_decl.name)?;
    }
    crate::compiler::parallel::try_chunks(&type_decl.methods, 48, |methods| -> ValidateResult<()> {
        for method in methods {
            validator.validate_method(method)?;
            definite::method(method, catalog, type_decl.name)?;
        }
        Ok(())
    })?;
    for init in &type_decl.initializers {
        let mut scope = MethodScope::default();
        scope.declared_type_variables = init.body.declared_type_variables.clone();
        scope.in_init = true;
        scope.is_static = init.is_static;
        scope.initializer_position = Some((init.before_field, init.is_static));
        scope.return_ty = Some(Ty::Void);
        if !init.is_static {
            scope.allowed_throws = common_constructor_throws(type_decl, catalog);
            scope.forbid_enum_static_owner = validator.enum_static_check_owner;
        }
        scope.non_effectively_final = collect_non_effectively_final(&init.body, &[], &init.block);
        validator.validate_block(&init.body, &mut scope, &init.block)?;
        validator.check_diamonds(&init.body, &scope)?;
        if block_definitely_returns(&init.body, &init.block) {
            return Err(BytecodeError::new("initializer must be able to complete normally").with_code("B0106"));
        }
        definite::initializer(&init.body, &init.block, catalog, type_decl.name)?;
    }

    definite::class(type_decl, catalog)?;

    Ok(())
}

struct Validator {
    captured_fields: HashMap<Ustr, Ty>,
    catalog: ClassCatalog,
    class_name: Ustr,
    super_name: Ustr,
    fields: HashMap<Ustr, FieldInfo>,
    field_positions: HashMap<Ustr, (usize, bool)>,
    outer_fields: HashMap<Ustr, FieldInfo>,
    enclosing_static_owner: Option<Ustr>,
    outer_this_ty: Option<Ty>,
    is_anonymous: bool,
    enum_static_check_owner: Option<Ustr>,
    methods: HashMap<Ustr, MethodSig>,
    method_throws: HashMap<(Ustr, String), Vec<Ty>>,
    initializer_throws: Vec<Ty>,
    implicit_super_params: Vec<Ty>,
}

#[derive(Clone)]
struct FieldInfo {
    ty: Ty,
    access_flags: u16,
}

impl Validator {
    fn new(type_decl: &TypeDecl, catalog: &ClassCatalog) -> Self {
        let fields = type_decl
            .fields
            .iter()
            .filter(|field| {
                field.access_flags & crate::classfile::ACC_SYNTHETIC == 0
                    || field.name.as_str() != "this$0"
            })
            .map(|field| {
                (
                    field.name,
                    FieldInfo {
                        ty: field.ty.clone(),
                        access_flags: field.access_flags,
                    },
                )
            })
            .collect();
        let methods = type_decl
            .methods
            .iter()
            .map(|method| {
                let mut sig = method.signature.clone();
                sig.access_flags = method.access_flags;
                (method.name, sig)
            })
            .collect();
        let method_throws = type_decl
            .methods
            .iter()
            .filter(|method| !method.throws.is_empty())
            .map(|method| {
                (
                    (method.name, method.signature.descriptor()),
                    method.throws.clone(),
                )
            })
            .collect();
        let outer_fields = type_decl
            .anonymous
            .as_ref()
            .map(|info| {
                info.outer_fields
                    .iter()
                    .map(|field| {
                        (
                            field.source_name.unwrap_or(field.name),
                            FieldInfo {
                                ty: field.ty.clone(),
                                access_flags: field.access_flags,
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        Self {
            initializer_throws: common_constructor_throws(type_decl, catalog),
            implicit_super_params: type_decl.anonymous.as_ref()
                .map(|info| info.super_constructor.params.clone()).unwrap_or_default(),
            field_positions: type_decl.fields.iter().enumerate().map(|(index, field)|
                (field.name, (index, field.access_flags & crate::classfile::ACC_STATIC != 0))).collect(),
            captured_fields: type_decl
                .anonymous
                .as_ref()
                .map(|info| {
                    info.captured_locals
                        .iter()
                        .filter_map(|cap| cap.source_name.map(|n| (n, cap.ty.clone())))
                        .collect()
                })
                .unwrap_or_default(),
            catalog: catalog.for_calling_class(type_decl.name.as_str()),
            class_name: type_decl.name,
            super_name: type_decl
                .super_class
                .as_ref()
                .map(|ty| Ustr::from(&ty.internal_name()))
                .unwrap_or_else(|| Ustr::from("java/lang/Object")),
            fields,
            outer_fields,
            enclosing_static_owner: type_decl
                .anonymous
                .as_ref()
                .and_then(|info| info.enclosing_static_owner)
                .or_else(|| {
                    type_decl
                        .name
                        .as_str()
                        .rsplit_once('$')
                        .map(|(owner, _)| Ustr::from(owner))
                }),
            outer_this_ty: type_decl
                .anonymous
                .as_ref()
                .and_then(|info| info.outer_this.as_ref())
                .map(|outer| outer.ty.clone()),
            is_anonymous: type_decl
                .anonymous
                .as_ref()
                .is_some_and(|info| info.local_name.is_none()),
            enum_static_check_owner: if matches!(type_decl.kind, TypeDeclKind::Enum) {
                Some(type_decl.name)
            } else if type_decl.anonymous.is_some()
                && type_decl.super_class.as_ref().is_some_and(|s| {
                    catalog.class_access_flags(&s.internal_name()) & crate::classfile::ACC_ENUM != 0
                })
            {
                type_decl
                    .super_class
                    .as_ref()
                    .map(|s| Ustr::from(&s.internal_name()))
            } else {
                None
            },
            methods,
            method_throws,
        }
    }

    fn validate_field(&self, field: &FieldDecl, index: usize) -> ValidateResult<()> {
        validate_array_dimensions(&field.ty, 0)?;
        let mut scope = MethodScope::default();
        scope.declared_type_variables = field.body.declared_type_variables.clone();
        scope.in_init = true;
        scope.is_static = field.access_flags & crate::classfile::ACC_STATIC != 0;
        scope.initializer_position = Some((index, scope.is_static));
        if field.access_flags & crate::classfile::ACC_FINAL != 0 {
            scope.uninitialized_fields.insert(field.name);
        }
        if !scope.is_static || field.access_flags & crate::classfile::ACC_ENUM != 0 {
            scope.forbid_enum_static_owner = self.enum_static_check_owner;
        }
        if !scope.is_static {
            scope.allowed_throws = self.initializer_throws.clone();
        }
        if let Some(initializer) = field.initializer {
            self.validate_expr(&field.body, &mut scope, initializer)?;
            self.check_assignment(&field.body, &scope, initializer, &field.ty)?;
        }
        self.check_diamonds(&field.body, &scope)?;
        Ok(())
    }

    fn validate_method(&self, method: &MethodDecl) -> ValidateResult<()> {
        let flags = method.access_flags;
        if flags & crate::classfile::ACC_ABSTRACT != 0
            && (method.root_block.is_some()
                || flags
                    & (crate::classfile::ACC_PRIVATE
                        | crate::classfile::ACC_STATIC
                        | crate::classfile::ACC_FINAL
                        | crate::classfile::ACC_NATIVE
                        | crate::classfile::ACC_SYNCHRONIZED)
                    != 0)
        {
            return Err(BytecodeError::at_line(
                "illegal modifiers or body for abstract method",
                method.source_line,
            )
            .with_code("B0106"));
        }
        if flags & crate::classfile::ACC_NATIVE != 0 && method.root_block.is_some() {
            return Err(BytecodeError::at_line(
                "native method cannot have a body",
                method.source_line,
            )
            .with_code("B0106"));
        }
        validate_array_dimensions(&method.signature.return_type, 0)?;
        let mut scope = MethodScope::default();
        scope.declared_type_variables = method.body.declared_type_variables.clone();
        scope.return_ty = Some(method.signature.return_type.clone());
        scope.in_init = method.name == "<init>" || method.name == "<clinit>";
        scope.in_anon_ctor = self.is_anonymous && method.name == "<init>";
        scope.is_static = method.access_flags & crate::classfile::ACC_STATIC != 0;
        scope.allowed_throws = method.throws.clone();
        if method.name == "<init>" {
            scope.forbid_enum_static_owner = self.enum_static_check_owner;
        }
        for param in &method.params {
            validate_array_dimensions(&param.ty, 0)?;
            scope.locals.insert(param.name, param.ty.clone());
            if param.is_final {
                scope.final_locals.insert(param.name);
                scope.initialized_finals.insert(param.name);
            }
        }
        let explicit_constructor_call = method.root_block.as_ref()
            .and_then(|block| block.stmts.first())
            .is_some_and(|stmt| matches!(method.body.stmts[*stmt], Stmt::Expr(expr)
                if matches!(method.body.exprs[expr], Expr::ConstructorCall { .. })));
        if method.name == "<init>" && !scope.in_anon_ctor && !explicit_constructor_call
            && let Some(ctor) = self.catalog.resolve_constructor(self.super_name.as_str(), &self.implicit_super_params) {
            self.check_method_throws(&scope, &ctor, Some(&Ty::class(self.super_name)), &self.implicit_super_params)?;
        }
        if let Some(block) = &method.root_block {
            scope.non_effectively_final =
                collect_non_effectively_final(&method.body, &method.params, block);
            self.validate_block(&method.body, &mut scope, block)?;
            if method.signature.return_type != Ty::Void
                && !block_definitely_returns(&method.body, block)
            {
                return Err(
                    BytecodeError::at_line("missing return statement", method.source_line)
                        .with_code("B0106"),
                );
            }
        }
        self.check_diamonds(&method.body, &scope)?;
        Ok(())
    }

    fn validate_block(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        block: &Block,
    ) -> ValidateResult<()> {
        let mut reachable = true;
        for stmt in &block.stmts {
            if !reachable {
                return Err(BytecodeError::at_line(
                    "unreachable statement",
                    body.stmt_lines.get(stmt).copied().or(scope.line),
                )
                .with_code("B0106"));
            }
            self.validate_stmt(body, scope, *stmt)?;
            reachable = !stmt_definitely_yields_or_exits(body, *stmt)
                && !matches!(body.stmts[*stmt], Stmt::Break(_) | Stmt::Continue(_));
        }
        Ok(())
    }

    fn validate_stmt(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        stmt_id: StmtId,
    ) -> ValidateResult<()> {
        let prev_line = scope.line;
        let line = body.stmt_lines.get(&stmt_id).copied().or(prev_line);
        scope.line = line;

        let res = match &body.stmts[stmt_id] {
            Stmt::LocalClass { captures, .. } => {
                for cap in captures {
                    let name = cap.source_name.unwrap_or(cap.name);
                    if scope.non_effectively_final.statement(stmt_id, &name) {
                        return Err(BytecodeError::at_line(format!("local variables referenced from an inner class must be final or effectively final: {name}"),scope.line).with_code("B0106"));
                    }
                }
                Ok(())
            }
            Stmt::Expr(expr) | Stmt::Yield(expr) => self.validate_expr(body, scope, *expr),
            Stmt::Throw(expr) => {
                self.validate_expr(body, scope, *expr)?;
                if !matches!(body.exprs[*expr], Expr::NullLiteral) {
                    let throw_ty = self.expr_ty(body, scope, *expr);
                    if !self
                        .catalog
                        .is_reference_assignable(&throw_ty, &Ty::class("java/lang/Throwable"))
                    {
                        return Err(BytecodeError::at_line(
                            format!(
                                "incompatible types: {throw_ty} cannot be converted to java.lang.Throwable"
                            ),
                            line,
                        )
                        .with_code("B0106"));
                    }
                    let mut unwrapped = *expr;
                    while let Expr::Parens(inner) = &body.exprs[unwrapped] {
                        unwrapped = *inner;
                    }
                    if let Expr::Ident(name) = &body.exprs[unwrapped]
                        && let Some(precise) = scope.catch_precise_throws.get(name).cloned()
                    {
                        for t in precise {
                            self.check_thrown(scope, &t)?;
                        }
                    } else {
                        self.check_thrown(scope, &throw_ty)?;
                    }
                }
                Ok(())
            }
            Stmt::Return(Some(expr)) => {
                self.validate_expr(body, scope, *expr)?;
                if let Some(ty) = &scope.return_ty {
                    self.check_assignment(body, scope, *expr, ty)?;
                }
                Ok(())
            }
            Stmt::Return(None) if scope.return_ty.as_ref().is_some_and(|ty| *ty != Ty::Void) => {
                Err(BytecodeError::at_line("missing return value", line).with_code("B0106"))
            }
            Stmt::Return(None) | Stmt::Empty => Ok(()),
            Stmt::Break(label) | Stmt::Continue(label) => {
                let is_continue = matches!(body.stmts[stmt_id], Stmt::Continue(_));
                let allowed = match label {
                    Some(name) => scope
                        .labels
                        .get(name)
                        .is_some_and(|is_loop| !is_continue || *is_loop),
                    None => scope.loop_depth > 0 || (!is_continue && scope.switch_depth > 0),
                };
                if allowed {
                    Ok(())
                } else {
                    Err(BytecodeError::at_line(
                        "break or continue outside its target statement",
                        scope.line,
                    )
                    .with_code("B0106"))
                }
            }
            Stmt::LocalVar(var) => {
                validate_array_dimensions(&var.ty, 0)?;
                validate_type_arguments(&var.ty, &self.catalog)?;
                if scope.locals.contains_key(&var.name) {
                    return Err(BytecodeError::at_line(
                        format!("variable {} is already defined", var.name),
                        line,
                    )
                    .with_code("B0106"));
                }
                // A local's scope includes its own initializer, including any
                // lambda parameter declarations nested inside that initializer.
                scope.locals.insert(var.name, var.ty.clone());
                scope.uninitialized_locals.insert(var.name);
                if let Some(initializer) = var.initializer {
                    self.validate_expr(body, scope, initializer)?;
                    self.check_assignment(body, scope, initializer, &var.ty)?;
                    if var.is_final && (var.ty.is_primitive() || var.ty.is_string()) {
                        if let Some(value) = self
                            .constant(body, scope, initializer)
                            .and_then(|v| v.cast(&var.ty))
                        {
                            scope.constants.insert(var.name, value);
                        }
                    }
                }
                scope.uninitialized_locals.remove(&var.name);
                if scope.in_colon_switch && var.initializer.is_none() {
                    scope.uninit_switch_vars.insert(var.name);
                } else {
                    scope.uninit_switch_vars.remove(&var.name);
                }
                if var.is_final {
                    scope.final_locals.insert(var.name);
                    if var.initializer.is_some() {
                        scope.initialized_finals.insert(var.name);
                    }
                } else {
                    scope.final_locals.remove(&var.name);
                    scope.initialized_finals.remove(&var.name);
                }
                scope.catch_precise_throws.remove(&var.name);
                scope.locals.insert(var.name, var.ty.clone());
                Ok(())
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.validate_expr(body, scope, *condition)?;
                self.check_boolean(body, scope, *condition)?;
                let mut then_scope = scope.clone();
                introduce_pattern_bindings(body, *condition, true, &mut then_scope);
                self.validate_stmt(body, &mut then_scope, *then_branch)?;
                if let Some(else_branch) = else_branch {
                    let mut else_scope = scope.clone();
                    introduce_pattern_bindings(body, *condition, false, &mut else_scope);
                    self.validate_stmt(body, &mut else_scope, *else_branch)?;
                }
                Ok(())
            }
            Stmt::For {
                init,
                condition,
                update,
                body: loop_body,
            } => {
                let mut loop_scope = scope.clone();
                loop_scope.loop_depth += 1;
                if let Some(init) = init {
                    if let Stmt::Block(block) = &body.stmts[*init] {
                        for stmt in &block.stmts {
                            self.validate_stmt(body, &mut loop_scope, *stmt)?;
                        }
                    } else {
                        self.validate_stmt(body, &mut loop_scope, *init)?;
                    }
                }
                loop_scope.line = line;
                if let Some(condition) = condition {
                    self.validate_expr(body, &mut loop_scope, *condition)?;
                    self.check_boolean(body, &loop_scope, *condition)?;
                    introduce_pattern_bindings(body, *condition, true, &mut loop_scope);
                }
                for update in update {
                    self.validate_expr(body, &mut loop_scope, *update)?;
                }
                self.validate_stmt(body, &mut loop_scope, *loop_body)
            }
            Stmt::ForEach {
                var_type,
                var_name,
                iterable,
                body: loop_body,
            } => {
                let mut loop_scope = scope.clone();
                loop_scope.loop_depth += 1;
                loop_scope.line = line;
                self.validate_expr(body, &mut loop_scope, *iterable)?;
                loop_scope.locals.insert(*var_name, var_type.clone());
                self.validate_stmt(body, &mut loop_scope, *loop_body)
            }
            Stmt::While {
                condition,
                body: loop_body,
            } => {
                self.validate_expr(body, scope, *condition)?;
                self.check_boolean(body, scope, *condition)?;
                {
                    let mut loop_scope = scope.clone();
                    loop_scope.loop_depth += 1;
                    introduce_pattern_bindings(body, *condition, true, &mut loop_scope);
                    self.validate_stmt(body, &mut loop_scope, *loop_body)
                }
            }
            Stmt::Do {
                body: loop_body,
                condition,
            } => {
                {
                    let mut loop_scope = scope.clone();
                    loop_scope.loop_depth += 1;
                    self.validate_stmt(body, &mut loop_scope, *loop_body)
                }?;
                self.validate_expr(body, scope, *condition)?;
                self.check_boolean(body, scope, *condition)
            }
            Stmt::Labeled {
                label,
                body: labeled_body,
            } => {
                if scope.labels.contains_key(label) {
                    return Err(BytecodeError::at_line(
                        format!("label {label} already in use"),
                        scope.line,
                    )
                    .with_code("B0106"));
                }
                let mut labeled_scope = scope.clone();
                labeled_scope.labels.insert(
                    *label,
                    matches!(
                        body.stmts[*labeled_body],
                        Stmt::While { .. }
                            | Stmt::Do { .. }
                            | Stmt::For { .. }
                            | Stmt::ForEach { .. }
                    ),
                );
                self.validate_stmt(body, &mut labeled_scope, *labeled_body)
            }
            Stmt::Switch { selector, cases } => {
                self.validate_switch(body, scope, *selector, cases, false)
            }
            Stmt::Try(try_stmt) => {
                if try_stmt.resources.is_empty()
                    && try_stmt.catches.is_empty()
                    && try_stmt.finally.is_none()
                {
                    return Err(BytecodeError::at_line(
                        "'try' without 'catch', 'finally' or resource declarations",
                        line,
                    )
                    .with_code("B0106"));
                }
                let try_thrown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
                let finally_exits_abruptly = try_stmt
                    .finally
                    .as_ref()
                    .is_some_and(|fin| block_definitely_returns(body, fin));
                let all_caught: Vec<Ty> = try_stmt
                    .catches
                    .iter()
                    .flat_map(|c| {
                        if c.caught_types.is_empty() {
                            vec![c.exception_type.clone()]
                        } else {
                            c.caught_types.clone()
                        }
                    })
                    .collect();
                let mut try_scope = scope.clone();
                try_scope.line = line;
                try_scope
                    .try_frames
                    .push((all_caught, try_thrown.clone(), finally_exits_abruptly));
                let auto_closeable = Ty::class("java/lang/AutoCloseable");
                for resource in &try_stmt.resources {
                    if try_scope.locals.contains_key(&resource.name) {
                        return Err(BytecodeError::at_line(
                            format!("variable {} is already defined", resource.name),
                            line,
                        )
                        .with_code("B0106"));
                    }
                    if let Some(initializer) = resource.initializer {
                        self.validate_expr(body, &mut try_scope, initializer)?;
                        if resource.name.as_str().starts_with("$resource_") {
                            let mut expr_id = initializer;
                            while let Expr::Parens(inner) = body.exprs[expr_id] {
                                expr_id = inner;
                            }
                            let mut bad_resource = false;
                            match &body.exprs[expr_id] {
                                Expr::Ident(ident) => {
                                    if try_scope.locals.contains_key(ident) {
                                        bad_resource = try_scope.non_effectively_final.expression(initializer, ident);
                                    } else {
                                        let this_ty = self.catalog.symbolic_type(self.class_name.as_str());
                                        let field = self.catalog.resolve_field(&this_ty, ident.as_str())
                                            .or_else(|| self.catalog.enclosing_field(self.class_name.as_str(), ident.as_str()))
                                            .or_else(|| self.enclosing_static_owner.and_then(|o| self.catalog.resolve_lexical_static_field(o.as_str(), ident.as_str())));
                                        if field.is_none_or(|f| f.access_flags & crate::classfile::ACC_FINAL == 0) {
                                            bad_resource = true;
                                        }
                                    }
                                }
                                Expr::FieldAccess { target, field } => {
                                    let field_ref = if let Expr::ClassName(owner) = body.exprs[*target] {
                                        self.catalog.resolve_static_field(owner.as_str(), field.as_str())
                                    } else {
                                        let target_ty = self.expr_ty(body, &try_scope, *target);
                                        self.catalog.resolve_field(&target_ty, field.as_str())
                                    };
                                    if field_ref.is_none_or(|f| f.access_flags & crate::classfile::ACC_FINAL == 0) {
                                        bad_resource = true;
                                    }
                                }
                                _ => bad_resource = true,
                            }
                            if bad_resource {
                                return Err(BytecodeError::at_line(
                                    "variable used as a try-with-resources resource neither final nor effectively final",
                                    line,
                                )
                                .with_code("B0106"));
                            }
                        }
                    }
                    if !self
                        .catalog
                        .is_reference_assignable(&resource.ty, &auto_closeable)
                    {
                        return Err(BytecodeError::at_line(
                            format!(
                                "incompatible types: {} cannot be converted to java.lang.AutoCloseable",
                                resource.ty
                            ),
                            line,
                        )
                        .with_code("B0106"));
                    }
                    if let Some(close_ref) =
                        self.catalog
                            .resolve_instance_method(&resource.ty, "close", &[])
                    {
                        self.check_method_throws(&try_scope, &close_ref, Some(&resource.ty), &[])?;
                    }
                    try_scope.final_locals.insert(resource.name);
                    try_scope.initialized_finals.insert(resource.name);
                    try_scope.catch_precise_throws.remove(&resource.name);
                    try_scope.locals.insert(resource.name, resource.ty.clone());
                }
                self.validate_block(body, &mut try_scope, &try_stmt.body)?;
                let thrown_in_body = try_thrown.borrow().clone();
                let mut seen_catches: Vec<Ty> = Vec::new();
                for catch in &try_stmt.catches {
                    let prior_catches = seen_catches.clone();
                    let alternatives: Vec<Ty> = if catch.caught_types.is_empty() {
                        vec![catch.exception_type.clone()]
                    } else {
                        catch.caught_types.clone()
                    };
                    if alternatives.len() > 1 {
                        for (i, a) in alternatives.iter().enumerate() {
                            for (j, b) in alternatives.iter().enumerate() {
                                if i != j
                                    && self
                                        .catalog
                                        .is_subtype(&a.internal_name(), &b.internal_name())
                                {
                                    return Err(BytecodeError::at_line(
                                        format!(
                                            "alternatives in a multi-catch statement cannot be related by subclassing: {a} is a subclass of {b}"
                                        ),
                                        line,
                                    )
                                    .with_code("B0106"));
                                }
                            }
                        }
                    }
                    for catch_ty in &alternatives {
                        if seen_catches
                            .iter()
                            .any(|prev| self.catalog.is_reference_assignable(catch_ty, prev))
                        {
                            return Err(BytecodeError::at_line(
                                format!("exception {catch_ty} has already been caught"),
                                line,
                            )
                            .with_code("B0106"));
                        }
                        let name = catch_ty.internal_name();
                        if !hierarchy::is_unchecked_exception(&self.catalog, catch_ty)
                            && name != "java/lang/Exception"
                            && name != "java/lang/Throwable"
                            && !thrown_in_body.iter().any(|t| {
                                self.catalog.is_reference_assignable(t, catch_ty)
                                    || self.catalog.is_reference_assignable(catch_ty, t)
                            })
                        {
                            return Err(BytecodeError::at_line(
                                format!(
                                    "exception {catch_ty} is never thrown in body of corresponding try statement"
                                ),
                                line,
                            )
                            .with_code("B0106"));
                        }
                        seen_catches.push(catch_ty.clone());
                    }
                    let mut catch_scope = scope.clone();
                    if finally_exits_abruptly {
                        catch_scope.try_frames.push((
                            Vec::new(),
                            std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
                            true,
                        ));
                    }
                    if catch.is_final || catch.caught_types.len() > 1 {
                        catch_scope.final_locals.insert(catch.var_name);
                        catch_scope.initialized_finals.insert(catch.var_name);
                    } else {
                        catch_scope.final_locals.remove(&catch.var_name);
                        catch_scope.initialized_finals.remove(&catch.var_name);
                    }
                    let catch_param = [ParamDecl {
                        metadata_name: None,
                        metadata_flags: 0,
                        is_final: false,
                        annotations: Vec::new(),
                        type_annotations: Vec::new(),
                        name: catch.var_name,
                        ty: catch.exception_type.clone(),
                    }];
                    let reassigned = collect_non_effectively_final(body, &catch_param, &catch.body)
                        .contains(&catch.var_name);
                    if !reassigned {
                        let mut precise: Vec<Ty> = Vec::new();
                        for t in &thrown_in_body {
                            for alt in &alternatives {
                                let cand = if self.catalog.is_reference_assignable(t, alt) {
                                    Some(t.clone())
                                } else if self.catalog.is_reference_assignable(alt, t) {
                                    Some(alt.clone())
                                } else {
                                    None
                                };
                                if let Some(cand) = cand
                                    && !prior_catches.iter().any(|prev| {
                                        self.catalog.is_reference_assignable(&cand, prev)
                                    })
                                    && !precise.contains(&cand)
                                {
                                    precise.push(cand);
                                }
                            }
                        }
                        catch_scope
                            .catch_precise_throws
                            .insert(catch.var_name, precise);
                    } else {
                        catch_scope.catch_precise_throws.remove(&catch.var_name);
                    }
                    if catch_scope.locals.contains_key(&catch.var_name) {
                        return Err(BytecodeError::at_line(
                            format!("variable {} is already defined", catch.var_name),
                            line,
                        )
                        .with_code("B0106"));
                    }
                    catch_scope
                        .locals
                        .insert(catch.var_name, catch.exception_type.clone());
                    self.validate_block(body, &mut catch_scope, &catch.body)?;
                }
                if let Some(finally) = &try_stmt.finally {
                    self.validate_block(body, &mut scope.clone(), finally)?;
                }
                Ok(())
            }
            Stmt::Synchronized(expr, block) => {
                self.validate_expr(body, scope, *expr)?;
                let ty = self.expr_ty(body, scope, *expr);
                if ty.is_primitive() || ty == Ty::Void {
                    return Err(BytecodeError::at_line("synchronized requires a reference type", scope.line).with_code("B0106"));
                }
                self.validate_block(body, &mut scope.clone(), block)
            }
            Stmt::Assert { condition, message } => {
                self.validate_expr(body, scope, *condition)?;
                self.check_boolean(body, scope, *condition)?;
                if let Some(message) = message {
                    self.validate_expr(body, scope, *message)?;
                    if self.expr_ty(body, scope, *message) == Ty::Void {
                        return Err(BytecodeError::at_line("assertion detail cannot have void type", scope.line).with_code("B0106"));
                    }
                }
                Ok(())
            }
            Stmt::Block(block) => self.validate_block(body, &mut scope.clone(), block),
        };
        if res.is_ok() {
            scope.locals.extend(crate::hir::pattern::after_statement(body, stmt_id));
            scope.final_pattern_locals.extend(crate::hir::pattern::final_after_statement(body, stmt_id));
        }
        scope.line = prev_line;
        res
    }

    // Keep these constraint temporaries outside the recursive expression visitor.
    fn validate_primitive_reference_constraints(
        &self,
        body: &Body,
        scope: &MethodScope,
        expr_id: ExprId,
        reference: &crate::call_resolver::MethodRef,
        args: &[ExprId],
        actual_types: &[Ty],
    ) -> ValidateResult<()> {
        // JLS 18.2.1: an exact reference's primitive input Q imposes
        // S <: box(Q) on an inferred descriptor input S. An explicit
        // type argument or an already proper descriptor instead uses
        // ordinary invocation conversion, including unbox-and-widen.
        if !body.explicit_type_arguments.contains_key(&expr_id)
            && let variables = self.catalog.method_type_param_names(&reference)
            && !variables.is_empty()
            && let Some(raw) = self.catalog.methods_in_hierarchy(reference.owner.as_str(), reference.name.as_str())
                .into_iter().find(|raw| raw.descriptor == reference.descriptor)
        {
            for ((arg, formal), inferred) in args.iter()
                .zip(raw.argument_types(&self.catalog, &actual_types))
                .zip(reference.argument_types(&self.catalog, &actual_types))
            {
                let mut inner = *arg;
                while let Expr::Parens(expr) = body.exprs[inner] { inner = expr; }
                let Expr::Lambda { reference: Some(lambda), .. } = &body.exprs[inner] else { continue; };
                let Some(declared) = self.catalog.functional_method_for_type(&formal) else { continue; };
                let Some(inferred) = self.catalog.functional_method_for_type(&inferred) else { continue; };
                let env = ValidationTypeEnv { validator: self, scope };
                let Some((inputs, _)) = infer::reference_signature(&env, body, lambda, Some(declared.params.len())) else { continue; };
                for ((formal, actual), input) in declared.params.iter().zip(&inferred.params).zip(inputs) {
                    if matches!(formal, Ty::TypeVar(name, _) if variables.contains(name))
                        && let Some(boxed) = crate::ty::check::boxing_type(&input)
                        && !matches!(actual, Ty::TypeVar(name, _) if variables.contains(name) && !scope.declared_type_variables.contains(name))
                        && !self.catalog.is_rigid_reference_assignable(actual, &boxed)
                    {
                        return Err(BytecodeError::at_line(
                            format!("incompatible bounds for method reference parameter: inferred {actual}, required {boxed}"), scope.line,
                        ).with_code("B0106"));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_functional_targets(&self, body: &Body) -> ValidateResult<()> {
        for (id, expr) in body.exprs.iter() {
            if let Expr::Lambda { target_ty: Some(target), .. } = expr
                && let Some(error) = self.catalog.functional_target_type_error(target)
            {
                return Err(BytecodeError::at_line(
                    format!("no suitable functional interface instantiation: {error}"),
                    body.expr_lines.get(&id).copied(),
                ).with_code("B0106"));
            }
        }
        Ok(())
    }

    fn validate_call_expression(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        expr_id: ExprId,
        target: &Option<ExprId>,
        method: &Ustr,
        args: &[ExprId],
    ) -> ValidateResult<()> {
        if let Some(target) = target {
            self.validate_receiver_expr(body, scope, *target)?;
        }
        fn pending_variable(ty: &Ty, declared: &HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::DeferredInvocation(call) => call.pertinent_result.as_ref()
                    .is_none_or(|result| pending_variable(result, declared)),
                Ty::TypeVar(name, bounds) => {
                    if ty.is_capture() {
                        bounds.iter().any(|bound| pending_variable(bound, declared))
                    } else {
                        !declared.contains(name)
                    }
                }
                Ty::Enclosed(outer, member) => pending_variable(outer, declared) || pending_variable(member, declared),
                Ty::Applied(_, arguments) | Ty::Intersection(arguments) => {
                    arguments.iter().any(|ty| pending_variable(ty, declared))
                }
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => {
                    pending_variable(ty, declared)
                }
                _ => false,
            }
        }
        let infer_throws = args.iter().any(|argument| {
            let mut inner = *argument;
            while let Expr::Parens(expr) = &body.exprs[inner] {
                inner = *expr;
            }
            matches!(body.exprs[inner], Expr::Lambda { .. })
                || pending_variable(&self.expr_ty(body, scope, *argument), &scope.declared_type_variables)
        });
        let previous_defer = scope.defer_method_throws;
        // Resolve.findPolymorphicSignatureInstance uses the SAM's complete
        // descriptor, including throws, for this generated reference call.
        // Receiver evaluation and ordinary direct invocations keep base throws.
        let polymorphic_reference = scope.in_member_reference
            && body.signature_polymorphic_results.contains_key(&expr_id);
        scope.defer_method_throws = infer_throws || polymorphic_reference;
        let resolution = self.validate_method_call(body, scope, *target, *method, args);
        scope.defer_method_throws = previous_defer;
        let reference = resolution?;
        let receiver = target
            .map(|target| self.expr_ty(body, scope, target))
            .unwrap_or_else(|| self.catalog.symbolic_type(self.class_name.as_str()));
        let actual_types = args
            .iter()
            .map(|arg| self.expr_ty(body, scope, *arg))
            .collect::<Vec<_>>();
        let reference = if body.explicit_type_arguments.contains_key(&expr_id) { reference } else {
            let env = ValidationTypeEnv { validator: self, scope };
            let originals = args.iter().zip(&actual_types).map(|(argument, ty)| infer::argument_view(&env, body, *argument, ty)).collect::<Vec<_>>();
            self.catalog.reinfer_call(reference, &receiver, &actual_types, &originals)
        };
        let reference =
            self.apply_explicit_type_arguments(body, scope, expr_id, reference, &receiver)?;
        if !body.explicit_type_arguments.contains_key(&expr_id)
            && let Some(error) = self.catalog.inferred_type_argument_error(&reference, &receiver, &actual_types) {
            return Err(BytecodeError::at_line(error, scope.line).with_code("B0106"));
        }
        if args.iter().any(|argument| {
            let mut inner = *argument;
            while let Expr::Parens(expr) = body.exprs[inner] { inner = expr; }
            matches!(body.exprs[inner], Expr::Lambda { reference: Some(_), .. })
        }) {
            self.validate_primitive_reference_constraints(body, scope, expr_id, &reference, args, &actual_types)?;
        }
        let lexical_receiver = target.is_none_or(|mut target| {
            while let Expr::Parens(inner) = &body.exprs[target] { target = *inner; }
            matches!(body.exprs[target], Expr::This)
        });
        if lexical_receiver && let Some(error) = self.catalog.lexical_type_argument_error(
            &reference, &receiver, &actual_types,
            body.explicit_type_arguments.get(&expr_id).map(Vec::as_slice), self.class_name.as_str()) {
            return Err(BytecodeError::at_line(error, scope.line).with_code("B0106"));
        }
        let qualified_receiver = target.is_some_and(|mut target| {
            while let Expr::Parens(inner) = &body.exprs[target] { target = *inner; }
            !matches!(body.exprs[target], Expr::Super | Expr::QualifiedSuper { .. })
        });
        access::method(&self.catalog, self.class_name.as_str(), &receiver, qualified_receiver, &reference, scope.line)?;
        if !scope.in_member_reference && reference.expands_varargs(&self.catalog, &actual_types)
            && let Some(Ty::Array(element)) = reference.params.last()
            && !self
                .catalog
                .type_accessible_from(&element.erasure(), self.class_name.as_str())
        {
            return Err(BytecodeError::at_line(
                format!("inaccessible varargs element type: {element}"),
                scope.line,
            )
            .with_code("B0106"));
        }
        for (arg, expected) in args
            .iter()
            .zip(reference.argument_types(&self.catalog, &actual_types))
        {
            self.check_call_argument(body, scope, *arg, &expected)?;
        }
        for arg in args {
            self.validate_expr(body, scope, *arg)?;
        }
        if infer_throws && !polymorphic_reference {
            scope.expr_types.borrow_mut().remove(&expr_id);
            self.validate_method_call(body, scope, *target, *method, args)?;
        }
        // An implicit lambda parameter can prevent early resolution of an
        // explicit invocation. Keep the result specialized in this scope so
        // its fixed arguments cannot be inferred again from the SAM result.
        if body.explicit_type_arguments.contains_key(&expr_id) {
            scope.expr_types.borrow_mut().insert(expr_id, reference.return_ty);
        }
        Ok(())
    }

    fn validate_expr(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        expr_id: ExprId,
    ) -> ValidateResult<()> {
        if scope.non_effectively_final.guards.writes.contains(&expr_id) {
            return Err(BytecodeError::at_line("cannot assign a variable not declared in the guard", scope.line).with_code("B0106"));
        }
        if scope.non_effectively_final.guards.reads.contains(&expr_id)
            && let Expr::Ident(name) = &body.exprs[expr_id]
            && scope.non_effectively_final.expression(expr_id, name)
        {
            return Err(BytecodeError::at_line(format!("local variable used in a guard must be final or effectively final: {name}"), scope.line).with_code("B0106"));
        }
        if let Some(name) = crate::hir::pattern::duplicate_binding(body, expr_id) {
            return Err(BytecodeError::at_line(format!("binding variable {name} is already defined"), scope.line).with_code("B0106"));
        }
        // Keep the recursive member/lambda paths separate from the large
        // match below: debug builds otherwise reserve every branch's scratch
        // space at every level of a chain.
        match &body.exprs[expr_id] {
            Expr::FieldAccess { target, field } => {
                self.validate_receiver_expr(body, scope, *target)?;
                self.validate_field_access(body, scope, *target, *field)
            }
            Expr::MethodCall { target, method, args } => {
                self.validate_call_expression(body, scope, expr_id, target, method, args)
            }
            Expr::Lambda { .. } => self.validate_lambda_expression(body, scope, expr_id),
            _ => self.validate_other_expression(body, scope, expr_id),
        }?;
        self.expr_ty(body, scope, expr_id);
        Ok(())
    }

    fn validate_lambda_expression(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        expr_id: ExprId,
    ) -> ValidateResult<()> {
        let Expr::Lambda { params, body: lambda, target_ty, captured_locals, reference, .. } =
            &body.exprs[expr_id] else { unreachable!("lambda expression") };
        let Some(target) = target_ty else {
            return Err(BytecodeError::at_line(
                "lambda expression requires a target type",
                scope.line,
            )
            .with_code("B0106"));
        };
        if !self
            .catalog
            .type_accessible_from(target, self.class_name.as_str())
        {
            return Err(BytecodeError::at_line(
                "functional target type is not accessible",
                scope.line,
            )
            .with_code("B0106"));
        }
        if reference.is_none() && self.catalog.generic_function(target) {
            return Err(BytecodeError::at_line(
                "lambda cannot implement a generic function descriptor",
                scope.line,
            )
            .with_code("B0106"));
        }
        if let Some(LambdaReference::BoundMethod { receiver, .. }) = reference {
            self.validate_receiver_expr(body, scope, *receiver)?;
        }
        if let Some(sam) = self.catalog.functional_method_for_type(target) {
            if let Some(LambdaReference::TypeMethod { owner, method }) = reference {
                self.validate_unbound_polymorphic_reference(owner, method.as_str(), &sam.params, scope.line)?;
            }
            let invalid_static = match reference {
                Some(LambdaReference::BoundMethod {
                    receiver, method, ..
                }) => {
                    let ty = self.expr_ty(body, scope, *receiver);
                    self.catalog
                        .resolve_instance_method(&ty, method.as_str(), &sam.params)
                        .is_none()
                        && self
                            .catalog
                            .resolve_static_method(
                                &ty.internal_name(),
                                method.as_str(),
                                &sam.params,
                            )
                            .is_some()
                }
                Some(LambdaReference::TypeMethod {
                    owner: owner @ Ty::Applied(..),
                    method,
                }) => self
                    .catalog
                    .resolve_static_method(
                        &owner.internal_name(),
                        method.as_str(),
                        &sam.params,
                    )
                    .is_some(),
                _ => false,
            };
            if invalid_static {
                return Err(BytecodeError::at_line(
                    "invalid reference to static method",
                    scope.line,
                )
                .with_code("B0106"));
            }
        }
        for cap in captured_locals {
            if scope
                .non_effectively_final
                .expression(expr_id, &cap.source_name.unwrap_or(cap.name))
            {
                return Err(BytecodeError::at_line(
                    format!(
                        "local variables referenced from a lambda expression must be final or effectively final: {}",
                        cap.name
                    ),
                    scope.line,
                )
                .with_code("B0106"));
            }
        }
        let mut lambda_scope = scope.clone();
        lambda_scope.inferred_throws = std::rc::Rc::new(std::cell::RefCell::new(HashMap::new()));
        // A lambda executes later; it is never the enclosing class's
        // initialization context, even when declared in a constructor.
        lambda_scope.in_init = false;
        lambda_scope.in_anon_ctor = false;
        lambda_scope.in_member_reference = reference.is_some();
        lambda_scope.forbid_enum_static_owner = None;
        lambda_scope.try_frames.clear();
        lambda_scope.loop_depth = 0;
        lambda_scope.switch_depth = 0;
        lambda_scope.labels.clear();
        for capture in captured_locals {
            lambda_scope.locals.insert(capture.name, capture.ty.clone());
        }
        let sam = if let Some(ty) = target_ty {
            let Some(sam) = self
                .catalog
                .functional_method_for_type(ty)
                .filter(|m| m.params.len() == params.len())
            else {
                return Err(BytecodeError::at_line(
                    format!("incompatible types: {ty} is not a functional interface"),
                    scope.line,
                )
                .with_code("B0106"));
            };
            for (param, expected_param) in params.iter().zip(&sam.params) {
                if param.explicit_ty
                    && let Some(actual_param) = &param.ty
                    && actual_param.erasure() != expected_param.erasure()
                {
                    return Err(BytecodeError::at_line(
                        format!(
                            "incompatible parameter types in lambda expression: expected {expected_param}, found {actual_param}"
                        ),
                        scope.line,
                    )
                    .with_code("B0106"));
                }
            }
            lambda_scope.return_ty = Some(sam.return_ty.clone());
            lambda_scope.allowed_throws =
                self.effective_method_throws(&sam, Some(ty), &[]);
            Some(sam)
        } else {
            lambda_scope.allowed_throws.clear();
            None
        };
        for param in params {
            if lambda_scope.locals.contains_key(&param.name) {
                return Err(BytecodeError::at_line(
                    format!("variable {} is already defined", param.name),
                    scope.line,
                )
                .with_code("B0106"));
            }
            lambda_scope
                .locals
                .insert(param.name, param.ty.clone().unwrap_or(Ty::object()));
            if param.is_final {
                lambda_scope.final_locals.insert(param.name);
                lambda_scope.initialized_finals.insert(param.name);
            }
        }
        let result: ValidateResult<()> = match lambda {
            LambdaBody::Expr(expr) => {
                self.validate_expr(body, &mut lambda_scope, *expr)?;
                if let Some(sam) = sam {
                    if sam.return_ty == Ty::Void {
                        if !is_statement_expression(body, *expr) {
                            return Err(BytecodeError::at_line(
                                "incompatible types: bad return type in lambda expression",
                                scope.line,
                            )
                            .with_code("B0106"));
                        }
                    } else {
                        self.check_assignment(
                            body,
                            &mut lambda_scope,
                            *expr,
                            &sam.return_ty,
                        )?;
                    }
                }
                Ok(())
            }
            LambdaBody::Block(block) => {
                self.validate_block(body, &mut lambda_scope, block)?;
                if let Some(sam) = sam
                    && sam.return_ty != Ty::Void
                    && !block_definitely_returns(body, block)
                {
                    return Err(BytecodeError::at_line(
                        "missing return statement in lambda block",
                        scope.line,
                    )
                    .with_code("B0106"));
                }
                Ok(())
            }
        };
        result?;
        let bindings = lambda_scope.inferred_throws.borrow();
        if !bindings.is_empty() {
            let inferred = crate::ty::generic::substitute(target, &bindings);
            scope.expr_types.borrow_mut().insert(expr_id, inferred);
        }
        Ok(())
    }

    fn validate_other_expression(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        expr_id: ExprId,
    ) -> ValidateResult<()> {
        match &body.exprs[expr_id] {
            Expr::NewObject {
                class,
                args,
                anonymous,
            } => {
                if let Some(expr) = anonymous.as_ref().and_then(|info| info.super_enclosing_instance) {
                    self.validate_expr(body, scope, expr)?;
                    access::qualifier(&self.catalog, class, &self.expr_ty(body, scope, expr), scope.line)?;
                }
                validate_type_arguments(class, &self.catalog)?;
                if !body.diamond_creations.contains(&expr_id)
                    && let Ty::Applied(_, arguments) = class
                    && arguments
                        .iter()
                        .any(|ty| matches!(ty, Ty::Wildcard(_) | Ty::WildcardSuper(_)))
                {
                    return Err(BytecodeError::at_line(
                        "wildcard type argument cannot be instantiated",
                        scope.line,
                    )
                    .with_code("B0106"));
                }
                if matches!(class, Ty::TypeVar(..)) {
                    return Err(BytecodeError::at_line(
                        "type variable cannot be instantiated",
                        scope.line,
                    )
                    .with_code("B0106"));
                }
                if anonymous.as_ref().is_none_or(|info| info.is_local)
                    && self.catalog.class_access_flags(&class.internal_name())
                        & (crate::classfile::ACC_ABSTRACT | crate::classfile::ACC_INTERFACE)
                        != 0
                {
                    return Err(BytecodeError::at_line(
                        format!("{class} is abstract; cannot be instantiated"),
                        scope.line,
                    )
                    .with_code("B0106"));
                }
                if let Some(anon) = anonymous {
                    if let Some(expr) = anon.enclosing_instance {
                        self.validate_expr(body, scope, expr)?;
                        access::qualifier(&self.catalog, class, &self.expr_ty(body, scope, expr), scope.line)?;
                    }
                    access::anonymous_outer(&self.catalog, class, anon, scope.line)?;
                    for cap in &anon.captured_locals {
                        if scope
                            .non_effectively_final
                            .expression(expr_id, &cap.source_name.unwrap_or(cap.name))
                        {
                            return Err(BytecodeError::at_line(
                                format!(
                                    "local variables referenced from an inner class must be final or effectively final: {}",
                                    cap.name
                                ),
                                scope.line,
                            )
                            .with_code("B0106"));
                        }
                    }
                }
                for arg in args {
                    self.validate_expr(body, scope, *arg)?;
                }
                if body.incompatible_diamond_targets.contains(&expr_id) {
                    return Err(BytecodeError::at_line(
                        "cannot infer type arguments for diamond constructor: incompatible target constraints", scope.line,
                    ).with_code("B0106"));
                }
                if scope.before_super_ctor
                    && anonymous.is_none()
                    && let Some((outer, _)) = class.internal_name().rsplit_once('$')
                    && !self.catalog.is_interface(&class.internal_name())
                    && self.catalog.is_subtype(self.class_name.as_str(), outer)
                {
                    let is_static_inner = (self.catalog.class_access_flags(&class.internal_name())
                        & crate::classfile::ACC_STATIC
                        != 0)
                        || self
                            .catalog
                            .inner_class(&class.internal_name())
                            .is_some_and(|ic| ic.access_flags & crate::classfile::ACC_STATIC != 0);
                    if !is_static_inner {
                        return Err(BytecodeError::at_line(
                            "cannot reference this before supertype constructor has been called",
                            scope.line,
                        )
                        .with_code("B0106"));
                    }
                }
                if !(anonymous.is_some() && self.catalog.is_interface(&class.internal_name())) {
                    let inference_site = body.constructor_invocation_site(expr_id, class);
                    let class = &inference_site;
                    let arg_types: Vec<Ty> =
                        args.iter().map(|a| crate::hir::infer::invocation_argument_ty(&ValidationTypeEnv {validator:self,scope}, body, *a)).collect();
                    if let Some(ctor) = self.catalog.resolve_constructor_for_type_from(
                        class,
                        &arg_types,
                        self.class_name.as_str(),
                        anonymous.as_ref().is_some_and(|info| !info.is_local),
                    ) {
                        access::constructor(&self.catalog, self.class_name.as_str(), &ctor,
                            anonymous.as_ref().is_some_and(|info| !info.is_local), scope.line)?;
                        if !body.explicit_type_arguments.contains_key(&expr_id)
                            && let Some(error) = self.catalog.inferred_type_argument_error(&ctor, class, &arg_types) {
                            return Err(BytecodeError::at_line(error, scope.line).with_code("B0106"));
                        }
                        self.check_method_throws(scope, &ctor, Some(class), &arg_types)?;
                        let instantiated = if body.explicit_type_arguments.contains_key(&expr_id) {
                            self.apply_explicit_type_arguments(body, scope, expr_id, ctor, class)?
                        } else {
                            self.catalog.instantiate(ctor, Some(class), &arg_types)
                        };
                        if !scope.in_member_reference {
                            access::varargs(&self.catalog, self.class_name.as_str(), &instantiated, &arg_types, scope.line)?;
                        }
                        for (arg, expected) in args
                            .iter()
                            .zip(instantiated.argument_types(&self.catalog, &arg_types))
                        {
                            self.check_call_argument(body, scope, *arg, &expected)?;
                        }
                    } else if !args.is_empty()
                        || self
                            .catalog
                            .declared_methods(&class.internal_name())
                            .iter()
                            .any(|m| m.name == "<init>")
                    {
                        return Err(BytecodeError::at_line(
                            format!("no suitable constructor found for {class}"),
                            scope.line,
                        )
                        .with_code("B0106"));
                    }
                }
                if let Some(info) = anonymous && !info.is_local {
                    for ctor in self.catalog.declared_methods(info.class_name.as_str())
                        .into_iter().filter(|method| method.name == "<init>") {
                        for thrown in self.catalog.method_throws(&ctor.owner, "<init>", &ctor.descriptor) {
                            self.check_thrown(scope, &thrown)?;
                        }
                    }
                }
                Ok(())
            }
            Expr::ConstructorCall {
                owner,
                args,
                enclosing_instance,
            } => {
                let mut ctor_arg_scope = scope.clone();
                ctor_arg_scope.before_super_ctor = true;
                if let Some(receiver) = enclosing_instance {
                    self.validate_expr(body, &mut ctor_arg_scope, *receiver)?;
                    access::qualifier(&self.catalog, owner, &self.expr_ty(body, scope, *receiver), scope.line)?;
                }
                for arg in args {
                    self.validate_expr(body, &mut ctor_arg_scope, *arg)?;
                }
                if !scope.in_anon_ctor {
                    let arg_types: Vec<Ty> =
                        args.iter().map(|a| crate::hir::infer::invocation_argument_ty(&ValidationTypeEnv {validator:self,scope}, body, *a)).collect();
                    if let Some(ctor) = self
                        .catalog
                        .resolve_constructor_for_type(owner, &arg_types)
                    {
                        access::constructor(&self.catalog, self.class_name.as_str(), &ctor,
                            self.catalog.is_subtype(self.class_name.as_str(), &ctor.owner), scope.line)?;
                        if !body.explicit_type_arguments.contains_key(&expr_id)
                            && let Some(error) = self.catalog.inferred_type_argument_error(&ctor, owner, &arg_types) {
                            return Err(BytecodeError::at_line(error, scope.line).with_code("B0106"));
                        }
                        self.check_method_throws(scope, &ctor, Some(owner), &arg_types)?;
                        if body.explicit_type_arguments.contains_key(&expr_id) {
                            let reference = self
                                .apply_explicit_type_arguments(body, scope, expr_id, ctor, owner)?;
                            for (arg, expected) in args
                                .iter()
                                .zip(reference.argument_types(&self.catalog, &arg_types))
                            {
                                self.check_call_argument(body, scope, *arg, &expected)?;
                            }
                        }
                    } else if !arg_types.is_empty() || self.catalog.declared_methods(&owner.internal_name())
                        .iter().any(|method| method.name == "<init>") {
                        return Err(BytecodeError::at_line(format!(
                            "no applicable or unambiguous constructor for {owner}"), scope.line).with_code("B0106"));
                    }
                }
                Ok(())
            }
            Expr::NewArray {
                element_type,
                dimensions,
                initializer,
            } => {
                validate_type_arguments(element_type, &self.catalog)?;
                if !is_reifiable_type(element_type) {
                    return Err(BytecodeError::at_line("generic array creation", scope.line)
                        .with_code("B0106"));
                }
                validate_array_dimensions(element_type, dimensions.len())?;
                for dimension in dimensions.iter().flatten() {
                    self.validate_expr(body, scope, *dimension)?;
                    self.check_index(body, scope, *dimension)?;
                }
                if let Some(initializer) = initializer {
                    for element in &initializer.elements {
                        self.validate_expr(body, scope, *element)?;
                    }
                }
                Ok(())
            }
            Expr::ArrayAccess { array, index } => {
                self.validate_expr(body, scope, *array)?;
                self.validate_expr(body, scope, *index)?;
                if !matches!(self.expr_ty(body, scope, *array).erasure(), Ty::Array(_)) {
                    return Err(
                        BytecodeError::at_line("array required for indexing", scope.line)
                            .with_code("B0106"),
                    );
                }
                self.check_index(body, scope, *index)
            }
            Expr::Cast { ty, expr } => {
                validate_type_arguments(ty, &self.catalog)?;
                validate_array_dimensions(ty, 0)?;
                self.validate_expr(body, scope, *expr)?;
                self.check_cast(body, scope, *expr, ty)
            }
            Expr::Instanceof { ty, expr, record, .. } => {
                validate_type_arguments(ty, &self.catalog)?;
                validate_array_dimensions(ty, 0)?;
                self.validate_expr(body, scope, *expr)?;
                let source = self.expr_ty(body, scope, *expr);
                if source.is_primitive() || ty.is_primitive() {
                    return Err(BytecodeError::at_line("instanceof requires reference types", scope.line).with_code("B0106"));
                }
                if !crate::hir::pattern::checked_cast(&self.catalog, &source, ty) {
                    return Err(BytecodeError::at_line("unsafe unchecked pattern type", scope.line).with_code("B0106"));
                }
                self.check_cast(body, scope, *expr, ty)?;
                if let Some(record) = record { self.validate_record_components(body, scope, record)?; }
                Ok(())
            }
            Expr::ClassLiteral(Ty::TypeVar(..)) => Err(BytecodeError::at_line(
                "cannot select class literal from a type variable",
                scope.line,
            )
            .with_code("B0106")),
            Expr::ClassLiteral(ty) => {
                let mut component = ty;
                while let Ty::Array(element) = component {
                    component = element;
                }
                if matches!(component, Ty::TypeVar(..) | Ty::Applied(..)) {
                    return Err(BytecodeError::at_line(
                        "type variable or parameterized type cannot be used in a class literal",
                        scope.line,
                    )
                    .with_code("B0106"));
                }
                validate_array_dimensions(ty, 0)
            }
            Expr::Unary { op, operand } => {
                self.validate_expr(body, scope, *operand)?;
                self.check_unary(body, scope, op, *operand)
            }
            Expr::PostInc(operand) | Expr::PostDec(operand) => {
                self.validate_expr(body, scope, *operand)?;
                self.check_unary(body, scope, &UnaryOp::PreInc, *operand)
            }
            Expr::Parens(operand) => {
                if matches!(body.exprs[*operand], Expr::ClassName(_)) {
                    return Err(BytecodeError::at_line(
                        "type name is not an expression",
                        scope.line,
                    )
                    .with_code("B0106"));
                }
                self.validate_expr(body, scope, *operand)
            }
            Expr::Binary { op: op @ (BinaryOp::AndAnd | BinaryOp::OrOr), left, right } => {
                self.validate_expr(body, scope, *left)?;
                let mut right_scope = scope.clone();
                introduce_pattern_bindings(body, *left, *op == BinaryOp::AndAnd, &mut right_scope);
                self.validate_expr(body, &mut right_scope, *right)?;
                self.check_binary(body, &right_scope, op, *left, *right)
            }
            Expr::Binary { .. } | Expr::Assign { .. } => {
                let mut work = vec![(expr_id, false)];
                while let Some((expr, expanded)) = work.pop() {
                    if expanded {
                        match &body.exprs[expr] {
                            Expr::Binary { op, left, right } => {
                                self.check_binary(body, scope, op, *left, *right)?
                            }
                            Expr::Assign { op, target, value } => {
                                self.check_compound(body, scope, op, *target, *value)?
                            }
                            _ => unreachable!(),
                        }
                        self.expr_ty(body, scope, expr);
                        continue;
                    }
                    match &body.exprs[expr] {
                        Expr::Assign {
                            op: AssignOp::Plain,
                            target,
                            value,
                        } if unwrapped_ident(body, *target).is_some() => {
                            let name = unwrapped_ident(body, *target).unwrap();
                            let mut target_scope = scope.clone();
                            target_scope.uninitialized_locals.remove(&name);
                            target_scope.uninit_switch_vars.remove(&name);
                            target_scope.uninitialized_fields.remove(&name);
                            target_scope.initializer_position = None;
                            self.validate_identifier(&target_scope, name)?;
                            work.push((expr, true));
                            work.push((*value, false));
                        }
                        Expr::Binary { op: BinaryOp::AndAnd | BinaryOp::OrOr, .. } => {
                            self.validate_expr(body, scope, expr)?;
                        }
                        Expr::Binary { left, right, .. }
                        | Expr::Assign {
                            target: left,
                            value: right,
                            ..
                        } => {
                            work.push((expr, true));
                            work.push((*right, false));
                            work.push((*left, false));
                        }
                        _ => self.validate_expr(body, scope, expr)?,
                    }
                }
                Ok(())
            }
            Expr::Ternary {
                condition,
                then_expr,
                else_expr,
            } => {
                self.validate_expr(body, scope, *condition)?;
                self.check_boolean(body, scope, *condition)?;
                let mut then_scope = scope.clone();
                introduce_pattern_bindings(body, *condition, true, &mut then_scope);
                self.validate_expr(body, &mut then_scope, *then_expr)?;
                let mut else_scope = scope.clone();
                introduce_pattern_bindings(body, *condition, false, &mut else_scope);
                self.validate_expr(body, &mut else_scope, *else_expr)
            }
            Expr::Switch {
                selector, cases, ..
            } => self.validate_switch(body, scope, *selector, cases, true),
            Expr::MethodRef { target, .. } => self.validate_expr(body, scope, *target),
            Expr::IntLiteral(_)
            | Expr::LongLiteral(_)
            | Expr::FloatLiteral(_)
            | Expr::DoubleLiteral(_)
            | Expr::BoolLiteral(_)
            | Expr::CharLiteral(_)
            | Expr::StringLiteral(_)
            | Expr::StringLiteralUnits(_)
            | Expr::NullLiteral
            | Expr::ClassName(_) => Ok(()),
            Expr::EnclosingThis(target) => {
                self.validate_enclosing_instance(scope, &target.internal_name(), false)
            }
            Expr::QualifiedThis(target) => {
                self.validate_enclosing_instance(scope, &target.internal_name(), true)
            }
            Expr::Super | Expr::QualifiedSuper { .. } => Err(BytecodeError::at_line(
                "super must qualify a member or constructor invocation", scope.line,
            ).with_code("B0106")),
            Expr::This => self.validate_instance_reference(scope),
            Expr::Ident(name) => self.validate_identifier(scope, *name),
            Expr::FieldAccess { .. } | Expr::MethodCall { .. } | Expr::Lambda { .. } => unreachable!("validated by expression dispatcher"),
        }
    }

    fn validate_receiver_expr(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        expr_id: ExprId,
    ) -> ValidateResult<()> {
        if static_class_name(body, expr_id).is_some() {
            return Ok(());
        }
        match &body.exprs[expr_id] {
            Expr::Super => self.validate_instance_reference(scope),
            Expr::QualifiedSuper { owner, .. } => self.validate_enclosing_instance(scope, &owner.internal_name(), true),
            _ => self.validate_expr(body, scope, expr_id),
        }?;
        let mut expression = expr_id;
        while let Expr::Parens(inner) = body.exprs[expression] { expression = inner; }
        if let Expr::MethodCall { args, .. } = &body.exprs[expression] {
            // A receiver invocation is standalone. Default throws variables
            // only after all arguments have contributed their real witnesses.
            let mut defaults = HashMap::new();
            for argument in args {
                let mut argument = *argument;
                while let Expr::Parens(inner) = body.exprs[argument] { argument = inner; }
                if !matches!(body.exprs[argument], Expr::Lambda { .. }) { continue; }
                let actual = self.expr_ty(body, scope, argument);
                let Some(sam) = self.catalog.functional_method_for_type(&actual) else { continue; };
                for thrown in self.effective_method_throws(&sam, Some(&actual), &[]) {
                    let Ty::TypeVar(name, bounds) = &thrown else { continue; };
                    // JLS 18.4 permits these proper upper bounds only.
                    if !thrown.is_capture()
                        && !scope.declared_type_variables.contains(name)
                        && bounds.iter().all(|bound| matches!(bound,
                            Ty::Class(owner) if matches!(owner.as_str(),
                                "java/lang/Object" | "java/lang/Exception" | "java/lang/Throwable")
                                || self.catalog.is_reference_assignable(&Ty::class("java/lang/Throwable"), bound)))
                    {
                        defaults.insert(*name, Ty::class("java/lang/RuntimeException"));
                    }
                }
            }
            if !defaults.is_empty() {
                let actual = self.expr_ty(body, scope, expression);
                let inferred = crate::ty::generic::substitute(&actual, &defaults);
                scope.expr_types.borrow_mut().insert(expression, inferred.clone());
                scope.expr_types.borrow_mut().insert(expr_id, inferred);
            }
        }
        Ok(())
    }

    fn validate_instance_reference(&self, scope: &MethodScope) -> ValidateResult<()> {
        if scope.is_static {
            Err(BytecodeError::at_line("non-static this or super cannot be referenced from a static context", scope.line).with_code("B0106"))
        } else if scope.before_super_ctor {
            Err(BytecodeError::at_line("cannot reference this before supertype constructor has been called", scope.line).with_code("B0106"))
        } else { Ok(()) }
    }

    fn validate_enclosing_instance(&self, scope: &MethodScope, owner: &str, exact: bool) -> ValidateResult<()> {
        let mut receiver = self.class_name.to_string();
        let mut current = true;
        let mut visited = HashSet::new();
        while visited.insert(receiver.clone()) {
            if receiver == owner || (!exact && self.catalog.is_subtype(&receiver, owner)) {
                if !scope.is_static {
                    if current && scope.before_super_ctor {
                        return Err(BytecodeError::at_line(
                            "cannot reference this before supertype constructor has been called", scope.line,
                        ).with_code("B0106"));
                    }
                    return Ok(());
                }
                break;
            }
            let Some(outer) = self.catalog.enclosing_instance(&receiver) else { break; };
            receiver = outer.internal_name();
            current = false;
        }
        Err(BytecodeError::at_line(
            format!("no initialized enclosing instance of {owner} is available"), scope.line,
        ).with_code("B0106"))
    }

    fn validate_identifier(&self, scope: &MethodScope, name: Ustr) -> ValidateResult<()> {
        if scope.locals.contains_key(&name) {
            return Ok(());
        }
        if self.catalog.has_ambiguous_field_from(self.class_name.as_str(), name.as_str(), self.class_name.as_str()) {
            return Err(BytecodeError::at_line(format!("reference to field {name} is ambiguous"), scope.line).with_code("B0106"));
        }
        if scope.is_static && self.captured_fields.contains_key(&name) {
            return Err(BytecodeError::at_line(
                format!(
                    "non-static captured variable {name} cannot be referenced from a static context"
                ),
                scope.line,
            )
            .with_code("B0106"));
        }
        if scope.uninitialized_fields.contains(&name) {
            return Err(BytecodeError::at_line(
                format!("variable {name} might not have been initialized"),
                scope.line,
            )
            .with_code("B0106"));
        }
        if let Some(field) = self
            .catalog
            .resolve_field(&Ty::Class(self.class_name), name.as_str())
        {
            if let Some(enum_owner) = scope.forbid_enum_static_owner
                && field.owner == enum_owner.as_str()
                && field.access_flags & crate::classfile::ACC_STATIC != 0
                && self
                    .catalog
                    .constant_value(enum_owner.as_str(), name.as_str())
                    .is_none()
            {
                return Err(BytecodeError::at_line(
                    format!("illegal reference to static field {name} from initializer"),
                    scope.line,
                )
                .with_code("B0106"));
            }
            if (scope.is_static || scope.before_super_ctor)
                && field.access_flags & crate::classfile::ACC_STATIC == 0
            {
                return Err(BytecodeError::at_line(
                    format!(
                        "non-static variable {name} cannot be referenced from a static context"
                    ),
                    scope.line,
                )
                .with_code("B0106"));
            }
            if scope.initializer_position.zip(self.field_positions.get(&name)).is_some_and(
                |((current, is_static), (declaration, field_static))| current <= *declaration && is_static == *field_static) {
                return Err(BytecodeError::at_line(format!("illegal forward reference to field {name}"), scope.line).with_code("B0106"));
            }
            return Ok(());
        }
        if let Some(enum_owner) = scope.forbid_enum_static_owner
            && let Some(field) = self
                .catalog
                .enclosing_field(self.class_name.as_str(), name.as_str())
            && field.owner == enum_owner.as_str()
            && field.access_flags & crate::classfile::ACC_STATIC != 0
            && self
                .catalog
                .constant_value(enum_owner.as_str(), name.as_str())
                .is_none()
        {
            return Err(BytecodeError::at_line(
                format!("illegal reference to static field {name} from initializer"),
                scope.line,
            )
            .with_code("B0106"));
        }
        let mut lexical_owner = self.class_name.as_str();
        while let Some((outer, _)) = lexical_owner.rsplit_once('$') {
            if let Some(field) = self.catalog.resolve_field(&Ty::class(outer), name.as_str()) {
                if field.access_flags & crate::classfile::ACC_STATIC == 0 {
                    let Some((receiver, _)) = self.catalog.enclosing_field_with_receiver(self.class_name.as_str(), name.as_str())
                        .filter(|(_, member)| member.owner == field.owner) else {
                        return Err(BytecodeError::at_line("no initialized enclosing instance containing this field", scope.line).with_code("B0106"));
                    };
                    self.validate_enclosing_instance(scope, &receiver.internal_name(), true)?;
                }
                break;
            }
            lexical_owner = outer;
        }
        if scope.locals.contains_key(&name)
            || self
                .catalog
                .enclosing_field(self.class_name.as_str(), name.as_str())
                .is_some_and(|field| {
                    !scope.is_static || field.access_flags & crate::classfile::ACC_STATIC != 0
                })
            || self.captured_fields.contains_key(&name)
            || self.fields.contains_key(&name)
            || self.outer_fields.contains_key(&name)
            || self.enclosing_static_owner.is_some_and(|owner| {
                self.catalog
                    .resolve_lexical_static_field(owner.as_str(), name.as_str())
                    .is_some()
            })
        {
            return Ok(());
        }
        Err(unresolved_variable(name, scope.line))
    }

    fn validate_field_access(
        &self,
        body: &Body,
        scope: &MethodScope,
        target: ExprId,
        field: Ustr,
    ) -> ValidateResult<()> {
        let access_site = match &body.exprs[target] {
            Expr::Super => self.class_name.to_string(),
            Expr::QualifiedSuper { owner, .. } => owner.internal_name(),
            _ => self.expr_ty(body, scope, target).internal_name(),
        };
        if self.catalog.has_ambiguous_field_at(&self.expr_ty(body, scope, target).internal_name(), field.as_str(), self.class_name.as_str(), &access_site) {
            return Err(BytecodeError::at_line(format!("reference to field {field} is ambiguous"), scope.line).with_code("B0106"));
        }
        if matches!(body.exprs[target], Expr::Super | Expr::QualifiedSuper { .. })
            && self.catalog.is_interface(&self.expr_ty(body, scope, target).internal_name())
        {
            return Err(BytecodeError::at_line("interface super cannot be used to access a field", scope.line).with_code("B0106"));
        }
        if field.as_str() == "length"
            && matches!(self.expr_ty(body, scope, target).erasure(), Ty::Array(_))
        {
            let receiver = self.expr_ty(body, scope, target);
            if !self.catalog.type_accessible_from(&receiver, self.class_name.as_str()) {
                return Err(BytecodeError::at_line("array receiver type is not accessible", scope.line).with_code("B0106"));
            }
            return Ok(());
        }
        if let Some(owner) = static_class_name(body, target) {
            if let Some(reference) = self.catalog.resolve_static_field_from(owner, field.as_str(), self.class_name.as_str()) {
                access::field(&self.catalog, self.class_name.as_str(), &Ty::class(owner), &reference, scope.line)?;
            }
            if !self.has_static_field(owner, field) {
                return Err(unresolved_field(
                    field,
                    &display_internal_name(owner),
                    scope.line,
                ));
            }
            if let Some(enum_owner) = scope.forbid_enum_static_owner
                && owner == enum_owner.as_str()
                && self
                    .catalog
                    .constant_value(enum_owner.as_str(), field.as_str())
                    .is_none()
            {
                return Err(BytecodeError::at_line(
                    format!("illegal reference to static field {field} from initializer"),
                    scope.line,
                )
                .with_code("B0106"));
            }
            return Ok(());
        }
        if matches!(body.exprs[target], Expr::This) {
            if self.fields.contains_key(&field)
                || self.catalog.resolve_field(&self.catalog.symbolic_type(self.class_name.as_str()), field.as_str()).is_some()
            {
                return Ok(());
            }
            return Err(unresolved_field(
                field,
                &display_internal_name(self.class_name.as_str()),
                scope.line,
            ));
        }

        let receiver = self.expr_ty(body, scope, target);
        if let Some(reference) = self.catalog.resolve_field_from(&receiver, field.as_str(), self.class_name.as_str()) {
            let access_receiver = match &body.exprs[target] {
                Expr::Super => self.catalog.symbolic_type(self.class_name.as_str()),
                Expr::QualifiedSuper { owner, .. } => owner.clone(),
                _ => receiver.clone(),
            };
            access::field(&self.catalog, self.class_name.as_str(), &access_receiver, &reference, scope.line)?;
            return Ok(());
        }
        if self.is_current_class_ty(&receiver) && self.fields.contains_key(&field) {
            return Ok(());
        }
        Err(unresolved_field(field, &receiver.to_string(), scope.line))
    }

    fn apply_explicit_type_arguments(
        &self,
        body: &Body,
        scope: &MethodScope,
        expr: ExprId,
        method: crate::call_resolver::MethodRef,
        receiver: &Ty,
    ) -> ValidateResult<crate::call_resolver::MethodRef> {
        let Some(arguments) = body.explicit_type_arguments.get(&expr) else {
            return Ok(method);
        };
        let (method, throws) = self
            .catalog
            .with_explicit_type_arguments(method, receiver, arguments)
            .map_err(|message| BytecodeError::at_line(message, scope.line).with_code("B0106"))?;
        for thrown in throws {
            self.check_thrown(scope, &thrown)?;
        }
        Ok(method)
    }

    fn validate_unbound_polymorphic_reference(
        &self, owner: &Ty, method: &str, parameters: &[Ty], line: Option<u16>,
    ) -> ValidateResult<()> {
        if let Some((receiver, arguments)) = parameters.split_first()
            && self.catalog.resolve_signature_polymorphic_method(owner, method, arguments).is_some()
            && self.catalog.is_reference_assignable(receiver, owner)
        {
            // javac specializes with the complete SAM descriptor, then checks
            // the unbound invocation after removing its receiver parameter.
            return Err(BytecodeError::at_line(
                "invalid method reference: incompatible signature-polymorphic parameter count", line,
            ).with_code("B0106"));
        }
        Ok(())
    }

    fn validate_method_call(
        &self,
        body: &Body,
        scope: &MethodScope,
        target: Option<ExprId>,
        method: Ustr,
        args: &[ExprId],
    ) -> ValidateResult<crate::call_resolver::MethodRef> {
        let arg_types = args
            .iter()
            .map(|arg| crate::hir::infer::invocation_argument_ty(&ValidationTypeEnv {validator:self,scope}, body, *arg))
            .collect::<Vec<_>>();

        if let Some(target) = target {
            if let Some(owner) = static_class_name(body, target) {
                if let Some(method_ref) =
                    self.catalog
                        .resolve_static_method(owner, method.as_str(), &arg_types)
                {
                    let owner_ty = Ty::class(owner);
                    self.check_method_throws(scope, &method_ref, Some(&owner_ty), &arg_types)?;
                    return Ok(method_ref);
                }
                return Err(unresolved_method(
                    method,
                    &arg_types,
                    &display_internal_name(owner),
                    scope.line,
                ));
            }

            let receiver = self.expr_ty(body, scope, target);
            if matches!(body.exprs[target], Expr::Super)
                && self
                    .catalog
                    .resolve_instance_method(&receiver, method.as_str(), &arg_types)
                    .is_some_and(|m| m.access_flags & crate::classfile::ACC_ABSTRACT != 0)
            {
                return Err(BytecodeError::at_line(
                    "abstract method cannot be invoked through super",
                    scope.line,
                )
                .with_code("B0106"));
            }
            if let Some(method_ref) =
                self.catalog
                    .resolve_instance_method(&receiver, method.as_str(), &arg_types)
            {
                if matches!(body.exprs[target], Expr::Super)
                    && self.catalog.is_interface(&receiver.internal_name())
                {
                    let direct = self.catalog.direct_parents(self.class_name.as_str());
                    let interface = receiver.internal_name();
                    let redundant = !direct.iter().any(|parent| parent.as_str() == interface)
                        || direct.iter().any(|parent| {
                            parent.as_str() != interface
                                && self.catalog.is_subtype(parent.as_str(), &interface)
                        });
                    let overridden = self
                        .catalog
                        .resolve_instance_method(
                            &Ty::Class(self.class_name),
                            method.as_str(),
                            &arg_types,
                        )
                        .is_some_and(|current| {
                            current.owner != self.class_name.as_str()
                                && current.owner != method_ref.owner
                                && self.catalog.is_subtype(&current.owner, &method_ref.owner)
                        });
                    if redundant
                        || overridden
                        || (method_ref.owner == "java/lang/Object"
                            && method_ref.access_flags & crate::classfile::ACC_FINAL == 0)
                        || method_ref.access_flags & crate::classfile::ACC_PRIVATE != 0
                    {
                        return Err(BytecodeError::at_line(
                            "illegal default super call",
                            scope.line,
                        )
                        .with_code("B0106"));
                    }
                }
                self.check_method_throws(scope, &method_ref, Some(&receiver), &arg_types)?;
                return Ok(method_ref);
            }
            if !self.catalog.is_interface(&receiver.internal_name())
                && let Some(method_ref) = self
                    .catalog
                    .resolve_static_method(&receiver.internal_name(), method.as_str(), &arg_types)
                    .filter(|m| !m.is_interface)
            {
                self.check_method_throws(scope, &method_ref, Some(&receiver), &arg_types)?;
                return Ok(method_ref);
            }

            if is_current_instance(body, target) {
                return self.validate_current_class_call(method, &arg_types, false, scope);
            }

            return Err(unresolved_method(
                method,
                &arg_types,
                &receiver.to_string(),
                scope.line,
            ));
        }

        self.validate_current_class_call(method, &arg_types, true, scope)
    }

    fn validate_current_class_call(
        &self, method: Ustr, arg_types: &[Ty], allow_static: bool, scope: &MethodScope,
    ) -> ValidateResult<crate::call_resolver::MethodRef> {
        let line = scope.line;
        let missing = || unresolved_method(method, arg_types,
            &display_internal_name(self.class_name.as_str()), line);
        let check = |m: crate::call_resolver::MethodRef, receiver: &Ty, own: bool| {
            if m.access_flags & crate::classfile::ACC_STATIC == 0 {
                if scope.is_static {
                    return Err(BytecodeError::at_line(format!("non-static method {method} cannot be referenced from a static context"), line).with_code("B0106"));
                }
                if own && scope.before_super_ctor {
                    return Err(BytecodeError::at_line("cannot reference this before supertype constructor has been called", line).with_code("B0106"));
                }
                if !own { self.validate_enclosing_instance(scope, &m.owner, false)?; }
            }
            self.check_method_throws(scope, &m, Some(receiver), arg_types)?;
            Ok(m)
        };
        let owner_ty = self.catalog.symbolic_type(self.class_name.as_str());
        if allow_static {
            if let Some(m) = self.catalog.enclosing_method(self.class_name.as_str(), method.as_str(), arg_types) {
                let receiver = self.catalog.lexical_receiver(self.class_name.as_str(), &m.owner);
                return check(m, &receiver, false);
            }
            match self.catalog.lookup_unqualified_method(&owner_ty, method.as_str(), arg_types) {
                Ok(Some(m)) => return check(m, &owner_ty, true),
                Err(()) => return Err(missing()),
                Ok(None) => {}
            }
        } else if !scope.is_static && !scope.before_super_ctor
            && let Some(m) = self.catalog.resolve_instance_method(&owner_ty, method.as_str(), arg_types) {
            return check(m, &owner_ty, true);
        }
        if allow_static && !self.catalog.has_method_named(self.class_name.as_str(), method.as_str()) {
            if let Some(owner) = self.enclosing_static_owner {
                let receiver = self.catalog.symbolic_type(owner.as_str());
                match self.catalog.lookup_unqualified_method(&receiver, method.as_str(), arg_types) {
                    Ok(Some(m)) => return check(m, &receiver, false),
                    Err(()) => return Err(missing()),
                    Ok(None) => {}
                }
            }
            if let Some(receiver) = &self.outer_this_ty {
                match self.catalog.lookup_unqualified_method(receiver, method.as_str(), arg_types) {
                    Ok(Some(m)) => return check(m, receiver, false),
                    Err(()) => return Err(missing()),
                    Ok(None) => {}
                }
            }
        }
        Err(missing())
    }

    fn check_method_throws(
        &self,
        scope: &MethodScope,
        method: &crate::call_resolver::MethodRef,
        receiver: Option<&Ty>,
        args: &[Ty],
    ) -> ValidateResult<()> {
        if scope.defer_method_throws {
            return Ok(());
        }
        let mut throws = self
            .catalog
            .instantiated_method_throws(method, receiver, args);
        if throws.is_empty()
            && method.owner == self.class_name.as_str()
            && let Some(local) = self
                .method_throws
                .get(&(Ustr::from(method.name.as_str()), method.descriptor.clone()))
            && self
                .catalog
                .method_throws(&method.owner, &method.name, &method.descriptor)
                .is_empty()
        {
            throws = local.clone();
        }
        for thrown in self.intersect_method_throws(method, receiver, args, throws) {
            self.check_thrown(scope, &thrown)?;
        }
        Ok(())
    }

    fn effective_method_throws(
        &self,
        method: &crate::call_resolver::MethodRef,
        receiver: Option<&Ty>,
        args: &[Ty],
    ) -> Vec<Ty> {
        let throws = self
            .catalog
            .instantiated_method_throws(method, receiver, args);
        self.intersect_method_throws(method, receiver, args, throws)
    }

    fn intersect_method_throws(
        &self,
        method: &crate::call_resolver::MethodRef,
        receiver: Option<&Ty>,
        args: &[Ty],
        mut throws: Vec<Ty>,
    ) -> Vec<Ty> {
        // An empty throws clause already bounds the intersection to empty.
        // There is no need to enumerate all inherited abstract declarations.
        if throws.is_empty() {
            return throws;
        }
        if method.access_flags & crate::classfile::ACC_ABSTRACT != 0
            && let Some(receiver) = receiver
        {
            let target_params = hierarchy::erased_params_desc(&method.params);
            let mut candidates: Vec<(Ustr, Vec<Ty>)> = Vec::new();
            let bounds = match receiver {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds.as_slice(),
                other => std::slice::from_ref(other),
            };
            for bound in bounds {
                for anc in self.catalog.lookup_order(&bound.internal_name()) {
                    if let Some(anc_methods) =
                        self.catalog.methods_on_owner(anc.as_str(), &method.name)
                    {
                        for cand in anc_methods {
                            if cand.access_flags & crate::classfile::ACC_STATIC == 0
                                && cand.access_flags & crate::classfile::ACC_ABSTRACT != 0
                                && hierarchy::erased_params_desc(
                                    &self
                                        .catalog
                                        .instantiate(cand.clone(), Some(receiver), args)
                                        .params,
                                ) == target_params
                            {
                                let t = self.catalog.instantiated_method_throws(
                                    &cand,
                                    Some(receiver),
                                    args,
                                );
                                candidates.push((anc, t));
                            }
                        }
                    }
                }
            }
            let max_specific: Vec<Vec<Ty>> = candidates
                .iter()
                .enumerate()
                .filter(|(i, (anc, _))| {
                    !candidates.iter().enumerate().any(|(j, (other, _))| {
                        *i != j
                            && anc != other
                            && self.catalog.is_subtype(other.as_str(), anc.as_str())
                    })
                })
                .map(|(_, (_, t))| t.clone())
                .collect();
            if max_specific.len() > 1 {
                let mut intersected = Vec::new();
                for list in &max_specific {
                    for t in list {
                        if max_specific
                            .iter()
                            .all(|other| other.iter().any(|u| self.exception_assignable(t, u)))
                            && !intersected.contains(t)
                        {
                            intersected.push(t.clone());
                        }
                    }
                }
                throws = intersected;
            }
        }
        throws
    }

    fn exception_assignable(&self, actual: &Ty, expected: &Ty) -> bool {
        // A throws variable is an unknown subtype, so its upper bound cannot
        // stand in for the variable when checking what a body may throw.
        if let Ty::TypeVar(expected_name, _) = expected {
            if matches!(actual, Ty::TypeVar(name, _) if name == expected_name) {
                return true;
            }
            return match actual {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds
                    .iter()
                    .any(|bound| self.exception_assignable(bound, expected)),
                _ => false,
            };
        }
        self.catalog.is_reference_assignable(actual, expected)
    }

    fn check_thrown(&self, scope: &MethodScope, thrown: &Ty) -> ValidateResult<()> {
        if hierarchy::is_unchecked_exception(&self.catalog, thrown) {
            return Ok(());
        }
        for (caught, recorded, abrupt_finally) in scope.try_frames.iter().rev() {
            recorded.borrow_mut().push(thrown.clone());
            if caught
                .iter()
                .any(|c| self.catalog.is_reference_assignable(thrown, c))
            {
                return Ok(());
            }
            if *abrupt_finally {
                return Ok(());
            }
        }
        if scope.allowed_throws.iter().any(|allowed| self.exception_assignable(thrown, allowed)) {
            return Ok(());
        }
        for allowed in &scope.allowed_throws {
            if let Ty::TypeVar(name, _) = allowed
                && !scope.declared_type_variables.contains(name) && !allowed.is_capture()
                && self.catalog.is_reference_assignable(thrown, allowed)
            {
                let mut inferred = scope.inferred_throws.borrow_mut();
                let ty = inferred.get(name).map(|previous| self.catalog.least_upper_bound(previous, thrown))
                    .unwrap_or_else(|| thrown.clone());
                inferred.insert(*name, ty);
                return Ok(());
            }
        }
        Err(BytecodeError::at_line(
            format!("unreported exception {thrown}; must be caught or declared to be thrown"),
            scope.line,
        )
        .with_code("B0106"))
    }

    fn has_static_field(&self, owner: &str, field: Ustr) -> bool {
        self.catalog
            .resolve_static_field_from(owner, field.as_str(), self.class_name.as_str())
            .is_some()
            || (owner == self.class_name.as_str()
                && self
                    .fields
                    .get(&field)
                    .is_some_and(|info| info.access_flags & crate::classfile::ACC_STATIC != 0))
    }

    fn current_static_field_ty(&self, owner: &str, field: &str) -> Option<Ty> {
        if owner != self.class_name.as_str() {
            return None;
        }
        self.fields
            .get(&Ustr::from(field))
            .filter(|info| info.access_flags & crate::classfile::ACC_STATIC != 0)
            .map(|info| info.ty.clone())
    }

    fn is_current_class_ty(&self, ty: &Ty) -> bool {
        matches!(ty.erasure(), Ty::Class(name) if name == self.class_name)
    }

    fn variable_ty(&self, body: &Body, scope: &MethodScope, expr_id: ExprId) -> Ty {
        infer::variable_ty(&ValidationTypeEnv { validator: self, scope }, body, expr_id)
    }

    fn expr_ty(&self, body: &Body, scope: &MethodScope, expr_id: ExprId) -> Ty {
        infer::expr_ty(
            &ValidationTypeEnv {
                validator: self,
                scope,
            },
            body,
            expr_id,
        )
    }
}

struct ValidationTypeEnv<'a> {
    validator: &'a Validator,
    scope: &'a MethodScope,
}

impl TypeEnvironment for ValidationTypeEnv<'_> {
    fn class_catalog(&self) -> Option<&crate::call_resolver::ClassCatalog> { Some(&self.validator.catalog) }
    fn refine_call(&self, receiver: Option<&Ty>, static_call: bool, name: &str, arguments: &[Ty], originals: &[Ty], result: Ty) -> Ty {
        self.validator.catalog.refine_call_return(self.validator.class_name.as_str(), receiver, static_call, name, arguments, originals, result)
    }
    fn capture_type(&self, ty: Ty, scope: usize, expression: ExprId) -> Ty {
        self.validator.catalog.capture_type(ty, scope, expression)
    }
    fn least_upper_bound(&self, left: &Ty, right: &Ty) -> Ty {
        self.validator.catalog.least_upper_bound(left, right)
    }

    fn cached_expr_ty(&self, expr: ExprId) -> Option<Ty> {
        self.scope.expr_types.borrow().get(&expr).cloned()
    }

    fn cache_expr_ty(&self, expr: ExprId, ty: &Ty) {
        self.scope.expr_types.borrow_mut().insert(expr, ty.clone());
    }
    fn local_ty(&self, name: Ustr) -> Option<Ty> {
        self.scope.locals.get(&name).cloned()
    }

    fn field_ty(&self, name: Ustr) -> Option<Ty> {
        let this_ty = self.this_ty();
        if let Some(field) = self
            .validator
            .catalog
            .resolve_field(&this_ty, name.as_str())
        {
            return Some(field.ty);
        }
        self.validator
            .fields
            .get(&name)
            .map(|field| field.ty.clone())
            .or_else(|| self.validator.captured_fields.get(&name).cloned())
            .or_else(|| {
                self.validator
                    .catalog
                    .enclosing_field(self.validator.class_name.as_str(), name.as_str())
                    .map(|field| field.ty)
            })
            .or_else(|| {
                self.validator
                    .outer_fields
                    .get(&name)
                    .map(|field| field.ty.clone())
            })
            .or_else(|| {
                self.validator.enclosing_static_owner.and_then(|owner| {
                    self.validator
                        .catalog
                        .resolve_lexical_static_field(owner.as_str(), name.as_str())
                        .map(|field| field.ty)
                })
            })
    }

    fn resolve_static_field(&self, owner: &str, name: &str) -> Option<Ty> {
        self.validator
            .catalog
            .resolve_static_field_from(owner, name, self.validator.class_name.as_str())
            .map(|field| field.ty)
            .or_else(|| self.validator.current_static_field_ty(owner, name))
    }

    fn resolve_instance_method(&self, receiver: &Ty, name: &str, args: &[Ty]) -> Option<Ty> {
        if let Some(method) = self
            .validator
            .catalog
            .resolve_instance_method(receiver, name, args)
        {
            return Some(method.return_ty);
        }
        if self.validator.is_current_class_ty(receiver) {
            if let Some(sig) = self.validator.methods.get(&Ustr::from(name))
                && sig.access_flags & crate::classfile::ACC_STATIC == 0
            {
                return Some(sig.return_type.clone());
            }
            let super_ty = self.super_ty();
            return self
                .validator
                .catalog
                .resolve_instance_method(&super_ty, name, args)
                .map(|method| method.return_ty);
        }
        self.validator
            .catalog
            .resolve_instance_method(receiver, name, args)
            .or_else(|| {
                (!self
                    .validator
                    .catalog
                    .is_interface(&receiver.internal_name()))
                .then(|| {
                    self.validator.catalog.resolve_static_method(
                        &receiver.internal_name(),
                        name,
                        args,
                    )
                })
                .flatten()
                .filter(|m| !m.is_interface)
            })
            .map(|method| method.return_ty)
    }

    fn resolve_instance_field(&self, receiver: &Ty, name: &str) -> Option<Ty> {
        self.validator
            .catalog
            .resolve_field_from(receiver, name, self.validator.class_name.as_str())
            .map(|field| field.ty)
    }

    fn resolve_static_method(&self, owner: &str, name: &str, args: &[Ty]) -> Option<Ty> {
        self.validator
            .catalog
            .resolve_static_method(owner, name, args)
            .map(|method| method.return_ty)
            .or_else(|| {
                if owner != self.validator.class_name.as_str() {
                    return None;
                }
                self.validator
                    .methods
                    .get(&Ustr::from(name))
                    .filter(|sig| sig.access_flags & crate::classfile::ACC_STATIC != 0)
                    .map(|sig| sig.return_type.clone())
            })
    }

    fn resolve_current_method(&self, name: Ustr, _args: &[Ty]) -> Option<Ty> {
        match self.validator.catalog.lookup_unqualified_method(&self.this_ty(), name.as_str(), _args) {
            Ok(Some(method)) => return Some(method.return_ty),
            Err(()) => return None,
            Ok(None) => {}
        }
        if let Some(method) = self.validator.catalog.enclosing_method(
            self.validator.class_name.as_str(),
            name.as_str(),
            _args,
        ) {
            return Some(method.return_ty);
        }
        self.validator
            .methods
            .get(&name)
            .map(|sig| sig.return_type.clone())
            .or_else(|| {
                self.validator.enclosing_static_owner.and_then(|owner| {
                    self.validator
                        .catalog
                        .resolve_static_method(owner.as_str(), name.as_str(), _args)
                        .map(|method| method.return_ty)
                })
            })
    }

    fn this_ty(&self) -> Ty {
        self.validator.catalog.symbolic_type(self.validator.class_name.as_str())
    }

    fn super_ty(&self) -> Ty {
        self.validator.catalog.symbolic_super_type(self.validator.class_name.as_str(), self.validator.super_name.as_str())
    }
}

fn validate_static_type_variables(ty: &Ty, forbidden: &HashSet<crate::ty::TypeVariableId>) -> ValidateResult<()> {
    let mut work = vec![ty];
    while let Some(ty) = work.pop() {
        match ty {
            Ty::TypeVar(name, _) if forbidden.contains(name) => {
                return Err(BytecodeError::new(format!(
                    "non-static type variable {name} cannot be referenced from a static context"
                ))
                .with_code("B0106"));
            }
            Ty::Enclosed(outer, member) => { work.push(outer);work.push(member); }
            Ty::Applied(_, arguments) | Ty::Intersection(arguments) => work.extend(arguments),
            Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => {
                work.push(element)
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_reifiable_type(ty: &Ty) -> bool { crate::hir::pattern::is_reifiable(ty) }

fn validate_type_arguments(ty: &Ty, catalog: &ClassCatalog) -> ValidateResult<()> {
    if let Some(message) = catalog.type_argument_error(ty) {
        return Err(BytecodeError::new(message).with_code("B0106"));
    }
    Ok(())
}

fn validate_array_dimensions(ty: &Ty, mut dimensions: usize) -> ValidateResult<()> {
    let mut element = ty;
    while let Ty::Array(next) = element {
        dimensions += 1;
        element = next;
    }
    if dimensions > 255 {
        return Err(
            BytecodeError::new("array type cannot have more than 255 dimensions")
                .with_code("B0105"),
        );
    }
    if let Ty::Applied(_, args) = element {
        for arg in args {
            validate_array_dimensions(arg, 0)?;
        }
    }
    Ok(())
}

fn case_stmts(case: &SwitchCase) -> &[StmtId] {
    match case {
        SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. } => body,
    }
}

fn static_class_name(body: &Body, expr_id: ExprId) -> Option<&str> {
    match &body.exprs[expr_id] {
        Expr::ClassName(name) => Some(name.as_str()),
        _ => None,
    }
}

fn is_current_instance(body: &Body, expr_id: ExprId) -> bool {
    matches!(body.exprs[expr_id], Expr::This | Expr::Super)
}

fn introduce_pattern_bindings(body: &Body, expr: ExprId, yes: bool, scope: &mut MethodScope) {
    let (matched, unmatched) = crate::hir::pattern::condition(body, expr);
    let bindings = if yes { matched } else { unmatched };
    let finals = crate::hir::pattern::finals(body, expr);
    for (name, ty) in bindings {
        scope.locals.insert(name, ty);
        if finals.contains(&name) { scope.final_pattern_locals.insert(name); }
    }
}

impl Validator {
    fn validate_record_components(&self, body: &Body, scope: &MethodScope, record: &RecordPattern) -> ValidateResult<()> {
        for component in &record.components {
            let Expr::Instanceof { expr, ty, binding, record, .. } = &body.exprs[component.pattern] else { return Err(BytecodeError::new("invalid record component pattern").with_code("B0106")); };
            validate_type_arguments(ty, &self.catalog)?; validate_array_dimensions(ty, 0)?;
            if component.ty.is_primitive() || ty.is_primitive() {
                if component.ty != *ty { return Err(BytecodeError::at_line("record component primitive pattern must have the exact component type", scope.line).with_code("B0106")); }
            } else {
                self.check_cast(body, scope, *expr, ty)?;
                if !crate::hir::pattern::checked_cast(&self.catalog, &component.ty, ty) { return Err(BytecodeError::at_line("unsafe unchecked record component pattern type", scope.line).with_code("B0106")); }
            }
            if let Some(record) = record { self.validate_record_components(body, scope, record)?; }
            else if binding.is_none() { return Err(BytecodeError::at_line("record component pattern requires a binding", scope.line).with_code("B0106")); }
        }
        Ok(())
    }

    fn validate_switch(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        selector: ExprId,
        cases: &[SwitchCase],
        is_expr: bool,
    ) -> ValidateResult<()> {
        self.validate_expr(body, scope, selector)?;
        let selector_ty = self.expr_ty(body, scope, selector);
        let unboxed_selector = crate::ty::check::unboxing_type(&selector_ty.erasure()).unwrap_or_else(|| selector_ty.erasure());
        let concrete_selector = !matches!(selector_ty, Ty::TypeVar(..) | Ty::Wildcard(_) | Ty::WildcardSuper(_) | Ty::Intersection(_));
        let classic_selector = concrete_selector && (matches!(unboxed_selector, Ty::Byte | Ty::Short | Ty::Char | Ty::Int)
            || selector_ty.is_string() || self.catalog.class_access_flags(&selector_ty.internal_name()) & crate::classfile::ACC_ENUM != 0);
        if selector_ty.is_primitive() && matches!(unboxed_selector, Ty::Boolean | Ty::Long | Ty::Float | Ty::Double | Ty::Void) {
            return Err(BytecodeError::at_line(format!("invalid switch selector type: {selector_ty}"), scope.line).with_code("B0106"));
        }
        let mut seen_strings: HashSet<Vec<u16>> = HashSet::new();
        let mut seen_enums: HashSet<(String, String)> = HashSet::new();
        let mut seen_ints: HashSet<i64> = HashSet::new();
        let mut seen_default = false;
        let mut seen_null = false;
        let has_patterns = cases.iter().any(|case| matches!(case, SwitchCase::Case { is_pattern: true, .. }));
        let mut preceding_patterns: Vec<Ty> = Vec::new();
        let mut preceding_records: Vec<ExprId> = Vec::new();
        let mut unconditional_pattern = false;
        let mut previous_falls_through = false;
        let first_arrow = cases.first().map(|case| matches!(case, SwitchCase::Case { is_arrow: true, .. } | SwitchCase::Default { is_arrow: true, .. }));
        if cases.iter().any(|case| first_arrow != Some(matches!(case, SwitchCase::Case { is_arrow: true, .. } | SwitchCase::Default { is_arrow: true, .. }))) {
            return Err(BytecodeError::at_line("cannot mix switch rules and statement groups", scope.line).with_code("B0106"));
        }

        let entry_initialized = scope.initialized_finals.clone();
        let mut colon_scope = scope.clone();
        colon_scope.switch_depth += 1;
        colon_scope.in_colon_switch = true;
        let mut colon_declared_vars: Vec<Ustr> = Vec::new();
        let mut colon_pattern_vars: Vec<Ustr> = Vec::new();
        let mut prev_colon_seen = false;
        for (case_idx, case) in cases.iter().enumerate() {
            let is_arrow = matches!(
                case,
                SwitchCase::Case { is_arrow: true, .. }
                    | SwitchCase::Default { is_arrow: true, .. }
            );
            if !is_arrow {
                if prev_colon_seen {
                    for name in colon_pattern_vars.drain(..) {
                        colon_scope.locals.remove(&name);
                        colon_scope.final_pattern_locals.remove(&name);
                        colon_scope.final_locals.remove(&name);
                        colon_scope.initialized_finals.remove(&name);
                        colon_scope.uninit_switch_vars.remove(&name);
                        colon_scope.uninitialized_locals.remove(&name);
                    }
                    colon_scope.initialized_finals = entry_initialized.clone();
                    for name in &colon_declared_vars {
                        colon_scope.uninit_switch_vars.insert(*name);
                    }
                }
            }
            let mut label_scope = if is_arrow { scope.clone() } else { colon_scope.clone() };
            match case {
                SwitchCase::Default { .. } => {
                    if unconditional_pattern { return Err(BytecodeError::at_line("unconditional pattern and default label are both present", scope.line).with_code("B0106")); }
                    if !seen_default {
                        seen_default = true;
                    } else {
                        return Err(
                            BytecodeError::at_line("duplicate default label", scope.line)
                                .with_code("B0106"),
                        );
                    }
                }
                SwitchCase::Case { pattern, .. } => {
                    self.validate_expr(body, &mut label_scope, *pattern)?;
                    if matches!(body.exprs[*pattern], Expr::NullLiteral) {
                        if selector_ty.is_primitive() {
                            return Err(BytecodeError::at_line("null case requires a reference selector", scope.line).with_code("B0106"));
                        }
                        if seen_null {
                            return Err(BytecodeError::at_line("duplicate null case label", scope.line).with_code("B0106"));
                        }
                        seen_null = true;
                    }
                    if let Some((test, ty, binding, guard)) = crate::hir::pattern::switch_pattern(body, case) {
                        if selector_ty.is_primitive() || ty.is_primitive() { return Err(BytecodeError::at_line("switch patterns require reference types", scope.line).with_code("B0106")); }
                        self.check_cast(body, &label_scope, selector, ty)?;
                        if !crate::hir::pattern::checked_cast(&self.catalog, &selector_ty, ty) {
                            return Err(BytecodeError::at_line("unsafe unchecked pattern type", scope.line).with_code("B0106"));
                        }
                        let has_bindings = !crate::hir::pattern::condition(body, *pattern).0.is_empty();
                        if !is_arrow && has_bindings {
                            if previous_falls_through && !case_stmts(case).is_empty() {
                                return Err(BytecodeError::at_line("illegal fall-through to a pattern", scope.line).with_code("B0106"));
                            }
                            if case_stmts(case).is_empty() && cases[case_idx + 1..].iter().any(|case| !case_stmts(case).is_empty()) {
                                return Err(BytecodeError::at_line("illegal fall-through from a pattern", scope.line).with_code("B0106"));
                            }
                        }
                        if seen_default || preceding_patterns.iter().any(|earlier| self.catalog.is_reference_assignable(&ty.erasure(), &earlier.erasure()))
                            || (binding.is_none() && preceding_records.iter().any(|earlier| crate::hir::pattern::record_dominates(body, *earlier, test, &self.catalog))) {
                            return Err(BytecodeError::at_line("case label is dominated by a preceding case label", scope.line).with_code("B0106"));
                        }
                        let unguarded = guard.is_none_or(|guard| matches!(self.constant(body, &label_scope, guard), Some(ConstantValue::Boolean(true))));
                        if guard.is_some_and(|guard| matches!(self.constant(body, &label_scope, guard), Some(ConstantValue::Boolean(false)))) {
                            return Err(BytecodeError::at_line("guard has constant expression false", scope.line).with_code("B0106"));
                        }
                        if unguarded {
                            if binding.is_some() { preceding_patterns.push(ty.clone()); }
                            else { preceding_records.push(test); }
                            if binding.is_some() && self.catalog.is_reference_assignable(&selector_ty.erasure(), &ty.erasure()) {
                                if unconditional_pattern || seen_default { return Err(BytecodeError::at_line("unconditional pattern and default label are both present", scope.line).with_code("B0106")); }
                                unconditional_pattern = true;
                            }
                        }
                        introduce_pattern_bindings(body, *pattern, true, &mut label_scope);
                    } else if !matches!(body.exprs[*pattern], Expr::NullLiteral) {
                        let case_ty = self.expr_ty(body, &label_scope, *pattern);
                        if preceding_patterns.iter().any(|earlier| self.catalog.is_reference_assignable(&case_ty.erasure(), &earlier.erasure())) {
                            return Err(BytecodeError::at_line("case label is dominated by a preceding case label", scope.line).with_code("B0106"));
                        }
                        if !concrete_selector {
                            return Err(BytecodeError::at_line(format!("case constant is not compatible with switch selector {selector_ty}"), scope.line).with_code("B0106"));
                        }
                        if selector_ty.is_string() {
                            let pat_ty = self.expr_ty(body, &label_scope, *pattern);
                            if !pat_ty.is_string() {
                                return Err(BytecodeError::at_line(
                                    format!(
                                        "incompatible types: {pat_ty} cannot be converted to java.lang.String"
                                    ),
                                    scope.line,
                                )
                                .with_code("B0106"));
                            }
                            let key = match self.constant(body, &label_scope, *pattern) {
                                Some(ConstantValue::String(text)) => Some(text.encode_utf16().collect()),
                                Some(ConstantValue::StringUnits(units)) => Some(units),
                                _ => None,
                            };
                            match key {
                                Some(text) => {
                                    if !seen_strings.insert(text) {
                                        return Err(BytecodeError::at_line(
                                            "duplicate case label",
                                            scope.line,
                                        )
                                        .with_code("B0106"));
                                    }
                                }
                                None => {
                                    return Err(BytecodeError::at_line(
                                        "constant string expression required",
                                        scope.line,
                                    )
                                    .with_code("B0106"));
                                }
                            }
                        } else if matches!(unboxed_selector, Ty::Byte | Ty::Short | Ty::Char | Ty::Int) {
                            self.check_assignment(body, &label_scope, *pattern, &unboxed_selector)?;
                            if let Some(val) = self.constant(body, &label_scope, *pattern) {
                                let key = match val {
                                    ConstantValue::Int(v) => Some(v as i64),
                                    ConstantValue::Char(v) => Some(v as i64),
                                    _ => None,
                                };
                                if let Some(k) = key
                                    && !seen_ints.insert(k)
                                {
                                    return Err(BytecodeError::at_line(
                                        "duplicate case label",
                                        scope.line,
                                    )
                                    .with_code("B0106"));
                                }
                            } else {
                                return Err(BytecodeError::at_line("constant case expression required", scope.line).with_code("B0106"));
                            }
                        } else {
                            self.check_assignment(body, &label_scope, *pattern, &selector_ty)?;
                            let constant = match &body.exprs[*pattern] {
                                Expr::FieldAccess { target, field } => static_class_name(body, *target)
                                    .and_then(|owner| self.catalog.resolve_static_field(owner, field.as_str())),
                                Expr::Ident(name) => self.catalog.resolve_static_field(&selector_ty.internal_name(), name.as_str()),
                                _ => None,
                            };
                            let Some(constant) = constant.filter(|field| field.access_flags & crate::classfile::ACC_ENUM != 0) else {
                                return Err(BytecodeError::at_line(format!("enum constant case required; case constant is not compatible with switch selector {selector_ty}"), scope.line).with_code("B0106"));
                            };
                            if !seen_enums.insert((constant.owner, constant.name)) {
                                return Err(BytecodeError::at_line("duplicate enum case label", scope.line).with_code("B0106"));
                            }
                        }
                    }
                }
            }
            if is_arrow {
                let mut case_scope = label_scope.clone();
                case_scope.switch_depth += 1;
                let stmts = case_stmts(case);
                self.validate_block(
                    body,
                    &mut case_scope,
                    &Block {
                        stmts: stmts.to_vec(),
                    },
                )?;
                if is_expr
                    && !stmts
                        .iter()
                        .any(|s| stmt_definitely_yields_or_exits(body, *s))
                {
                    return Err(BytecodeError::at_line(
                        "switch expression rule completes without providing a value",
                        scope.line,
                    )
                    .with_code("B0106"));
                }
            } else {
                prev_colon_seen = true;
                let before_vars: HashSet<Ustr> = colon_scope.locals.keys().copied().collect();
                colon_scope = label_scope;
                let stmts = case_stmts(case);
                self.validate_block(
                    body,
                    &mut colon_scope,
                    &Block {
                        stmts: stmts.to_vec(),
                    },
                )?;
                let declarations = stmts.iter().filter_map(|id| match &body.stmts[*id] {
                    Stmt::LocalVar(var) => Some(var.name), _ => None,
                }).collect::<HashSet<_>>();
                for name in colon_scope.locals.keys() {
                    if !before_vars.contains(name) {
                        if declarations.contains(name) {
                            if !colon_declared_vars.contains(name) { colon_declared_vars.push(*name); }
                        } else { colon_pattern_vars.push(*name); }
                    }
                }
                if is_expr
                    && case_idx + 1 == cases.len()
                    && !stmts
                        .iter()
                        .any(|s| stmt_definitely_yields_or_exits(body, *s))
                {
                    return Err(BytecodeError::at_line(
                        "switch expression completes without providing a value",
                        scope.line,
                    )
                    .with_code("B0106"));
                }
            }
            previous_falls_through = !is_arrow && !case_stmts(case).iter().any(|stmt| crate::hir::pattern::statement_abrupt(body, *stmt));
        }
        if (is_expr || has_patterns || seen_null || !classic_selector) && !seen_default
            && !body.exhaustive_switch_selectors.contains(&selector) {
            return Err(BytecodeError::at_line("switch does not cover all possible input values", scope.line).with_code("B0106"));
        }
        Ok(())
    }
}

fn is_statement_expression(body: &Body, expr_id: ExprId) -> bool {
    matches!(
        &body.exprs[expr_id],
        Expr::Assign { .. }
            | Expr::MethodCall { .. }
            | Expr::NewObject { .. }
            | Expr::PostInc(_)
            | Expr::PostDec(_)
            | Expr::Unary {
                op: UnaryOp::PreInc | UnaryOp::PreDec,
                ..
            }
    )
}

fn unwrapped_ident(body: &Body, mut expr: ExprId) -> Option<Ustr> {
    while let Expr::Parens(inner) = &body.exprs[expr] {
        expr = *inner;
    }
    match &body.exprs[expr] {
        Expr::Ident(name) => Some(*name),
        _ => None,
    }
}

fn stmt_definitely_yields_or_exits(body: &Body, stmt_id: StmtId) -> bool {
    if stmt_definitely_returns(body, stmt_id) {
        return true;
    }
    match &body.stmts[stmt_id] {
        Stmt::Yield(_) => true,
        Stmt::Switch { selector, cases } => {
            let exhaustive = body.exhaustive_switch_selectors.contains(selector)
                || cases.iter().any(|case| matches!(case, SwitchCase::Default { .. }));
            exhaustive && cases.iter().enumerate().all(|(index, case)| {
                let arrow = matches!(case, SwitchCase::Case { is_arrow: true, .. } | SwitchCase::Default { is_arrow: true, .. });
                let path = if arrow { &cases[index..index + 1] } else { &cases[index..] };
                for stmt in path.iter().flat_map(case_stmts) {
                    if crate::hir::flow::breaks_target(body, *stmt) { return false; }
                    if stmt_definitely_yields_or_exits(body, *stmt) { return true; }
                }
                false
            })
        }
        Stmt::Block(block) | Stmt::Synchronized(_, block) => block
            .stmts
            .iter()
            .any(|s| stmt_definitely_yields_or_exits(body, *s)),
        Stmt::Labeled { label, body: inner } => {
            !crate::hir::flow::label_can_break(body, *inner, *label)
                && stmt_definitely_yields_or_exits(body, *inner)
        }
        Stmt::If {
            then_branch,
            else_branch: Some(else_branch),
            ..
        } => {
            stmt_definitely_yields_or_exits(body, *then_branch)
                && stmt_definitely_yields_or_exits(body, *else_branch)
        }
        Stmt::Try(try_stmt) => {
            try_stmt
                .finally
                .as_ref()
                .is_some_and(|fin| block_definitely_returns(body, fin))
                || (try_stmt
                    .body
                    .stmts
                    .iter()
                    .any(|s| stmt_definitely_yields_or_exits(body, *s))
                    && try_stmt.catches.iter().all(|c| {
                        c.body
                            .stmts
                            .iter()
                            .any(|s| stmt_definitely_yields_or_exits(body, *s))
                    }))
        }
        _ => false,
    }
}

fn block_definitely_returns(body: &Body, block: &Block) -> bool {
    block
        .stmts
        .iter()
        .any(|stmt_id| stmt_definitely_returns(body, *stmt_id))
}

fn stmt_definitely_returns(body: &Body, stmt_id: StmtId) -> bool {
    stmt_definitely_returns_labeled(body, stmt_id, None)
}

fn stmt_definitely_returns_labeled(
    body: &Body,
    stmt_id: StmtId,
    enclosing_label: Option<Ustr>,
) -> bool {
    if crate::hir::flow::is_endless_loop_for_reachability(body, stmt_id) {
        return true;
    }
    match &body.stmts[stmt_id] {
        Stmt::Return(_) | Stmt::Throw(_) => true,
        Stmt::Block(block) | Stmt::Synchronized(_, block) => block_definitely_returns(body, block),
        Stmt::Do { body: inner, .. } => {
            stmt_definitely_returns(body, *inner)
                && !crate::hir::flow::breaks_target(body, *inner)
                && !crate::hir::flow::continues_loop(body, *inner, enclosing_label)
        }
        Stmt::Labeled { label, body: inner } => {
            !crate::hir::flow::label_can_break(body, *inner, *label)
                && stmt_definitely_returns_labeled(body, *inner, Some(*label))
        }
        Stmt::If {
            then_branch,
            else_branch: Some(else_branch),
            ..
        } => {
            stmt_definitely_returns(body, *then_branch)
                && stmt_definitely_returns(body, *else_branch)
        }
        Stmt::Try(try_stmt) => {
            try_stmt
                .finally
                .as_ref()
                .is_some_and(|fin| block_definitely_returns(body, fin))
                || (block_definitely_returns(body, &try_stmt.body)
                    && try_stmt
                        .catches
                        .iter()
                        .all(|catch| block_definitely_returns(body, &catch.body)))
        }
        Stmt::Switch { selector, cases } => {
            let has_default = body.exhaustive_switch_selectors.contains(selector) || cases
                .iter()
                .any(|case| matches!(case, SwitchCase::Default { .. }));
            has_default
                && cases.iter().enumerate().all(|(index, case)| {
                    let arrow = matches!(
                        case,
                        SwitchCase::Case { is_arrow: true, .. }
                            | SwitchCase::Default { is_arrow: true, .. }
                    );
                    let path = if arrow {
                        &cases[index..index + 1]
                    } else {
                        &cases[index..]
                    };
                    let mut exits = false;
                    for stmt in path.iter().flat_map(case_stmts) {
                        if crate::hir::flow::breaks_target(body, *stmt) {
                            return false;
                        }
                        if stmt_definitely_returns(body, *stmt) {
                            exits = true;
                            break;
                        }
                    }
                    exits
                })
        }
        _ => false,
    }
}

fn common_constructor_throws(type_decl: &TypeDecl, catalog: &ClassCatalog) -> Vec<Ty> {
    let ctors: Vec<&MethodDecl> = type_decl
        .methods
        .iter()
        .filter(|m| m.name == "<init>")
        .collect();
    if ctors.is_empty() {
        return Vec::new();
    }
    let mut candidates = ctors.iter().flat_map(|ctor| ctor.throws.iter()).cloned().collect::<Vec<_>>();
    let mut seen = HashSet::new();
    candidates.retain(|ty| seen.insert(ty.clone()));
    candidates
        .into_iter()
        .filter(|t| {
            ctors.iter().all(|c| {
                c.throws
                    .iter()
                    .any(|other| catalog.is_reference_assignable(t, other))
            })
        })
        .collect()
}

fn collect_non_effectively_final(
    body: &Body,
    params: &[ParamDecl],
    block: &Block,
) -> std::rc::Rc<LocalFinality> {
    #[derive(Clone, Copy)]
    enum Site { Expression(ExprId), Statement(StmtId) }
    #[derive(Default)]
    struct Tracker {
        next: usize,
        guard_floor: Option<usize>,
        guard_reads: HashSet<ExprId>,
        guard_writes: HashSet<ExprId>,
        invalid: HashSet<usize>,
        names: HashSet<Ustr>,
        captures: Vec<(Site, Ustr, usize)>,
    }
    impl Tracker {
        fn declare(&mut self, scopes: &mut Vec<HashMap<Ustr, (bool, usize)>>, name: Ustr, initialized: bool) {
            let declaration = self.next; self.next += 1;
            scopes.last_mut().unwrap().insert(name, (initialized, declaration));
        }
        fn capture(&mut self, scopes: &[HashMap<Ustr, (bool, usize)>], site: Site, name: Ustr) {
            if let Some((_, declaration)) = scopes.iter().rev().find_map(|scope| scope.get(&name)) {
                self.captures.push((site, name, *declaration));
            }
        }
    }

    fn visit_block(
        body: &Body,
        block: &Block,
        scopes: &mut Vec<HashMap<Ustr, (bool, usize)>>,
        tracker: &mut Tracker,
        in_closure: bool,
    ) {
        scopes.push(HashMap::new());
        for stmt in &block.stmts {
            visit_stmt(body, *stmt, scopes, tracker, in_closure);
        }
        scopes.pop();
    }

    fn record_write(
        name: Ustr,
        plain: bool,
        expression: ExprId,
        scopes: &mut [HashMap<Ustr, (bool, usize)>],
        tracker: &mut Tracker,
        in_closure: bool,
    ) {
        for scope in scopes.iter_mut().rev() {
            if let Some((initialized, declaration)) = scope.get_mut(&name) {
                if tracker.guard_floor.is_some_and(|floor| *declaration < floor) { tracker.guard_writes.insert(expression); }
                if in_closure || *initialized || !plain {
                    tracker.invalid.insert(*declaration); tracker.names.insert(name);
                } else {
                    *initialized = true;
                }
                return;
            }
        }
        if tracker.guard_floor.is_some() { tracker.guard_writes.insert(expression); }
    }

    fn visit_stmt(
        body: &Body,
        stmt_id: StmtId,
        scopes: &mut Vec<HashMap<Ustr, (bool, usize)>>,
        tracker: &mut Tracker,
        in_closure: bool,
    ) {
        match &body.stmts[stmt_id] {
            Stmt::Block(block) => visit_block(body, block, scopes, tracker, in_closure),
            Stmt::Synchronized(expr, block) => {
                visit_expr(body, *expr, scopes, tracker, in_closure);
                visit_block(body, block, scopes, tracker, in_closure);
            }
            Stmt::LocalVar(var) => {
                if let Some(init) = var.initializer {
                    visit_expr(body, init, scopes, tracker, in_closure);
                }
                tracker.declare(scopes, var.name, var.initializer.is_some());
            }
            Stmt::Expr(expr) | Stmt::Return(Some(expr)) | Stmt::Throw(expr) | Stmt::Yield(expr) => {
                visit_expr(body, *expr, scopes, tracker, in_closure);
            }
            Stmt::Assert { condition, message } => {
                visit_expr(body, *condition, scopes, tracker, in_closure);
                if let Some(msg) = message {
                    visit_expr(body, *msg, scopes, tracker, in_closure);
                }
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
            } => {
                visit_expr(body, *condition, scopes, tracker, in_closure);
                let before = scopes.clone();
                visit_stmt(body, *then_branch, scopes, tracker, in_closure);
                let after_then = scopes.clone();
                *scopes = before;
                if let Some(else_stmt) = else_branch {
                    visit_stmt(body, *else_stmt, scopes, tracker, in_closure);
                }
                for (cur, then_map) in scopes.iter_mut().zip(after_then.iter()) {
                    for (name, (then_init, _)) in then_map {
                        if let Some((cur_init, _)) = cur.get_mut(name) {
                            *cur_init = *cur_init || *then_init;
                        }
                    }
                }
            }
            Stmt::While { condition, body: b } | Stmt::Do { body: b, condition } => {
                visit_expr(body, *condition, scopes, tracker, in_closure);
                visit_stmt(body, *b, scopes, tracker, in_closure);
            }
            Stmt::For {
                init,
                condition,
                update,
                body: b,
            } => {
                scopes.push(HashMap::new());
                if let Some(s) = init {
                    visit_stmt(body, *s, scopes, tracker, in_closure);
                }
                if let Some(cond) = condition {
                    visit_expr(body, *cond, scopes, tracker, in_closure);
                }
                for u in update {
                    visit_expr(body, *u, scopes, tracker, in_closure);
                }
                visit_stmt(body, *b, scopes, tracker, in_closure);
                scopes.pop();
            }
            Stmt::ForEach {
                var_name,
                iterable,
                body: b,
                ..
            } => {
                visit_expr(body, *iterable, scopes, tracker, in_closure);
                scopes.push(HashMap::new()); tracker.declare(scopes, *var_name, true);
                visit_stmt(body, *b, scopes, tracker, in_closure);
                scopes.pop();
            }
            Stmt::Labeled { body: b, .. } => {
                visit_stmt(body, *b, scopes, tracker, in_closure);
            }
            Stmt::Switch { selector, cases } => {
                visit_expr(body, *selector, scopes, tracker, in_closure);
                for case in cases {
                    if let Some((test, _, _, guard)) = crate::hir::pattern::switch_pattern(body, case) {
                        visit_expr(body, test, scopes, tracker, in_closure);
                        if let Some(guard) = guard {
                            let previous = tracker.guard_floor.replace(tracker.next);
                            visit_expr(body, guard, scopes, tracker, in_closure);
                            tracker.guard_floor = previous;
                        }
                    } else if let SwitchCase::Case { pattern, .. } = case {
                        visit_expr(body, *pattern, scopes, tracker, in_closure);
                    }
                    for s in case_stmts(case) {
                        visit_stmt(body, *s, scopes, tracker, in_closure);
                    }
                }
            }
            Stmt::Try(try_stmt) => {
                scopes.push(HashMap::new());
                for r in &try_stmt.resources {
                    if let Some(init) = r.initializer {
                        if r.name.as_str().starts_with("$resource_") {
                            let mut expr = init;
                            while let Expr::Parens(inner) = body.exprs[expr] {
                                expr = inner;
                            }
                            if let Expr::Ident(name) = body.exprs[expr] {
                                tracker.capture(scopes, Site::Expression(init), name);
                            }
                        }
                        visit_expr(
                            body,
                            init,
                            scopes,
                            tracker,
                            in_closure || r.name.as_str().starts_with("$resource_"),
                        );
                    }
                    tracker.declare(scopes, r.name, true);
                }
                visit_block(body, &try_stmt.body, scopes, tracker, in_closure);
                for catch in &try_stmt.catches {
                    scopes.push(HashMap::new()); tracker.declare(scopes, catch.var_name, true);
                    visit_block(body, &catch.body, scopes, tracker, in_closure);
                    scopes.pop();
                }
                if let Some(fin) = &try_stmt.finally {
                    visit_block(body, fin, scopes, tracker, in_closure);
                }
                scopes.pop();
            }
            Stmt::Return(None)
            | Stmt::Empty
            | Stmt::Break(_)
            | Stmt::Continue(_) => {}
            Stmt::LocalClass { captures, .. } => {
                for cap in captures { tracker.capture(scopes, Site::Statement(stmt_id), cap.source_name.unwrap_or(cap.name)); }
            }
        }
    }

    fn visit_expr(
        body: &Body,
        expr_id: ExprId,
        scopes: &mut Vec<HashMap<Ustr, (bool, usize)>>,
        tracker: &mut Tracker,
        in_closure: bool,
    ) {
        match &body.exprs[expr_id] {
            Expr::Ident(name) => {
                if tracker.guard_floor.is_some_and(|floor| scopes.iter().rev().find_map(|scope| scope.get(name)).is_some_and(|(_, declaration)| *declaration < floor)) {
                    tracker.capture(scopes, Site::Expression(expr_id), *name);
                    tracker.guard_reads.insert(expr_id);
                }
            }
            Expr::Assign { target, op, value } => {
                visit_expr(body, *value, scopes, tracker, in_closure);
                let mut t = *target;
                while let Expr::Parens(inner) = &body.exprs[t] {
                    t = *inner;
                }
                if let Expr::Ident(name) = &body.exprs[t] {
                    record_write(*name, *op == AssignOp::Plain, expr_id, scopes, tracker, in_closure);
                } else {
                    if tracker.guard_floor.is_some() && matches!(body.exprs[t], Expr::FieldAccess { .. }) { tracker.guard_writes.insert(expr_id); }
                    visit_expr(body, *target, scopes, tracker, in_closure);
                }
            }
            Expr::PostInc(inner)
            | Expr::PostDec(inner)
            | Expr::Unary {
                op: UnaryOp::PreInc | UnaryOp::PreDec,
                operand: inner,
            } => {
                let mut t = *inner;
                while let Expr::Parens(p) = &body.exprs[t] {
                    t = *p;
                }
                if let Expr::Ident(name) = &body.exprs[t] {
                    record_write(*name, false, expr_id, scopes, tracker, in_closure);
                } else {
                    if tracker.guard_floor.is_some() && matches!(body.exprs[t], Expr::FieldAccess { .. }) { tracker.guard_writes.insert(expr_id); }
                    visit_expr(body, *inner, scopes, tracker, in_closure);
                }
            }
            Expr::Unary { operand, .. }
            | Expr::Parens(operand)
            | Expr::Cast { expr: operand, .. } => {
                visit_expr(body, *operand, scopes, tracker, in_closure);
            }
            Expr::Instanceof { expr, binding, record, .. } => {
                visit_expr(body, *expr, scopes, tracker, in_closure);
                if let Some(name) = binding { tracker.declare(scopes, *name, true); }
                if let Some(record) = record {
                    for component in &record.components { visit_expr(body, component.pattern, scopes, tracker, in_closure); }
                }
            }
            Expr::Binary { left, right, .. }
            | Expr::ArrayAccess {
                array: left,
                index: right,
            } => {
                visit_expr(body, *left, scopes, tracker, in_closure);
                visit_expr(body, *right, scopes, tracker, in_closure);
            }
            Expr::Ternary {
                condition,
                then_expr,
                else_expr,
            } => {
                visit_expr(body, *condition, scopes, tracker, in_closure);
                visit_expr(body, *then_expr, scopes, tracker, in_closure);
                visit_expr(body, *else_expr, scopes, tracker, in_closure);
            }
            Expr::FieldAccess { target, .. } | Expr::MethodRef { target, .. } => {
                visit_expr(body, *target, scopes, tracker, in_closure);
            }
            Expr::MethodCall { target, args, .. } => {
                if let Some(t) = target {
                    visit_expr(body, *t, scopes, tracker, in_closure);
                }
                for a in args {
                    visit_expr(body, *a, scopes, tracker, in_closure);
                }
            }
            Expr::ConstructorCall { args, enclosing_instance, .. } => {
                if let Some(expr) = enclosing_instance { visit_expr(body, *expr, scopes, tracker, in_closure); }
                for a in args {
                    visit_expr(body, *a, scopes, tracker, in_closure);
                }
            }
            Expr::NewObject { args, anonymous, .. } => {
                if let Some(anonymous) = anonymous {
                    for expr in anonymous.enclosing_instance.iter().chain(anonymous.super_enclosing_instance.iter()) {
                        visit_expr(body, *expr, scopes, tracker, in_closure);
                    }
                    for cap in &anonymous.captured_locals {
                        tracker.capture(scopes, Site::Expression(expr_id), cap.source_name.unwrap_or(cap.name));
                    }
                }
                for arg in args { visit_expr(body, *arg, scopes, tracker, in_closure); }
            }
            Expr::NewArray {
                dimensions,
                initializer,
                ..
            } => {
                for d in dimensions.iter().flatten() {
                    visit_expr(body, *d, scopes, tracker, in_closure);
                }
                if let Some(init) = initializer {
                    for e in &init.elements {
                        visit_expr(body, *e, scopes, tracker, in_closure);
                    }
                }
            }
            Expr::Switch {
                selector, cases, ..
            } => {
                visit_expr(body, *selector, scopes, tracker, in_closure);
                for case in cases {
                    if let Some((test, _, _, guard)) = crate::hir::pattern::switch_pattern(body, case) {
                        visit_expr(body, test, scopes, tracker, in_closure);
                        if let Some(guard) = guard {
                            let previous = tracker.guard_floor.replace(tracker.next);
                            visit_expr(body, guard, scopes, tracker, in_closure);
                            tracker.guard_floor = previous;
                        }
                    } else if let SwitchCase::Case { pattern, .. } = case {
                        visit_expr(body, *pattern, scopes, tracker, in_closure);
                    }
                    for s in case_stmts(case) {
                        visit_stmt(body, *s, scopes, tracker, in_closure);
                    }
                }
            }
            Expr::Lambda {
                params,
                body: lambda,
                captured_locals,
                ..
            } => {
                for cap in captured_locals { tracker.capture(scopes, Site::Expression(expr_id), cap.source_name.unwrap_or(cap.name)); }
                let previous_guard = tracker.guard_floor.take();
                scopes.push(HashMap::new());
                for p in params { tracker.declare(scopes, p.name, true); }
                match lambda {
                    LambdaBody::Expr(e) => visit_expr(body, *e, scopes, tracker, true),
                    LambdaBody::Block(b) => visit_block(body, b, scopes, tracker, true),
                }
                scopes.pop();
                tracker.guard_floor = previous_guard;
            }
            _ => {}
        }
    }

    let mut tracker = Tracker::default();
    let mut scopes = vec![HashMap::new()];
    for p in params { tracker.declare(&mut scopes, p.name, true); }
    visit_block(body, block, &mut scopes, &mut tracker, false);
    let mut result = LocalFinality {
        names: tracker.names,
        guards: scope::GuardSites { reads: tracker.guard_reads, writes: tracker.guard_writes },
        ..LocalFinality::default()
    };
    for (site, name, declaration) in tracker.captures {
        if tracker.invalid.contains(&declaration) {
            match site {
                Site::Expression(id) => { result.expressions.entry(id).or_default().insert(name); }
                Site::Statement(id) => { result.statements.entry(id).or_default().insert(name); }
            }
        }
    }
    std::rc::Rc::new(result)
}
