use crate::ast::{AstNode, ClassDecl, JavaSyntaxKind, JavaSyntaxNode};
use crate::hir::lowering::expr::BodyBuilder;
use crate::hir::lowering::member::{MemberOptions, lower_members};
use crate::hir::lowering::syntax::ExprToken;
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::*;
use crate::ty::{MethodSig, Ty};
use std::sync::Arc;
use ustr::Ustr;

// Anonymous classes are lowered before an enclosing implicit lambda has a
// target type. Resolve the super invocation and captured fields together once
// the lambda parameters have their final types.
pub(super) fn finish_lambda_classes(
    builder: &mut BodyBuilder,
    owners: &std::collections::HashMap<ExprId, ExprId>,
) {
    for (&id, &lambda) in owners {
        let Expr::NewObject {
            class,
            args,
            anonymous: Some(site),
        } = &builder.body.exprs[id]
        else {
            continue;
        };
        if site.is_local || (site.captured_locals.is_empty() && args.is_empty()) {
            continue;
        }
        let Expr::Lambda {
            params,
            captured_locals,
            ..
        } = &builder.body.exprs[lambda]
        else {
            continue;
        };
        let class_name = site.class_name;
        let mut changes = Vec::new();
        for (index, cap) in site.captured_locals.iter().enumerate() {
            if cap.ty != Ty::object() {
                continue;
            }
            let name = cap.source_name.unwrap_or(cap.name);
            let inferred = params
                .iter()
                .find(|p| p.name == name && !p.explicit_ty)
                .and_then(|p| p.ty.as_ref())
                .or_else(|| {
                    captured_locals
                        .iter()
                        .find(|outer| outer.source_name.unwrap_or(outer.name) == name)
                        .map(|outer| &outer.ty)
                });
            if let Some(ty) = inferred.filter(|ty| **ty != cap.ty) {
                changes.push((index, name, ty.clone()));
            }
        }
        let resolved = if args.is_empty() {
            None
        } else {
            let receiver = constructor_invocation_site(class, site.uses_diamond);
            let args = args.clone();
            let locals = captured_locals
                .iter()
                .map(|c| (c.source_name.unwrap_or(c.name), c.ty.clone()))
                .chain(params.iter().filter_map(|p| Some((p.name, p.ty.clone()?))))
                .collect::<Vec<_>>();
            builder.enter_scope();
            for (name, ty) in locals {
                builder.define_local(name, ty);
            }
            let actual = args
                .iter()
                .map(|arg| builder.invocation_arg_ty(*arg))
                .collect::<Vec<_>>();
            builder.exit_scope();
            builder
                .type_resolver
                .resolve_constructor(&receiver, &actual)
        };
        if changes.is_empty() && resolved.is_none() {
            continue;
        }
        let Some(decl) = builder
            .anonymous_types
            .iter_mut()
            .find(|d| d.name == class_name)
        else {
            continue;
        };
        let decl = Arc::make_mut(decl);
        let Some(info) = &mut decl.anonymous else {
            continue;
        };
        let Expr::NewObject {
            anonymous: Some(site),
            ..
        } = &mut builder.body.exprs[id]
        else {
            unreachable!()
        };
        let ctor = &mut decl.methods[0];
        if let Some(method) = resolved.filter(|m| m.params != site.constructor_params) {
            let start = info.super_constructor.arg_offset;
            let end = start + site.constructor_params.len();
            let mut params = anonymous_constructor_params(None, &method.params);
            let metadata = builder
                .type_resolver
                .catalog
                .method_parameter_metadata(&method);
            for (param, (name, flags)) in params.iter_mut().zip(metadata) {
                param.metadata_name = name;
                param.metadata_flags = flags;
            }
            ctor.params.splice(start..end, params);
            ctor.signature
                .params
                .splice(start..end, method.params.iter().cloned());
            site.constructor_params = method.params.clone();
            info.super_constructor.params = method.params;
            ctor.constructor_call = Some(info.super_constructor.clone());
        }
        if changes.is_empty() {
            continue;
        }
        let prefix = ctor.params.len() - info.captured_locals.len();
        for (index, _, ty) in &changes {
            let field_name = info.captured_locals[*index].name;
            info.captured_locals[*index].ty = ty.clone();
            site.captured_locals[*index].ty = ty.clone();
            ctor.params[prefix + index].ty = ty.clone();
            ctor.signature.params[prefix + index] = ty.clone();
            for field in &mut decl.fields {
                if field.name == field_name
                    && field.access_flags & crate::classfile::ACC_SYNTHETIC != 0
                {
                    field.ty = ty.clone();
                }
            }
        }
        // Re-resolve reads through the final scope, including any shadowing
        // locals, instead of retaining a provisional type on the identifier.
        for member in decl
            .methods
            .iter_mut()
            .map(|m| &mut m.body)
            .chain(decl.fields.iter_mut().map(|f| &mut f.body))
            .chain(decl.initializers.iter_mut().map(|i| &mut i.body))
        {
            member.expr_types.retain(|id, ty| {
                !(*ty == Ty::object()
                    && matches!(member.exprs[*id], Expr::Ident(name)
                    if changes.iter().any(|(_, source, _)| *source == name)))
            });
        }
    }
}

