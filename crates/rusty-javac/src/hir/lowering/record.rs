use crate::ast::{AstNode, JavaSyntaxKind, JavaSyntaxNode, RecordDecl};
use crate::call_resolver::ClassCatalog;
use crate::hir::lowering::expr::BodyBuilder;
use crate::hir::lowering::member::{MemberOptions, lower_members};
use crate::hir::lowering::signature::{class_signature, lower_type_params};
use crate::hir::lowering::stmt::lower_block;
use crate::hir::lowering::syntax::{last_ident, source_line};
use crate::hir::lowering::types::{TypeResolver, lower_type_with_vars};
use crate::hir::lowering::unit::internal_class_name;
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::*;
use crate::ty::{MethodSig, Ty};
use std::collections::HashSet;
use ustr::Ustr;

pub(super) fn lower_record_decl(
    record: RecordDecl,
    access_flags: u16,
    modifiers: Option<&JavaSyntaxNode>,
    package: Option<&Package>,
    imports: &[Import],
    catalog: &ClassCatalog,
    owner: Option<&str>,
    parent_resolver: Option<&TypeResolver>,
) -> LowerResult<TypeDecl> {
    let name = record.name().ok_or(LowerError::MissingClassName)?;
    let internal_name = owner
        .map(str::to_owned)
        .unwrap_or_else(|| internal_class_name(package, name.text()));
    let mut resolver = TypeResolver::for_class(package, imports, &internal_name, catalog)?;
    if let Some(parent) = parent_resolver { resolver.with_enclosing_context(parent, false); }
    let annotations =
        crate::hir::lowering::annotation::lower_annotation_uses(modifiers, package, &resolver.declaration_annotation_scope())?;
    let type_params = lower_type_params(record.syntax(), &resolver)?;
    resolver
        .catalog
        .insert_class_type_parameters(&internal_name, type_params.clone());
    let resolver = resolver.with_type_parameters(&type_params);
    let generic_signature = class_signature(record.syntax(), &type_params, &resolver)?;
    let type_vars = type_params
        .iter()
        .map(|param| param.name)
        .collect::<HashSet<_>>();
    let mut components = lower_record_components(record.syntax(), &type_vars, &resolver)?;

    let mut members = record
        .body()
        .map(|body| {
            lower_members(
                body.syntax(),
                &type_params,
                &resolver,
                Some(Ustr::from(&internal_name)),
                MemberOptions {
                    lower_constructors: true,
                    skip_compact_constructors: true,
                    ..MemberOptions::default()
                },
            )
        })
        .transpose()?
        .unwrap_or_default();

    for initializer in &mut members.initializers {
        initializer.before_field += components.len();
    }
    let mut fields = record_component_fields(&components);
    fields.append(&mut members.fields);

    let mut methods = Vec::new();
    let canonical_parameters = components.iter().map(|component| component.ty.clone()).collect::<Vec<_>>();
    let variable_arity = record.syntax().children().find(|node| node.kind() == JavaSyntaxKind::RecordComponentList)
        .is_some_and(|list| list.descendants_with_tokens().filter_map(|node| node.into_token())
            .any(|token| token.kind() == JavaSyntaxKind::Ellipsis));
    let compact_count = record.body().map(|body| body.syntax().children().filter(|node|
        node.kind() == JavaSyntaxKind::ConstructorDecl && !node.children().any(|child|
            child.kind() == JavaSyntaxKind::FormalParamList)).count()).unwrap_or(0);
    let mut compact_access = None;
    if let Some(body) = record.body() {
        let mut flags = 0;
        for child in body.syntax().children() {
            if child.kind() == JavaSyntaxKind::ModifierList {
                flags |= super::modifiers::access_flags(&child);
            } else {
                if child.kind() == JavaSyntaxKind::ConstructorDecl
                    && !child.children().any(|node| node.kind() == JavaSyntaxKind::FormalParamList)
                { compact_access = Some(flags); }
                flags = 0;
            }
        }
    }
    let visibility = |flags: u16| if flags & crate::classfile::ACC_PUBLIC != 0 { 3 }
        else if flags & crate::classfile::ACC_PROTECTED != 0 { 2 }
        else if flags & crate::classfile::ACC_PRIVATE != 0 { 0 } else { 1 };
    if compact_access.is_some_and(|flags| visibility(flags) < visibility(access_flags)) {
        return Err(LowerError::Semantic { message: "canonical record constructor has more restrictive access than the record".to_owned(),
            line: source_line(record.syntax()), range: Some(record.syntax().text_range()) });
    }
    let mut explicit_canonical = false;
    for constructor in members.methods.iter().filter(|method| method.name == "<init>") {
        let invalid = |message: &str| LowerError::Semantic {
            message: message.to_owned(), line: constructor.source_line.unwrap_or(source_line(record.syntax())),
            range: Some(record.syntax().text_range()),
        };
        if constructor.signature.params == canonical_parameters {
            explicit_canonical = true;
            let invokes_constructor = constructor.root_block.as_ref().and_then(|block| block.stmts.first())
                .is_some_and(|statement| matches!(&constructor.body.stmts[*statement], Stmt::Expr(expression)
                    if matches!(&constructor.body.exprs[*expression], Expr::ConstructorCall { .. })));
            if invokes_constructor { return Err(invalid("canonical record constructor cannot contain an explicit constructor invocation")); }
            if constructor.params.iter().zip(&components).any(|(parameter, component)| parameter.name != component.name)
                || (constructor.access_flags & crate::classfile::ACC_VARARGS != 0) != variable_arity
                || !constructor.signature.type_params.is_empty() || !constructor.throws.is_empty()
            { return Err(invalid("invalid canonical record constructor declaration")); }
            if visibility(constructor.access_flags) < visibility(access_flags) {
                return Err(invalid("canonical record constructor has more restrictive access than the record"));
            }
        } else {
            let delegates = constructor.root_block.as_ref().and_then(|block| block.stmts.first())
                .is_some_and(|statement| matches!(&constructor.body.stmts[*statement], Stmt::Expr(expression)
                    if matches!(&constructor.body.exprs[*expression], Expr::ConstructorCall { owner, .. }
                        if owner.internal_name() == internal_name)));
            if !delegates { return Err(invalid("non-canonical record constructor must delegate to another constructor")); }
        }
    }
    if compact_count > 1 || compact_count != 0 && explicit_canonical {
        return Err(LowerError::Semantic { message: "duplicate canonical record constructor".to_owned(),
            line: source_line(record.syntax()), range: Some(record.syntax().text_range()) });
    }
    for component in &mut components {
        component.implicit_constructor = !explicit_canonical;
        component.implicit_accessor = !members.methods.iter().any(|method|
            method.name == component.name && method.params.is_empty());
    }
    if !explicit_canonical {
        methods.push(record_constructor(
            record.syntax(), record.body().as_ref().map(AstNode::syntax), &components, &resolver,
            compact_access.unwrap_or(access_flags) & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PROTECTED | crate::classfile::ACC_PRIVATE)
                | if variable_arity { crate::classfile::ACC_VARARGS } else { 0 },
        )?);
    }
    methods.extend(record_accessors(&components, &members.methods));
    methods.append(&mut members.methods);
    methods.extend(record_object_methods(&methods));

    Ok(TypeDecl {
        id: HirId(0),
        source_line: Some(source_line(record.syntax())),
        name: Ustr::from(&internal_name),
        kind: TypeDeclKind::Record,
        access_flags: access_flags | crate::classfile::ACC_FINAL,
        super_class: Some(Ty::class("java/lang/Record")),
        interfaces: crate::hir::lowering::unit::parent_types(
            record.syntax(),
            JavaSyntaxKind::ImplementsClause,
            &resolver,
        )?,
        type_params,
        generic_signature,
        fields,
        initializers: members.initializers,
        methods,
        inner_types: members.inner_types,
        anonymous: None,
        record_components: components,
        permitted_subclasses: None,
        non_sealed: false,
        annotations,
        scoped_annotation_groups:
            crate::hir::lowering::annotation::collect_scoped_annotation_groups(
                record.syntax(),
                &resolver,
            )?,
    })
}