pub(super) fn lower_object(
    body: &mut BodyBuilder,
    base_type: Ty,
    args: Vec<ExprId>,
    body_tokens: Vec<ExprToken>,
    uses_diamond: bool,
    super_enclosing: Option<ExprId>,
) -> LowerResult<ExprId> {
    if let Some(enclosing) = super_enclosing {
        let mut ty = body.anonymous_enclosing_type(enclosing);
        let catalog = &body.type_resolver.catalog;
        let outer = catalog.enclosing_instance(&base_type.internal_name()).map(|ty| ty.internal_name())
            .or_else(|| catalog.inner_class(&base_type.internal_name())?.outer_name);
        if let Some(outer) = outer && ty.internal_name() != outer {
            let application = match &ty {
                Ty::Applied(owner, arguments) => catalog.resolve_supertype_application(owner.as_str(), arguments, &outer),
                Ty::Class(owner) => catalog.resolve_supertype_application(owner.as_str(), &[], &outer),
                _ => None,
            };
            if let Some(application) = application { ty = application; }
        }
        if !denotable_enclosing_type(&ty, &mut std::collections::HashSet::new()) {
            return Err(LowerError::Semantic {
                message: "enclosing class type is not denotable".to_owned(),
                line: body_tokens.first().map_or(1, |token| token.line),
                range: body_tokens.first().map(|token| token.range),
            });
        }
    }
    // An explicit constructor invocation cannot capture its uninitialized
    // receiver. Its enclosing instance parameter is already available, though.
    let enclosing_ty = if body.constructor_arguments {
        body.type_resolver.current_class_name()
            .and_then(|owner| body.type_resolver.catalog.enclosing_instance(owner))
    } else { body.can_capture_this.then(|| body.type_resolver.current_class_ty()) };
    // An anonymous subclass of a method-local class must pass the outer
    // instance captured at the local declaration, even when the anonymous
    // class's own enclosing instance is a subtype of that outer class.
    let super_enclosing = super_enclosing.or_else(|| {
        if !body.type_resolver.is_source_local_type(&base_type.internal_name()) {
            return None;
        }
        let ty = body.type_resolver.catalog.local_class(&base_type.internal_name())?
            .enclosing_this_ty?;
        // Without an explicit qualifier, equal enclosing types denote the
        // same implicit lexical receiver. Reuse its existing JVM parameter.
        // A subtype receiver can be a different object from QualifiedThis;
        // keep the separate argument for that case.
        if enclosing_ty.as_ref() == Some(&ty) { return None; }
        Some(body.body.exprs.alloc(Expr::QualifiedThis(ty)))
    });
    let class_body = parse_class_body(&body_tokens)?;
    let mut captured_locals = body.captured_locals(&body_tokens);
    let own_fields = class_body
        .syntax()
        .children()
        .filter(|n| n.kind() == JavaSyntaxKind::FieldDecl)
        .flat_map(|n| {
            n.descendants()
                .filter(|n| n.kind() == JavaSyntaxKind::VarDeclarator)
                .collect::<Vec<_>>()
        })
        .filter_map(|n| {
            n.children_with_tokens()
                .filter_map(|n| n.into_token())
                .find(|t| t.kind() == JavaSyntaxKind::Ident)
                .map(|t| Ustr::from(t.text()))
        })
        .collect::<Vec<_>>();
    captured_locals.retain(|capture| {
        !own_fields.contains(&capture.name)
            && body
                .type_resolver
                .catalog
                .resolve_field_from(
                    &base_type,
                    capture.name.as_str(),
                    body.type_resolver.current_class_name().unwrap_or(""),
                )
                .filter(|f| f.access_flags & crate::classfile::ACC_PRIVATE == 0)
                .is_none()
    });
    let mut super_required = std::collections::HashSet::new();
    if let Some(super_info) = body
        .type_resolver
        .catalog
        .local_class(&base_type.internal_name())
    {
        for mut cap in super_info.captured_locals {
            cap.name = cap.source_name.unwrap_or(cap.name);
            cap.source_name = None;
            super_required.insert(cap.name);
            if !captured_locals
                .iter()
                .any(|existing| existing.name == cap.name)
            {
                captured_locals.push(cap);
            }
        }
        captured_locals.sort_by_key(|cap| cap.name.to_string());
    }
    let class_name = next_class_name(body, &body_tokens)?;
    body.type_resolver.register_scoped_type(class_body.syntax(), class_name.as_str());
    body.type_resolver
        .catalog
        .insert_parent_type(class_name.as_str(), base_type.clone());
    if let Some(enclosing_ty) = &enclosing_ty {
        body.type_resolver
            .catalog
            .set_enclosing_instance(class_name.as_str(), enclosing_ty.clone());
    }
    let base_internal_name = base_type.internal_name();
    let is_interface = body.type_resolver.is_interface(&base_internal_name);
    let super_name = if is_interface {
        "java/lang/Object".to_string()
    } else {
        base_internal_name
    };
    let arg_types = args
        .iter()
        .map(|arg| body.invocation_arg_ty(*arg))
        .collect::<Vec<_>>();
    let mut super_parameter_metadata = Vec::new();
    let constructor_site = constructor_invocation_site(&base_type, uses_diamond);
    let super_params = if is_interface {
        Vec::new()
    } else {
        body.type_resolver
            .resolve_constructor(&constructor_site, &arg_types)
            .or_else(|| {
                body.type_resolver.catalog.resolve_partial_constructor(
                    &base_type.internal_name(),
                    &args
                        .iter()
                        .map(|arg| body.partial_arg_ty(*arg))
                        .collect::<Vec<_>>(),
                )
            })
            .map(|method| {
                super_parameter_metadata = body.type_resolver.catalog.method_parameter_metadata(&method);
                method.params
            })
            .unwrap_or_else(|| arg_types.clone())
    };
    let captures_this = enclosing_ty.is_some();
    // javac marks anonymous classes in explicit constructor invocations
    // NOOUTERTHIS. Their initialized lexical outer is an appended free
    // variable, not an enclosing-instance parameter before source arguments.
    let enclosing_this_is_capture = captures_this && body.constructor_arguments;
    let own_outer_prefix = usize::from(captures_this && !enclosing_this_is_capture);
    let outer_this = enclosing_ty.as_ref().map(|ty| OuterThisInfo {
        field_name: Ustr::from("this$0"),
        ty: ty.clone(),
    });
    let super_call = SuperConstructorCall {
        owner: if is_interface {
            Ty::object()
        } else {
            base_type.clone()
        },
        params: super_params.clone(),
        arg_offset: own_outer_prefix + usize::from(super_enclosing.is_some()),
    };
    let mut member_resolver = body
        .type_resolver
        .for_anonymous_class(class_name.as_str(), &super_name);
    member_resolver.lexical_locals.extend(
        captured_locals
            .iter()
            .map(|cap| (cap.source_name.unwrap_or(cap.name), cap.ty.clone())),
    );
    let mut members = lower_members(
        class_body.syntax(),
        &[],
        &member_resolver,
        body.enclosing_static_owner,
        MemberOptions {
            constant_locals: body.visible_constants(),
            lower_constructors: true,
            captured_locals: captured_locals.clone(),
            ..Default::default()
        },
    )?;

    // Instantiating a local class also uses its captures, even when their
    // source names do not occur in the anonymous class's syntax.
    let mut required = Vec::new();
    for nested_body in members
        .methods
        .iter()
        .map(|m| &m.body)
        .chain(members.fields.iter().map(|f| &f.body))
        .chain(members.initializers.iter().map(|i| &i.body))
    {
        for (_, expr) in nested_body.exprs.iter() {
            if let Expr::NewObject {
                anonymous: Some(info),
                ..
            } = expr
            {
                for cap in &info.captured_locals {
                    let name = cap.source_name.unwrap_or(cap.name);
                    if let Some(ty) = body.local_ty(name) {
                        if !captured_locals
                            .iter()
                            .chain(required.iter())
                            .any(|cap: &CapturedField| cap.name == name)
                        {
                            required.push(CapturedField {
                                name,
                                source_name: None,
                                ty,
                                access_flags: 0,
                            });
                        }
                    }
                }
            }
        }
    }
    for cap in &required {
        members.fields.push(FieldDecl {
            annotations: vec![],
            id: HirId(0),
            name: cap.name,
            ty: cap.ty.clone(),
            access_flags: crate::classfile::ACC_FINAL | crate::classfile::ACC_SYNTHETIC,
            generic_signature: None,
            body: Body::default(),
            initializer: None,
        });
    }
    captured_locals.extend(required);

    for initializer in &mut members.initializers {
        initializer.before_field += usize::from(outer_this.is_some());
    }
    let mut fields = Vec::new();
    if let Some(outer_this) = &outer_this {
        fields.push(outer_this_field(outer_this));
    }
    fields.append(&mut members.fields);

    let mut constructor_params = anonymous_constructor_params(outer_this.as_ref(), &super_params);
    let captured_outer_param = enclosing_this_is_capture.then(|| constructor_params.remove(0));
    for (parameter, (name, flags)) in constructor_params.iter_mut().skip(own_outer_prefix)
        .zip(&super_parameter_metadata) {
        parameter.metadata_name = *name;
        parameter.metadata_flags = *flags;
    }
    if let Some(expr) = super_enclosing {
        constructor_params.insert(own_outer_prefix, ParamDecl {
            metadata_name: Some(Ustr::from("x0")),
            metadata_flags: 0,
            is_final: false, annotations: vec![], type_annotations: vec![], name: Ustr::from("$superOuter"), ty: body.expr_ty(expr),
        });
    }
    constructor_params.extend(captured_outer_param);
    constructor_params.extend(captured_locals.iter().map(|capture| ParamDecl {
        metadata_name: None,
        metadata_flags: 0,
        is_final: false,
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        name: capture.name,
        ty: capture.ty.clone(),
    }));
    let mut methods = vec![anonymous_constructor(
        constructor_params,
        super_call.clone(),
    )];
    methods.append(&mut members.methods);

    let base_signature = crate::hir::lowering::signature::ty_signature(&base_type);
    let generic_signature = (base_signature != base_type.descriptor()).then(|| {
        if is_interface {
            format!("Ljava/lang/Object;{base_signature}")
        } else {
            base_signature
        }
    });
    let mut decl = TypeDecl {
        id: HirId(0),
        source_line: None,
        name: class_name,
        kind: TypeDeclKind::Class,
        access_flags: 0,
        super_class: (!is_interface).then_some(base_type.clone()),
        interfaces: is_interface
            .then_some(base_type.clone())
            .into_iter()
            .collect(),
        type_params: Vec::new(),
        generic_signature,
        fields,
        initializers: members.initializers,
        methods,
        inner_types: members.inner_types,
        anonymous: Some(AnonymousClassInfo {
            uses_diamond,
            is_member: false,
            local_name: None,
            enclosing_class: Ustr::from(body.type_resolver.current_class_name().unwrap()),
            enclosing_method: body.enclosing_method.clone(),
            super_constructor: super_call,
            outer_this,
            enclosing_static_owner: body.enclosing_static_owner,
            outer_fields: body.outer_fields.clone(),
            captured_locals: captured_locals.clone(),
        }),
        record_components: Vec::new(),
        permitted_subclasses: None,
        non_sealed: false,
        annotations: Vec::new(),
        scoped_annotation_groups: Vec::new(),
    };
    let mut resolver = body
        .type_resolver
        .for_anonymous_class(class_name.as_str(), &super_name);
    resolver
        .lexical_locals
        .extend(captured_locals.iter().map(|cap| (cap.name, cap.ty.clone())));
    crate::hir::lowering::unit::refresh_class_captures(&mut decl, &resolver);
    let own_field_set: std::collections::HashSet<Ustr> = own_fields.iter().copied().collect();
    let candidate_set: std::collections::HashSet<Ustr> =
        captured_locals.iter().map(|cap| cap.name).collect();
    let mut actually_captured =
        collect_captured_outer_locals(&decl, &own_field_set, &candidate_set);
    actually_captured.extend(super_required);
    if actually_captured.len() < captured_locals.len() {
        captured_locals.retain(|cap| actually_captured.contains(&cap.name));
        decl.fields.retain(|field| {
            let orig = field.name.as_str().strip_prefix("val$").map(Ustr::from).unwrap_or(field.name);
            own_field_set.contains(&field.name)
                || !candidate_set.contains(&orig)
                || actually_captured.contains(&orig)
        });
        if let Some(ctor) = decl.methods.first_mut().filter(|m| m.name == "<init>") {
            ctor.params.retain(|param| {
                !candidate_set.contains(&param.name) || actually_captured.contains(&param.name)
            });
            ctor.signature = MethodSig::new(
                Ustr::from("<init>"),
                ctor.params.iter().map(|p| p.ty.clone()).collect(),
                Ty::Void,
            );
        }
        if let Some(info) = &mut decl.anonymous {
            info.captured_locals
                .retain(|cap| actually_captured.contains(&cap.name));
        }
    }
    body.anonymous_types.push(Arc::new(decl));

    Ok(body.alloc_expr(Expr::NewObject {
        class: base_type,
        args,
        anonymous: Some(AnonymousObject {
            uses_diamond,
            enclosing_instance: None,
            super_enclosing_instance: super_enclosing,
            is_local: false,
            enclosing_this_ty: enclosing_ty,
            class_name,
            constructor_params: super_params,
            captures_enclosing_this: captures_this,
            enclosing_this_is_capture,
            captured_locals,
        }),
    }))
}