fn lower_record_components(
    record: &JavaSyntaxNode,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
) -> LowerResult<Vec<RecordComponentDecl>> {
    let Some(list) = record
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::RecordComponentList)
    else {
        return Ok(Vec::new());
    };

    list.children()
        .filter(|child| child.kind() == JavaSyntaxKind::RecordComponent)
        .map(|component| {
            let ty_node = component
                .children()
                .find(|child| child.kind() == JavaSyntaxKind::Type)
                .ok_or(LowerError::MissingType)?;
            let name = last_ident(&component).ok_or(LowerError::MissingMethodName)?;
            let mut ty = lower_type_with_vars(&ty_node, type_vars, resolver)?;
            let mut annotations = super::annotation::lower_annotation_uses(
                component.children().find(|child| child.kind() == JavaSyntaxKind::ModifierList).as_ref(),
                resolver.package.as_ref(), resolver)?;
            for child in ty_node.children().take_while(|child| child.kind() == JavaSyntaxKind::Annotation) {
                annotations.push(super::annotation::lower_annotation_use(&child, resolver.package.as_ref(), resolver)?);
            }
            if component.children_with_tokens().filter_map(|node| node.into_token())
                .any(|token| token.kind() == JavaSyntaxKind::Ellipsis)
            { ty = Ty::Array(Box::new(ty)); }
            let generic_signature = needs_generic_signature(&ty)
                .then(|| super::signature::ty_signature(&ty));
            Ok(RecordComponentDecl {
                name: Ustr::from(name.text()),
                ty,
                generic_signature,
                annotations,
                implicit_accessor: false,
                implicit_constructor: false,
            })
        })
        .collect()
}