fn denotable_enclosing_type(ty: &Ty, active: &mut std::collections::HashSet<crate::ty::TypeVariableId>) -> bool {
    match ty {
        Ty::Intersection(_) => false,
        Ty::TypeVar(name, _) if name.is_capture() => false,
        Ty::TypeVar(name, bounds) if name.is_inference() => {
            if !active.insert(*name) { return false; }
            let valid = match bounds.as_slice() {
                [] => true,
                [bound] => denotable_enclosing_type(bound, active),
                _ => false,
            };
            active.remove(name); valid
        }
        // A declared variable is denotable even when its bounds intersect.
        Ty::TypeVar(..) => true,
        Ty::Applied(_, arguments) => arguments.iter().all(|ty| denotable_enclosing_type(ty, active)),
        Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => denotable_enclosing_type(ty, active),
        _ => true,
    }
}

fn next_class_name(body: &mut BodyBuilder, tokens: &[ExprToken]) -> LowerResult<Ustr> {
    let owner = body
        .type_resolver
        .current_class_name()
        .ok_or_else(|| unsupported_anonymous_class(tokens))?;
    let mut counters = body.anonymous_counter.borrow_mut();
    let next = counters.entry(String::new()).or_default();
    *next += 1;
    Ok(Ustr::from(&format!("{owner}${next}")))
}