// Header annotations have several possible declaration destinations. Filter
// before validating the generated members; explicit members keep their own
// source annotations and do not inherit annotations from the header.
fn component_annotations(component: &RecordComponentDecl, target: &str, catalog: &ClassCatalog) -> Vec<AnnotationUse> {
    component.annotations.iter().filter(|annotation| {
        let owner = annotation.descriptor.trim_start_matches('L').trim_end_matches(';');
        catalog.annotation_targets(owner).is_none_or(|targets|
            targets.iter().any(|name| name == target || name == "TYPE_USE"))
    }).cloned().collect()
}

pub(super) fn finalize_component_annotations(decl: &mut TypeDecl, catalog: &ClassCatalog) {
    // Source annotation @Target metadata is complete only after all source
    // declarations have been entered, independently of source order.
    for component in &decl.record_components {
        if let Some(field) = decl.fields.iter_mut().find(|field| field.name == component.name) {
            field.annotations = component_annotations(component, "FIELD", catalog);
        }
        if component.implicit_accessor {
            if let Some(method) = decl.methods.iter_mut().find(|method|
                method.name == component.name && method.params.is_empty()) {
                method.annotations = component_annotations(component, "METHOD", catalog);
            }
        }
        if component.implicit_constructor {
            if let Some(constructor) = decl.methods.iter_mut().find(|method| method.name == "<init>"
                && method.signature.params.iter().eq(decl.record_components.iter().map(|component| &component.ty))) {
                if let Some(parameter) = constructor.params.iter_mut().find(|parameter| parameter.name == component.name) {
                    parameter.annotations = component_annotations(component, "PARAMETER", catalog);
                }
            }
        }
    }
    for inner in &mut decl.inner_types {
        finalize_component_annotations(std::sync::Arc::make_mut(inner), catalog);
    }
}

fn record_component_fields(components: &[RecordComponentDecl]) -> Vec<FieldDecl> {
    components
        .iter()
        .enumerate()
        .map(|(index, component)| FieldDecl {
            annotations: Vec::new(),
            id: HirId(index as u32 + 1),
            name: component.name,
            ty: component.ty.clone(),
            access_flags: crate::classfile::ACC_PRIVATE | crate::classfile::ACC_FINAL,
            generic_signature: component.generic_signature.clone(),
            body: Body::default(),
            initializer: None,
        })
        .collect()
}

fn record_constructor(
    record: &JavaSyntaxNode,
    body: Option<&JavaSyntaxNode>,
    components: &[RecordComponentDecl],
    resolver: &TypeResolver,
    access_flags: u16,
) -> LowerResult<MethodDecl> {
    let parameter_flags = if body.is_some_and(|body| body.children().any(|child|
        child.kind() == JavaSyntaxKind::ConstructorDecl
            && child.children().all(|node| node.kind() != JavaSyntaxKind::FormalParamList))) { 0x8000 } else { 0 };
    let params = components
        .iter()
        .map(|component| ParamDecl {
            metadata_name: None,
            metadata_flags: parameter_flags,
            is_final: false,
            annotations: Vec::new(),
            type_annotations: Vec::new(),
            name: component.name,
            ty: component.ty.clone(),
        })
        .collect::<Vec<_>>();
    let mut body_builder = BodyBuilder::new(resolver.clone());
    for param in &params {
        body_builder.define_local(param.name, param.ty.clone());
    }

    let mut stmts = compact_constructor_stmts(body, &mut body_builder)?;
    for component in components {
        stmts.push(assign_component_stmt(
            &mut body_builder,
            component,
            source_line(record),
        ));
    }

    let signature = MethodSig::new(
        Ustr::from("<init>"),
        params.iter().map(|param| param.ty.clone()).collect(),
        Ty::Void,
    );

    let generic_signature = components
        .iter()
        .any(|component| component.generic_signature.is_some())
        .then(|| {
            format!(
                "({})V",
                components
                    .iter()
                    .map(|component| super::signature::ty_signature(&component.ty))
                    .collect::<String>()
            )
        });

    Ok(MethodDecl {
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        annotation_default: None,
        id: HirId(1),
        name: Ustr::from("<init>"),
        params,
        signature,
        access_flags,
        source_line: Some(source_line(record)),
        end_line: None,
        generic_signature,
        throws: Vec::new(),
        body: body_builder.body,
        root_block: Some(Block { stmts }),
        constructor_call: None,
    })
}

fn compact_constructor_stmts(
    body: Option<&JavaSyntaxNode>,
    body_builder: &mut BodyBuilder,
) -> LowerResult<Vec<StmtId>> {
    let Some(constructor) = body
        .into_iter()
        .flat_map(JavaSyntaxNode::children)
        .find(|child| {
            child.kind() == JavaSyntaxKind::ConstructorDecl
                && child
                    .children()
                    .all(|node| node.kind() != JavaSyntaxKind::FormalParamList)
        })
    else {
        return Ok(Vec::new());
    };
    let Some(block) = constructor
        .descendants()
        .find(|node| node.kind() == JavaSyntaxKind::Block)
    else {
        return Ok(Vec::new());
    };
    Ok(lower_block(&block, body_builder)?.stmts)
}

fn assign_component_stmt(
    body: &mut BodyBuilder,
    component: &RecordComponentDecl,
    line: u16,
) -> StmtId {
    let this = body.alloc_expr(Expr::This);
    let target = body.alloc_expr(Expr::FieldAccess {
        target: this,
        field: component.name,
    });
    let value = body.alloc_expr(Expr::Ident(component.name));
    let assign = body.alloc_expr(Expr::Assign {
        target,
        op: AssignOp::Plain,
        value,
    });
    body.alloc_stmt_at(Stmt::Expr(assign), line)
}

fn record_object_methods(existing: &[MethodDecl]) -> Vec<MethodDecl> {
    [
        ("equals", vec![Ty::object()], Ty::Boolean),
        ("hashCode", vec![], Ty::Int),
        ("toString", vec![], Ty::string()),
    ]
    .into_iter()
    .enumerate()
    .filter(|(_, (name, params, _))| {
        !existing
            .iter()
            .any(|method| method.name.as_str() == *name && method.signature.params == *params)
    })
    .map(|(index, (name, params, result))| MethodDecl {
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        annotation_default: None,
        id: HirId((existing.len() + index + 1) as u32),
        name: Ustr::from(name),
        params: params
            .iter()
            .enumerate()
            .map(|(index, ty)| ParamDecl {
                metadata_name: None,
                metadata_flags: 0,
                is_final: false,
                annotations: Vec::new(),
                type_annotations: Vec::new(),
                name: if name == "equals" && index == 0 { Ustr::from("o") } else { Ustr::from(&format!("arg{index}")) },
                ty: ty.clone(),
            })
            .collect(),
        signature: MethodSig::new(Ustr::from(name), params, result),
        access_flags: crate::classfile::ACC_PUBLIC | crate::classfile::ACC_FINAL,
        source_line: None,
        end_line: None,
        generic_signature: None,
        throws: Vec::new(),
        body: Body::default(),
        root_block: None,
        constructor_call: None,
    })
    .collect()
}

fn record_accessors(
    components: &[RecordComponentDecl],
    existing_methods: &[MethodDecl],
) -> Vec<MethodDecl> {
    components
        .iter()
        .enumerate()
        .filter(|(_, component)| {
            !existing_methods
                .iter()
                .any(|method| method.name == component.name && method.params.is_empty())
        })
        .map(|(index, component)| record_accessor(component, index as u32 + 2))
        .collect()
}

fn record_accessor(component: &RecordComponentDecl, id: u32) -> MethodDecl {
    let mut body = Body::default();
    let this = body.exprs.alloc(Expr::This);
    let field = body.exprs.alloc(Expr::FieldAccess {
        target: this,
        field: component.name,
    });
    let stmt = body.stmts.alloc(Stmt::Return(Some(field)));
    body.stmt_lines.insert(stmt, 1);

    MethodDecl {
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        annotation_default: None,
        id: HirId(id),
        name: component.name,
        params: Vec::new(),
        signature: MethodSig::new(component.name, Vec::new(), component.ty.clone()),
        access_flags: crate::classfile::ACC_PUBLIC,
        source_line: Some(1),
        end_line: None,
        generic_signature: component.generic_signature.as_ref().map(|sig| format!("(){sig}")),
        throws: Vec::new(),
        body,
        root_block: Some(Block { stmts: vec![stmt] }),
        constructor_call: None,
    }
}

fn needs_generic_signature(ty: &Ty) -> bool {
    match ty {
        Ty::TypeVar(..) | Ty::Applied(..) | Ty::Wildcard(_) | Ty::WildcardSuper(_) => true,
        Ty::Array(inner) => needs_generic_signature(inner),
        Ty::Enclosed(outer, member) => {
            needs_generic_signature(outer) || needs_generic_signature(member)
        }
        _ => false,
    }
}