fn parse_class_body(tokens: &[ExprToken]) -> LowerResult<crate::ast::ClassBody> {
    let (body_source, mut identifiers) = token_source(tokens);
    let prefix = if tokens
        .first()
        .is_some_and(|token| token.kind == JavaSyntaxKind::LBrace)
    {
        "class Anonymous "
    } else {
        "class Anonymous { "
    };
    for offset in &mut identifiers { *offset += prefix.len(); }
    let mut source = format!("{prefix}{body_source}");
    if !tokens.first().is_some_and(|token| token.kind == JavaSyntaxKind::LBrace) { source.push_str(" }"); }
    let parse = crate::parser::Parser::parse_with_identifier_offsets(&source, &identifiers);
    if !parse.errors.is_empty() {
        return Err(unsupported_anonymous_class(tokens));
    }

    let root = JavaSyntaxNode::new_root(parse.green_node);
    ClassDecl::cast(root.clone())
        .or_else(|| root.children().find_map(ClassDecl::cast))
        .and_then(|class| class.body())
        .ok_or_else(|| unsupported_anonymous_class(tokens))
}

fn unsupported_anonymous_class(tokens: &[ExprToken]) -> LowerError {
    tokens
        .first()
        .map(|token| LowerError::UnsupportedExpressionAt {
            line: token.line,
            range: Some(token.range),
        })
        .unwrap_or(LowerError::UnsupportedExpression)
}

fn token_source(tokens: &[ExprToken]) -> (String, Vec<usize>) {
    let mut source = String::new();
    let mut identifiers = Vec::new();
    let mut line = 1u16;
    for token in tokens {
        while line < token.line {
            source.push('\n');
            line += 1;
        }
        if !source.ends_with(['\n', ' ', '{', '(']) {
            source.push(' ');
        }
        if token.kind == JavaSyntaxKind::Ident
            && matches!(token.text.as_str(), "_" | "var" | "yield" | "record" | "sealed" | "permits")
        { identifiers.push(source.len()); }
        source.push_str(&token.text);
    }
    (source, identifiers)
}

fn anonymous_constructor_params(
    outer_this: Option<&OuterThisInfo>,
    super_params: &[Ty],
) -> Vec<ParamDecl> {
    let mut params = Vec::new();
    if let Some(outer_this) = outer_this {
        params.push(ParamDecl {
            metadata_name: None,
            metadata_flags: 0,
            is_final: false,
            annotations: Vec::new(),
            type_annotations: Vec::new(),
            name: outer_this.field_name,
            ty: outer_this.ty.clone(),
        });
    }
    params.extend(
        super_params
            .iter()
            .enumerate()
            .map(|(index, ty)| ParamDecl {
                metadata_name: None,
                metadata_flags: 0,
                is_final: false,
                annotations: Vec::new(),
                type_annotations: Vec::new(),
                name: Ustr::from(&format!("arg{index}")),
                ty: ty.clone(),
            }),
    );
    params
}

pub(super) fn anonymous_constructor(
    params: Vec<ParamDecl>,
    constructor_call: SuperConstructorCall,
) -> MethodDecl {
    let signature = MethodSig::new(
        Ustr::from("<init>"),
        params.iter().map(|param| param.ty.clone()).collect(),
        Ty::Void,
    );
    MethodDecl {
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        annotation_default: None,
        id: HirId(0),
        name: Ustr::from("<init>"),
        params,
        signature,
        access_flags: 0,
        source_line: None,
        end_line: None,
        generic_signature: None,
        throws: Vec::new(),
        body: Body::default(),
        root_block: Some(Block { stmts: Vec::new() }),
        constructor_call: Some(constructor_call),
    }
}

fn outer_this_field(outer_this: &OuterThisInfo) -> FieldDecl {
    FieldDecl {
        annotations: Vec::new(),
        id: HirId(0),
        name: outer_this.field_name,
        ty: outer_this.ty.clone(),
        access_flags: crate::classfile::ACC_PRIVATE
            | crate::classfile::ACC_FINAL
            | crate::classfile::ACC_SYNTHETIC,
        generic_signature: None,
        body: Body::default(),
        initializer: None,
    }
}

fn collect_captured_outer_locals(
    decl: &TypeDecl,
    own_fields: &std::collections::HashSet<Ustr>,
    candidates: &std::collections::HashSet<Ustr>,
) -> std::collections::HashSet<Ustr> {
    use std::collections::HashSet;

    fn visit_expr(
        body: &Body,
        expr_id: ExprId,
        candidates: &HashSet<Ustr>,
        shadowed: &HashSet<Ustr>,
        used: &mut HashSet<Ustr>,
    ) {
        match &body.exprs[expr_id] {
            Expr::Ident(name) => {
                if candidates.contains(name) && !shadowed.contains(name) {
                    used.insert(*name);
                }
            }
            Expr::Parens(inner)
            | Expr::PostInc(inner)
            | Expr::PostDec(inner)
            | Expr::Unary { operand: inner, .. }
            | Expr::Cast { expr: inner, .. } => {
                visit_expr(body, *inner, candidates, shadowed, used);
            }
            Expr::Instanceof { expr, .. } => {
                visit_expr(body, *expr, candidates, shadowed, used);
            }
            Expr::FieldAccess { target, .. } => visit_expr(body, *target, candidates, shadowed, used),
            Expr::ArrayAccess { array, index } => {
                visit_expr(body, *array, candidates, shadowed, used);
                visit_expr(body, *index, candidates, shadowed, used);
            }
            Expr::Assign { target, value, .. } => {
                visit_expr(body, *target, candidates, shadowed, used);
                visit_expr(body, *value, candidates, shadowed, used);
            }
            Expr::Binary { left, right, .. } => {
                visit_expr(body, *left, candidates, shadowed, used);
                visit_expr(body, *right, candidates, shadowed, used);
            }
            Expr::Ternary {
                condition,
                then_expr,
                else_expr,
            } => {
                visit_expr(body, *condition, candidates, shadowed, used);
                visit_expr(body, *then_expr, candidates, shadowed, used);
                visit_expr(body, *else_expr, candidates, shadowed, used);
            }
            Expr::MethodCall { target, args, .. } => {
                if let Some(t) = target {
                    visit_expr(body, *t, candidates, shadowed, used);
                }
                for arg in args {
                    visit_expr(body, *arg, candidates, shadowed, used);
                }
            }
            Expr::ConstructorCall {
                args,
                enclosing_instance,
                ..
            } => {
                if let Some(enc) = enclosing_instance {
                    visit_expr(body, *enc, candidates, shadowed, used);
                }
                for arg in args {
                    visit_expr(body, *arg, candidates, shadowed, used);
                }
            }
            Expr::NewObject {
                args, anonymous, ..
            } => {
                for arg in args {
                    visit_expr(body, *arg, candidates, shadowed, used);
                }
                if let Some(info) = anonymous {
                    if let Some(enc) = info.enclosing_instance {
                        visit_expr(body, enc, candidates, shadowed, used);
                    }
                    if let Some(senc) = info.super_enclosing_instance {
                        visit_expr(body, senc, candidates, shadowed, used);
                    }
                    for cap in &info.captured_locals {
                        let name = cap.source_name.unwrap_or(cap.name);
                        if candidates.contains(&name) && !shadowed.contains(&name) {
                            used.insert(name);
                        }
                    }
                }
            }
            Expr::NewArray {
                dimensions,
                initializer,
                ..
            } => {
                for dim in dimensions.iter().flatten() {
                    visit_expr(body, *dim, candidates, shadowed, used);
                }
                if let Some(init) = initializer {
                    for elem in &init.elements {
                        visit_expr(body, *elem, candidates, shadowed, used);
                    }
                }
            }
            Expr::Lambda {
                params,
                body: lambda_body,
                captured_locals,
                ..
            } => {
                for cap in captured_locals {
                    let name = cap.source_name.unwrap_or(cap.name);
                    if candidates.contains(&name) && !shadowed.contains(&name) {
                        used.insert(name);
                    }
                }
                let mut inner_shadowed = shadowed.clone();
                for param in params {
                    inner_shadowed.insert(param.name);
                }
                match lambda_body {
                    LambdaBody::Expr(e) => visit_expr(body, *e, candidates, &inner_shadowed, used),
                    LambdaBody::Block(block) => {
                        visit_block(body, block, candidates, &mut inner_shadowed, used);
                    }
                }
            }
            Expr::Switch { selector, cases, .. } => {
                visit_expr(body, *selector, candidates, shadowed, used);
                for case in cases {
                    match case {
                        SwitchCase::Case {
                            pattern,
                            body: stmts,
                            ..
                        } => {
                            let mut case_shadowed = shadowed.clone();
                            visit_expr(body, *pattern, candidates, &case_shadowed, used);
                            for stmt in stmts {
                                visit_stmt(body, *stmt, candidates, &mut case_shadowed, used);
                            }
                        }
                        SwitchCase::Default { body: stmts, .. } => {
                            let mut case_shadowed = shadowed.clone();
                            for stmt in stmts {
                                visit_stmt(body, *stmt, candidates, &mut case_shadowed, used);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_stmt(
        body: &Body,
        stmt_id: StmtId,
        candidates: &HashSet<Ustr>,
        shadowed: &mut HashSet<Ustr>,
        used: &mut HashSet<Ustr>,
    ) {
        match &body.stmts[stmt_id] {
            Stmt::Block(block) => {
                let mut inner = shadowed.clone();
                visit_block(body, block, candidates, &mut inner, used);
            }
            Stmt::LocalVar(decl) => {
                if let Some(init) = decl.initializer {
                    visit_expr(body, init, candidates, shadowed, used);
                }
                shadowed.insert(decl.name);
            }
            Stmt::Expr(e) | Stmt::Return(Some(e)) | Stmt::Throw(e) => {
                visit_expr(body, *e, candidates, shadowed, used);
            }
            Stmt::Assert { condition, message } => {
                visit_expr(body, *condition, candidates, shadowed, used);
                if let Some(msg) = message {
                    visit_expr(body, *msg, candidates, shadowed, used);
                }
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
            } => {
                visit_expr(body, *condition, candidates, shadowed, used);
                visit_stmt(body, *then_branch, candidates, &mut shadowed.clone(), used);
                if let Some(eb) = else_branch {
                    visit_stmt(body, *eb, candidates, &mut shadowed.clone(), used);
                }
            }
            Stmt::While { condition, body: loop_body }
            | Stmt::Do { condition, body: loop_body } => {
                visit_expr(body, *condition, candidates, shadowed, used);
                visit_stmt(body, *loop_body, candidates, &mut shadowed.clone(), used);
            }
            Stmt::For {
                init,
                condition,
                update,
                body: loop_body,
            } => {
                let mut loop_shadowed = shadowed.clone();
                if let Some(s) = init {
                    visit_stmt(body, *s, candidates, &mut loop_shadowed, used);
                }
                if let Some(c) = condition {
                    visit_expr(body, *c, candidates, &loop_shadowed, used);
                }
                for u in update {
                    visit_expr(body, *u, candidates, &loop_shadowed, used);
                }
                visit_stmt(body, *loop_body, candidates, &mut loop_shadowed, used);
            }
            Stmt::ForEach {
                var_name,
                iterable,
                body: loop_body,
                ..
            } => {
                visit_expr(body, *iterable, candidates, shadowed, used);
                let mut loop_shadowed = shadowed.clone();
                loop_shadowed.insert(*var_name);
                visit_stmt(body, *loop_body, candidates, &mut loop_shadowed, used);
            }
            Stmt::Labeled { body: inner, .. } => {
                visit_stmt(body, *inner, candidates, &mut shadowed.clone(), used);
            }
            Stmt::Synchronized(expr, block) => {
                visit_expr(body, *expr, candidates, shadowed, used);
                visit_block(body, block, candidates, &mut shadowed.clone(), used);
            }
            Stmt::Switch { selector, cases } => {
                visit_expr(body, *selector, candidates, shadowed, used);
                for case in cases {
                    match case {
                        SwitchCase::Case {
                            pattern,
                            body: stmts,
                            ..
                        } => {
                            let mut case_shadowed = shadowed.clone();
                            visit_expr(body, *pattern, candidates, &case_shadowed, used);
                            for stmt in stmts {
                                visit_stmt(body, *stmt, candidates, &mut case_shadowed, used);
                            }
                        }
                        SwitchCase::Default { body: stmts, .. } => {
                            let mut case_shadowed = shadowed.clone();
                            for stmt in stmts {
                                visit_stmt(body, *stmt, candidates, &mut case_shadowed, used);
                            }
                        }
                    }
                }
            }
            Stmt::Try(try_stmt) => {
                let mut try_shadowed = shadowed.clone();
                for res in &try_stmt.resources {
                    if let Some(init) = res.initializer {
                        visit_expr(body, init, candidates, &try_shadowed, used);
                    }
                    try_shadowed.insert(res.name);
                }
                visit_block(body, &try_stmt.body, candidates, &mut try_shadowed, used);
                for catch in &try_stmt.catches {
                    let mut catch_shadowed = shadowed.clone();
                    catch_shadowed.insert(catch.var_name);
                    visit_block(body, &catch.body, candidates, &mut catch_shadowed, used);
                }
                if let Some(fin) = &try_stmt.finally {
                    visit_block(body, fin, candidates, &mut shadowed.clone(), used);
                }
            }
            Stmt::Yield(expr) => visit_expr(body, *expr, candidates, shadowed, used),
            Stmt::LocalClass { captures, .. } => {
                for cap in captures {
                    let name = cap.source_name.unwrap_or(cap.name);
                    if candidates.contains(&name) && !shadowed.contains(&name) {
                        used.insert(name);
                    }
                }
            }
            Stmt::Return(None) | Stmt::Empty | Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }

    fn visit_block(
        body: &Body,
        block: &Block,
        candidates: &HashSet<Ustr>,
        shadowed: &mut HashSet<Ustr>,
        used: &mut HashSet<Ustr>,
    ) {
        for stmt in &block.stmts {
            visit_stmt(body, *stmt, candidates, shadowed, used);
        }
    }

    fn visit_decl(
        decl: &TypeDecl,
        own_fields: &HashSet<Ustr>,
        candidates: &HashSet<Ustr>,
        used: &mut HashSet<Ustr>,
    ) {
        for field in &decl.fields {
            if let Some(init) = field.initializer {
                visit_expr(&field.body, init, candidates, own_fields, used);
            }
        }
        for init in &decl.initializers {
            visit_block(&init.body, &init.block, candidates, &mut own_fields.clone(), used);
        }
        for method in &decl.methods {
            if method.name == "<init>" {
                continue;
            }
            let mut shadowed = own_fields.clone();
            for param in &method.params {
                shadowed.insert(param.name);
            }
            if let Some(block) = &method.root_block {
                visit_block(&method.body, block, candidates, &mut shadowed, used);
            }
        }
        for inner in &decl.inner_types {
            let inner_fields: HashSet<Ustr> = inner.fields.iter().map(|f| f.name).collect();
            let mut next_fields = own_fields.clone();
            next_fields.extend(inner_fields);
            visit_decl(inner, &next_fields, candidates, used);
        }
    }

    let mut used = HashSet::new();
    visit_decl(decl, own_fields, candidates, &mut used);
    used
}
