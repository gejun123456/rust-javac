use crate::ast::{
    AstNode, ClassDecl, CompilationUnit as AstCompilationUnit, ImportDecl as AstImportDecl,
    TypeDecl as AstTypeDecl,
};
use crate::ast::{JavaSyntaxKind, JavaSyntaxNode};
use crate::call_resolver::ClassCatalog;
use crate::hir::lowering::member::lower_class_members;
use crate::hir::lowering::modifiers::access_flags;
use crate::hir::lowering::signature::{class_signature, lower_type_params};
use crate::hir::lowering::syntax::{qualified_name_text, qualified_name_text_range, source_line};
use crate::hir::lowering::types::TypeResolver;
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::*;
use ustr::Ustr;

pub(super) fn lower_compilation_unit(
    node: &JavaSyntaxNode,
    catalog: &ClassCatalog,
) -> LowerResult<CompilationUnit> {
    let unit = AstCompilationUnit::cast(node.clone()).ok_or(LowerError::ExpectedCompilationUnit)?;
    let package = lower_package(&unit)?;
    if let Some(package) = &package {
        let mut prefix = String::new();
        for segment in package.name.as_str().split('.') {
            if !prefix.is_empty() { prefix.push('/'); }
            prefix.push_str(segment);
            // A type in the unnamed package is not visible from a named
            // package and therefore cannot prevent a top-level package name.
            if prefix.contains('/') && catalog.contains_internal_class(&prefix) {
                return Err(LowerError::Semantic {
                    message: format!("package {} clashes with a class of the same name", prefix.replace('/', ".")),
                    line: source_line(node), range: None,
                });
            }
        }
    }
    let imports = lower_imports(&unit)?;
    // Imports belong to the compilation unit, including files with no types.
    let package_context = package
        .as_ref()
        .map(|package| format!("{}/package-info", package.name.as_str().replace('.', "/")))
        .unwrap_or_default();
    let import_resolver = TypeResolver::for_class(package.as_ref(), &imports, &package_context, catalog)?;
    import_resolver.validate_static_imports()?;
    let package_annotations = lower_package_annotations(node, package.as_ref(), &imports, catalog)?;
    let mut type_decls = lower_top_level_types(node, package.as_ref(), &imports, catalog)?;
    crate::hir::sealed::infer_permitted_subclasses(&mut type_decls);
    import_resolver.validate_top_level_import_conflicts(&type_decls)?;

    Ok(CompilationUnit {
        package,
        package_annotations,
        imports,
        type_decls,
    })
}

fn lower_package_annotations(
    root: &JavaSyntaxNode,
    package: Option<&Package>,
    imports: &[Import],
    catalog: &ClassCatalog,
) -> LowerResult<Vec<AnnotationUse>> {
    let mut prev_modifiers = None;
    for child in root.children() {
        if child.kind() == JavaSyntaxKind::ModifierList {
            prev_modifiers = Some(child);
            continue;
        }
        if child.kind() == JavaSyntaxKind::PackageDecl {
            if let Some(modifiers) = prev_modifiers {
                let package_context = package
                    .map(|package| format!("{}/package-info", package.name.as_str().replace('.', "/")))
                    .unwrap_or_default();
                let resolver = TypeResolver::for_class(package, imports, &package_context, catalog)?;
                return crate::hir::lowering::annotation::lower_annotation_uses(
                    Some(&modifiers),
                    package,
                    &resolver,
                );
            }
            break;
        }
        prev_modifiers = None;
    }
    Ok(Vec::new())
}

fn lower_package(unit: &AstCompilationUnit) -> LowerResult<Option<Package>> {
    unit.package()
        .map(|package| {
            let name = qualified_name_text(package.syntax())?;
            Ok(Package {
                name: Ustr::from(&name),
            })
        })
        .transpose()
}

fn lower_imports(unit: &AstCompilationUnit) -> LowerResult<Vec<Import>> {
    unit.imports().map(lower_import).collect()
}

fn lower_import(import: AstImportDecl) -> LowerResult<Import> {
    let (path, range) = qualified_name_text_range(import.syntax())?;
    Ok(Import {
        path: Ustr::from(&path),
        is_static: import.is_static(),
        is_wildcard: import.is_wildcard(),
        source_line: Some(source_line(import.syntax())),
        source_range: Some(range),
    })
}

fn lower_top_level_types(
    node: &JavaSyntaxNode,
    package: Option<&Package>,
    imports: &[Import],
    catalog: &ClassCatalog,
) -> LowerResult<Vec<TypeDecl>> {
    let mut pending_flags = 0;
    let mut pending_modifiers = None;
    let mut type_decls = Vec::new();
    for child in node.children() {
        match child.kind() {
            JavaSyntaxKind::ModifierList => {
                pending_flags = access_flags(&child);
                pending_modifiers = Some(child);
            }
            JavaSyntaxKind::ClassDecl
            | JavaSyntaxKind::InterfaceDecl
            | JavaSyntaxKind::EnumDecl
            | JavaSyntaxKind::RecordDecl
            | JavaSyntaxKind::AnnotationDecl => {
                let decl =
                    AstTypeDecl::cast(child).ok_or(LowerError::UnsupportedTypeDeclaration)?;
                type_decls.push(lower_type_decl(
                    decl,
                    pending_flags,
                    pending_modifiers.as_ref(),
                    package,
                    imports,
                    catalog,
                    None,
                )?);
                pending_flags = 0;
                pending_modifiers = None;
            }
            _ => {}
        }
    }

    Ok(type_decls)
}

fn lower_type_decl(
    decl: AstTypeDecl,
    access_flags: u16,
    modifiers: Option<&JavaSyntaxNode>,
    package: Option<&Package>,
    imports: &[Import],
    catalog: &ClassCatalog,
    owner: Option<&str>,
) -> LowerResult<TypeDecl> {
    lower_type_decl_with_parent(
        decl,
        access_flags,
        modifiers,
        package,
        imports,
        catalog,
        owner,
        None,
    )
}

fn lower_type_decl_with_parent(
    decl: AstTypeDecl,
    access_flags: u16,
    modifiers: Option<&JavaSyntaxNode>,
    package: Option<&Package>,
    imports: &[Import],
    catalog: &ClassCatalog,
    owner: Option<&str>,
    parent_resolver: Option<(&TypeResolver, bool)>,
) -> LowerResult<TypeDecl> {
    let adjacent_modifiers = declaration_modifiers(decl.syntax());
    let modifiers = modifiers.or(adjacent_modifiers.as_ref());
    if !matches!(&decl, AstTypeDecl::Class(_) | AstTypeDecl::Interface(_))
        && (has_modifier(modifiers, JavaSyntaxKind::SealedKw) || has_modifier(modifiers, JavaSyntaxKind::NonSealedKw))
    {
        return Err(LowerError::Semantic { message: "sealed and non-sealed modifiers require a class or interface declaration".to_owned(), line: source_line(decl.syntax()), range: None });
    }
    match decl {
        AstTypeDecl::Class(class) => lower_class_decl(
            class,
            access_flags,
            modifiers,
            package,
            imports,
            catalog,
            owner,
            parent_resolver,
        ),
        AstTypeDecl::Record(record) => crate::hir::lowering::record::lower_record_decl(
            record,
            access_flags,
            modifiers,
            package,
            imports,
            catalog,
            owner,
            parent_resolver.map(|(parent, _)| parent),
        ),
        AstTypeDecl::Enum(enum_decl) => crate::hir::lowering::enum_decl::lower_enum_decl(
            enum_decl,
            access_flags,
            modifiers,
            package,
            imports,
            catalog,
            owner,
            parent_resolver.map(|(parent, _)| parent),
        ),
        AstTypeDecl::Annotation(annotation) => {
            crate::hir::lowering::annotation::lower_annotation_decl(
                annotation,
                access_flags,
                modifiers,
                package,
                imports,
                catalog,
                owner,
            )
        }
        AstTypeDecl::Interface(interface) => {
            let name = interface.name().ok_or(LowerError::MissingClassName)?;
            let internal_name = owner
                .map(str::to_owned)
                .unwrap_or_else(|| internal_class_name(package, name.text()));
            let mut resolver = TypeResolver::for_class(package, imports, &internal_name, catalog)?;
            if let Some((parent, inherit_vars)) = parent_resolver {
                resolver.with_enclosing_context(parent, inherit_vars);
            }
            let annotations = crate::hir::lowering::annotation::lower_annotation_uses(
                modifiers, package, &resolver.declaration_annotation_scope(),
            )?;
            let type_params = lower_type_params(interface.syntax(), &resolver)?;
            resolver
                .catalog
                .insert_class_type_parameters(&internal_name, type_params.clone());
            let resolver = resolver.with_type_parameters(&type_params);
            let generic_signature = class_signature(interface.syntax(), &type_params, &resolver)?;
            let interfaces =
                parent_types(interface.syntax(), JavaSyntaxKind::ExtendsClause, &resolver)?;
            let members = interface
                .body()
                .map(|body| {
                    crate::hir::lowering::member::lower_members(
                        body.syntax(),
                        &type_params,
                        &resolver,
                        Some(Ustr::from(&internal_name)),
                        crate::hir::lowering::member::MemberOptions {
                            default_field_flags: crate::classfile::ACC_PUBLIC
                                | crate::classfile::ACC_STATIC
                                | crate::classfile::ACC_FINAL,
                            default_method_flags: crate::classfile::ACC_PUBLIC,
                            allow_default_methods: true,
                            ..Default::default()
                        },
                    )
                })
                .transpose()?
                .unwrap_or_default();
            let mut methods = members.methods;
            for method in &mut methods {
                if method.root_block.is_none() {
                    method.access_flags |= crate::classfile::ACC_ABSTRACT;
                }
            }
            Ok(TypeDecl {
                id: HirId(0),
                source_line: Some(source_line(interface.syntax())),
                name: Ustr::from(&internal_name),
                kind: TypeDeclKind::Interface,
                access_flags: access_flags
                    | crate::classfile::ACC_INTERFACE
                    | crate::classfile::ACC_ABSTRACT,
                super_class: None,
                interfaces,
                type_params,
                generic_signature,
                fields: members.fields,
                initializers: members.initializers,
                methods,
                inner_types: members.inner_types,
                anonymous: None,
                record_components: Vec::new(),
        permitted_subclasses: lower_sealed_types(interface.syntax(), modifiers, &resolver)?,
        non_sealed: has_modifier(modifiers, JavaSyntaxKind::NonSealedKw),
                annotations,
                scoped_annotation_groups:
                    crate::hir::lowering::annotation::collect_scoped_annotation_groups(
                        interface.syntax(),
                        &resolver,
                    )?,
            })
        }
    }
}

fn lower_class_decl(
    class: ClassDecl,
    access_flags: u16,
    modifiers: Option<&JavaSyntaxNode>,
    package: Option<&Package>,
    imports: &[Import],
    catalog: &ClassCatalog,
    owner: Option<&str>,
    parent_resolver: Option<(&TypeResolver, bool)>,
) -> LowerResult<TypeDecl> {
    let name = class.name().ok_or(LowerError::MissingClassName)?;
    let internal_name = owner
        .map(str::to_owned)
        .unwrap_or_else(|| internal_class_name(package, name.text()));
    let mut resolver = TypeResolver::for_class(package, imports, &internal_name, catalog)?;
    if let Some((parent, inherit_vars)) = parent_resolver {
        resolver.with_enclosing_context(parent, inherit_vars);
    }
    let annotations =
        crate::hir::lowering::annotation::lower_annotation_uses(modifiers, package, &resolver.declaration_annotation_scope())?;
    let type_params = lower_type_params(class.syntax(), &resolver)?;
    resolver
        .catalog
        .insert_class_type_parameters(&internal_name, type_params.clone());
    let mut resolver = resolver.with_type_parameters(&type_params);
    let super_class = parent_types(class.syntax(), JavaSyntaxKind::ExtendsClause, &resolver)?
        .into_iter()
        .next();
    let interfaces = parent_types(class.syntax(), JavaSyntaxKind::ImplementsClause, &resolver)?;
    if let Some(parent) = &super_class {
        resolver.set_super_class(parent);
    }
    let generic_signature = class_signature(class.syntax(), &type_params, &resolver)?;
    let members = class
        .body()
        .map(|body| {
            lower_class_members(
                body,
                &type_params,
                &resolver,
                resolver
                    .lexical_static_owner
                    .or(Some(Ustr::from(&internal_name))),
            )
        })
        .transpose()?
        .unwrap_or_default();

    Ok(TypeDecl {
        id: HirId(0),
        source_line: Some(source_line(class.syntax())),
        name: Ustr::from(&internal_name),
        kind: TypeDeclKind::Class,
        access_flags,
        super_class,
        interfaces,
        type_params,
        generic_signature,
        fields: members.fields,
        initializers: members.initializers,
        methods: members.methods,
        inner_types: members.inner_types,
        anonymous: None,
        record_components: Vec::new(),
        permitted_subclasses: lower_sealed_types(class.syntax(), modifiers, &resolver)?,
        non_sealed: has_modifier(modifiers, JavaSyntaxKind::NonSealedKw),
        annotations,
        scoped_annotation_groups:
            crate::hir::lowering::annotation::collect_scoped_annotation_groups(
                class.syntax(),
                &resolver,
            )?,
    })
}

pub(super) fn lower_nested_type(
    node: JavaSyntaxNode,
    flags: u16,
    resolver: &TypeResolver,
    annotations: Vec<AnnotationUse>,
) -> LowerResult<TypeDecl> {
    let name = node
        .children_with_tokens()
        .filter_map(|n| n.into_token())
        .find(|t| t.kind() == JavaSyntaxKind::Ident)
        .ok_or(LowerError::MissingClassName)?;
    let enclosing = resolver
        .current_class_name()
        .ok_or(LowerError::MissingClassName)?;
    if has_enclosing_simple_name(enclosing, name.text()) {
        return Err(LowerError::Semantic {
            message: format!(
                "class {} is already defined in enclosing scope",
                name.text()
            ),
            line: source_line(&node),
            range: Some(name.text_range()),
        });
    }
    let owner = format!("{}${}", enclosing, name.text());
    // Every member type of an interface (including an annotation interface)
    // is public and static, irrespective of its own declaration kind.
    let flags = if resolver.catalog.is_interface(enclosing) {
        if flags & (crate::classfile::ACC_PRIVATE | crate::classfile::ACC_PROTECTED) != 0 {
            return Err(LowerError::Semantic {
                message: "modifier private or protected not allowed on an interface member type".to_owned(),
                line: source_line(&node), range: Some(node.text_range()),
            });
        }
        flags | crate::classfile::ACC_PUBLIC | crate::classfile::ACC_STATIC
    } else { flags };
    resolver.catalog.clone().insert_internal_class(&owner);
    let inherit_type_vars = (flags & crate::classfile::ACC_STATIC) == 0
        && node.kind() == JavaSyntaxKind::ClassDecl && !resolver.catalog.is_interface(enclosing);
    let captures_outer = inherit_type_vars
        && node.kind() == JavaSyntaxKind::ClassDecl
        && !resolver.catalog.is_interface(enclosing);
    if captures_outer {
        resolver
            .catalog
            .set_enclosing_instance(&owner, resolver.current_class_ty());
    }
    let mut decl = lower_type_decl_with_parent(
        AstTypeDecl::cast(node).ok_or(LowerError::UnsupportedTypeDeclaration)?,
        flags,
        None,
        resolver.package.as_ref(),
        &resolver.imports,
        &resolver.catalog,
        Some(&owner),
        Some((resolver, inherit_type_vars)),
    )?;
    decl.annotations = annotations;
    if captures_outer {
        let outer = OuterThisInfo {
            field_name: Ustr::from("this$0"),
            ty: resolver.current_class_ty(),
        };
        decl.fields.push(FieldDecl {
            annotations: vec![],
            id: HirId(0),
            name: outer.field_name,
            ty: outer.ty.clone(),
            access_flags: crate::classfile::ACC_FINAL | crate::classfile::ACC_SYNTHETIC,
            generic_signature: None,
            body: Body::default(),
            initializer: None,
        });
        if !decl.methods.iter().any(|m| m.name == "<init>") {
            decl.methods
                .push(crate::hir::lowering::anonymous::anonymous_constructor(
                    vec![],
                    SuperConstructorCall {
                        owner: decl
                            .super_class
                            .clone()
                            .unwrap_or_else(crate::ty::Ty::object),
                        params: vec![],
                        arg_offset: 1,
                    },
                ));
        }
        for method in &mut decl.methods {
            if method.name == "<init>" {
                method.params.insert(
                    0,
                    ParamDecl {
                        metadata_name: None,
                        metadata_flags: 0,
                        is_final: false,
                        annotations: vec![],
                        type_annotations: vec![],
                        name: outer.field_name,
                        ty: outer.ty.clone(),
                    },
                );
                method.signature.params = method.params.iter().map(|p| p.ty.clone()).collect();
            }
        }
        decl.anonymous = Some(AnonymousClassInfo {
            uses_diamond: false,
            is_member: true,
            local_name: Some(Ustr::from(name.text())),
            enclosing_class: Ustr::from(enclosing),
            enclosing_method: None,
            super_constructor: SuperConstructorCall {
                owner: decl
                    .super_class
                    .clone()
                    .unwrap_or_else(crate::ty::Ty::object),
                params: vec![],
                arg_offset: 0,
            },
            outer_this: Some(outer.clone()),
            enclosing_static_owner: Some(Ustr::from(enclosing)),
            outer_fields: vec![],
            captured_locals: vec![],
        });
        resolver.catalog.insert_local_class(AnonymousObject {
            uses_diamond: false,
        super_enclosing_instance: None,
            class_name: decl.name,
            constructor_params: vec![],
            captures_enclosing_this: true, enclosing_this_is_capture: false,
            captured_locals: vec![],
            is_local: true,
            enclosing_this_ty: Some(outer.ty),
            enclosing_instance: None,
        });
    }
    let catalog = &resolver.catalog;
    catalog.replace_declared_members(
        &owner,
        decl.fields.iter().map(|field| {
            (
                field.name.as_str(),
                field.ty.descriptor(),
                field.ty.clone(),
                field.access_flags,
            )
        }),
        decl.methods.iter().map(|method| {
            (
                &method.signature,
                method.access_flags,
                decl.kind == TypeDeclKind::Interface,
            )
        }),
    );
    Ok(decl)
}

pub(super) fn lower_local_type(
    node: JavaSyntaxNode,
    flags: u16,
    body: &mut crate::hir::lowering::expr::BodyBuilder,
) -> LowerResult<TypeDecl> {
    let flags = flags | declaration_modifiers(&node).as_ref().map_or(0, access_flags);
    let counter = &body.anonymous_counter;
    let visible_locals = body.visible_locals();
    let visible_constants = body.visible_constants();
    let resolver = &mut body.type_resolver;
    let name = node
        .children_with_tokens()
        .filter_map(|n| n.into_token())
        .find(|t| t.kind() == JavaSyntaxKind::Ident)
        .ok_or(LowerError::MissingClassName)?;
    let outer = resolver
        .current_class_name()
        .ok_or(LowerError::MissingClassName)?
        .to_string();
    if has_enclosing_simple_name(&outer, name.text()) {
        return Err(LowerError::Semantic {
            message: format!(
                "class {} is already defined in enclosing scope",
                name.text()
            ),
            line: source_line(&node),
            range: Some(name.text_range()),
        });
    }
    let next = {
        let mut counters = counter.borrow_mut();
        let next = counters.entry(name.text().to_owned()).or_default();
        *next += 1;
        *next
    };
    let owner = format!("{outer}${next}{}", name.text());
    if body.can_capture_this && node.kind() == JavaSyntaxKind::ClassDecl {
        resolver
            .catalog
            .set_enclosing_instance(&owner, resolver.current_class_ty());
    }
    resolver.register_local_type(name.text(), &owner);
    resolver.register_scoped_type(&node, &owner);
    let mut parent = resolver.clone();
    parent.lexical_locals.extend(visible_locals);
    parent.lexical_constants = visible_constants;
    parent.lexical_fields = body.outer_fields.clone();
    parent.lexical_static_owner = body.enclosing_static_owner;
    let inherit_type_vars = node.kind() == JavaSyntaxKind::ClassDecl;
    let mut decl = lower_type_decl_with_parent(
        AstTypeDecl::cast(node).ok_or(LowerError::UnsupportedTypeDeclaration)?,
        flags,
        None,
        resolver.package.as_ref(),
        &resolver.imports,
        &resolver.catalog,
        Some(&owner),
        Some((&parent, inherit_type_vars)),
    )?;
    if decl.kind != TypeDeclKind::Class {
        decl.access_flags |= crate::classfile::ACC_STATIC;
        decl.anonymous = Some(AnonymousClassInfo {
            uses_diamond: false,
            is_member: false,
            local_name: Some(Ustr::from(name.text())),
            enclosing_class: Ustr::from(&outer),
            enclosing_method: body.enclosing_method.clone(),
            super_constructor: SuperConstructorCall {
                owner: decl
                    .super_class
                    .clone()
                    .unwrap_or_else(crate::ty::Ty::object),
                params: vec![],
                arg_offset: 0,
            },
            outer_this: None,
            enclosing_static_owner: body.enclosing_static_owner,
            outer_fields: vec![],
            captured_locals: vec![],
        });
        let catalog = &mut body.type_resolver.catalog;
        catalog.set_class_access_flags(&owner, decl.access_flags);
        if let Some(parent) = &decl.super_class {
            catalog.insert_parent_type(&owner, parent.clone());
        }
        for interface in &decl.interfaces {
            catalog.insert_parent_type(&owner, interface.clone());
        }
        catalog.replace_declared_members(
            &owner,
            decl.fields.iter().map(|field| {
                (
                    field.name.as_str(),
                    field.ty.descriptor(),
                    field.ty.clone(),
                    field.access_flags,
                )
            }),
            decl.methods.iter().map(|method| {
                (
                    &method.signature,
                    method.access_flags,
                    decl.kind == TypeDeclKind::Interface,
                )
            }),
        );
        return Ok(decl);
    }
    let mut candidates = parent.lexical_locals.clone();
    for field in &decl.fields {
        candidates.remove(&field.name);
    }
    candidates.retain(|name, _| !parent.lexical_constants.contains_key(name));
    let mut used = std::collections::HashMap::new();
    fn collect(
        decl: &TypeDecl,
        resolver: &TypeResolver,
        candidates: &std::collections::HashMap<Ustr, crate::ty::Ty>,
        used: &mut std::collections::HashMap<Ustr, crate::ty::Ty>,
    ) {
        use crate::hir::lowering::expr::BodyBuilder;
        let mut candidates = candidates.clone();
        for field in &decl.fields {
            candidates.remove(&field.name);
        }
        let mut scan = |body: &Body, lambda: LambdaBody, params: Vec<LambdaParam>| {
            let mut builder = BodyBuilder::new(resolver.clone());
            builder.body = body.clone();
            let (captures, _) = builder.collect_lambda_captures(&lambda, &params, &candidates);
            for cap in captures {
                used.insert(cap.name, cap.ty);
            }
        };
        for field in &decl.fields {
            if let Some(expr) = field.initializer {
                scan(&field.body, LambdaBody::Expr(expr), vec![]);
            }
        }
        for init in &decl.initializers {
            scan(&init.body, LambdaBody::Block(init.block.clone()), vec![]);
        }
        for method in &decl.methods {
            if let Some(block) = &method.root_block {
                scan(
                    &method.body,
                    LambdaBody::Block(block.clone()),
                    method
                        .params
                        .iter()
                        .map(|p| LambdaParam {
                            is_final: p.is_final,
                            name: p.name,
                            ty: Some(p.ty.clone()),
                            explicit_ty: true,
                        })
                        .collect(),
                );
            }
        }
        for inner in &decl.inner_types {
            collect(inner, resolver, &candidates, used);
        }
    }
    collect(&decl, &parent, &candidates, &mut used);
    if let Some(super_info) = decl
        .super_class
        .as_ref()
        .and_then(|ty| parent.catalog.local_class(&ty.internal_name()))
    {
        for cap in super_info.captured_locals {
            used.insert(cap.source_name.unwrap_or(cap.name), cap.ty);
        }
    }
    let mut used = used.into_iter().collect::<Vec<_>>();
    used.sort_by_key(|(name, _)| name.to_string());
    for (source_name, ty) in &used {
        let generated = format!("val${source_name}");
        if decl.fields.iter().any(|field| field.name.as_str() == generated
            && field.ty.erasure().descriptor() == ty.erasure().descriptor()) {
            return Err(LowerError::Semantic {
                message: format!("cannot generate class {}: synthetic name conflict: {generated}", name.text()),
                line: crate::hir::lowering::syntax::token_source_line(&name),
                range: Some(name.text_range()),
            });
        }
    }
    let mut field_names = decl.fields.iter().map(|field| field.name.to_string())
        .collect::<std::collections::HashSet<_>>();
    let mut captures = used
        .into_iter()
        .map(|(name, ty)| {
            let mut field_name = format!("val${name}");
            while !field_names.insert(field_name.clone()) { field_name.push('$'); }
            CapturedField {
                name: Ustr::from(&field_name),
                source_name: Some(name),
                ty,
                access_flags: crate::classfile::ACC_FINAL | crate::classfile::ACC_SYNTHETIC,
            }
        })
        .collect::<Vec<_>>();
    captures.sort_by_key(|cap| cap.name.to_string());
    let outer_this = body.can_capture_this.then(|| OuterThisInfo {
        field_name: Ustr::from("this$0"),
        ty: body.type_resolver.current_class_ty(),
    });
    let mut hidden = Vec::new();
    if let Some(outer) = &outer_this {
        hidden.push((outer.field_name, outer.ty.clone()));
    }
    hidden.extend(captures.iter().map(|cap| (cap.name, cap.ty.clone())));
    for (name, ty) in hidden {
        decl.fields.push(FieldDecl {
            annotations: vec![],
            id: HirId(0),
            name,
            ty,
            access_flags: crate::classfile::ACC_FINAL | crate::classfile::ACC_SYNTHETIC,
            generic_signature: None,
            body: Body::default(),
            initializer: None,
        });
    }
    if !decl.methods.iter().any(|m| m.name == "<init>") {
        decl.methods
            .push(crate::hir::lowering::anonymous::anonymous_constructor(
                vec![],
                SuperConstructorCall {
                    owner: decl
                        .super_class
                        .clone()
                        .unwrap_or_else(crate::ty::Ty::object),
                    params: vec![],
                    arg_offset: usize::from(outer_this.is_some()),
                },
            ));
    }
    for method in &mut decl.methods {
        if method.name != "<init>" {
            continue;
        }
        if let Some(outer) = &outer_this {
            method.params.insert(
                0,
                ParamDecl {
                    metadata_name: None,
                    metadata_flags: 0,
                    is_final: false,
                    annotations: vec![],
                    type_annotations: vec![],
                    name: outer.field_name,
                    ty: outer.ty.clone(),
                },
            );
        }
        method.params.extend(captures.iter().map(|cap| ParamDecl {
            metadata_name: None,
            metadata_flags: 0,
            is_final: false,
            annotations: vec![],
            type_annotations: vec![],
            name: cap.name,
            ty: cap.ty.clone(),
        }));
        method.signature.params = method.params.iter().map(|p| p.ty.clone()).collect();
    }
    decl.anonymous = Some(AnonymousClassInfo {
        uses_diamond: false,
        is_member: false,
        local_name: Some(Ustr::from(name.text())),
        enclosing_class: Ustr::from(&outer),
        enclosing_method: body.enclosing_method.clone(),
        super_constructor: SuperConstructorCall {
            owner: decl
                .super_class
                .clone()
                .unwrap_or_else(crate::ty::Ty::object),
            params: vec![],
            arg_offset: 0,
        },
        outer_this: outer_this.clone(),
        enclosing_static_owner: body.enclosing_static_owner,
        outer_fields: body.outer_fields.clone(),
        captured_locals: captures.clone(),
    });
    let mut catalog = body.type_resolver.catalog.clone();
    // Replace source-only signatures with their final hidden-parameter
    // layouts; otherwise stripping the outer parameter can turn an earlier
    // two-argument constructor into a spurious one-argument overload.
    catalog.insert_internal_class(&owner);
    catalog.replace_declared_members(
        &owner,
        decl.fields.iter().map(|field| {
            (
                field.name.as_str(),
                field.ty.descriptor(),
                field.ty.clone(),
                field.access_flags,
            )
        }),
        decl.methods
            .iter()
            .map(|method| (&method.signature, method.access_flags, false)),
    );
    catalog.insert_local_class(AnonymousObject {
        uses_diamond: false,
        super_enclosing_instance: None,
        enclosing_instance: None,
        class_name: decl.name,
        constructor_params: vec![],
        captures_enclosing_this: outer_this.is_some(), enclosing_this_is_capture: false,
        captured_locals: captures,
        is_local: true,
        enclosing_this_ty: outer_this.map(|outer| outer.ty),
    });
    refresh_class_captures(&mut decl, &parent);
    Ok(decl)
}

fn has_enclosing_simple_name(enclosing_internal: &str, simple_name: &str) -> bool {
    let class_part = enclosing_internal
        .rsplit('/')
        .next()
        .unwrap_or(enclosing_internal);
    class_part.split('$').any(|segment| {
        let stripped = segment.trim_start_matches(|c: char| c.is_ascii_digit());
        !stripped.is_empty() && stripped == simple_name
    })
}

pub(super) fn parent_types(
    node: &JavaSyntaxNode,
    kind: JavaSyntaxKind,
    resolver: &TypeResolver,
) -> LowerResult<Vec<crate::ty::Ty>> {
    let header_resolver;
    let resolver = if matches!(kind, JavaSyntaxKind::ExtendsClause | JavaSyntaxKind::ImplementsClause) {
        header_resolver = resolver.class_base_scope();
        &header_resolver
    } else { resolver };
    node.children()
        .filter(|n| n.kind() == kind)
        .flat_map(|n| {
            n.children()
                .filter(|child| child.kind() == JavaSyntaxKind::Type)
                .collect::<Vec<_>>()
        })
        .map(|ty| {
            if matches!(kind, JavaSyntaxKind::ExtendsClause | JavaSyntaxKind::ImplementsClause) {
                resolver.register_supertype_qualifiers(&ty);
            }
            crate::hir::lowering::types::lower_type(&ty, resolver)
        })
        .collect()
}

pub(super) fn internal_class_name(package: Option<&Package>, simple_name: &str) -> String {
    match package {
        Some(package) => format!(
            "{}/{}",
            package.name.as_str().replace('.', "/"),
            simple_name
        ),
        None => simple_name.to_string(),
    }
}

pub(super) fn refresh_class_captures(decl: &mut TypeDecl, resolver: &TypeResolver) {
    fn refresh_body(
        body: &mut Body,
        resolver: &TypeResolver,
        can_capture_this: bool,
        constructor_outer: Option<crate::ty::Ty>,
    ) {
        // Only allocations and lambdas have captures to revisit. In particular
        // don't clone an entire resolver for empty bodies or simple accessors.
        if !body.exprs.iter().any(|(_, expr)| matches!(expr, Expr::NewObject { .. } | Expr::Lambda { .. })) {
            return;
        }
        let mut builder = crate::hir::lowering::expr::BodyBuilder::new(resolver.clone());
        builder.can_capture_this = can_capture_this;
        if let Some(ty) = constructor_outer {
            builder.define_local(Ustr::from("this$0"), ty);
        }
        builder.body = std::mem::take(body);
        let ids = builder
            .body
            .exprs
            .iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        for id in &ids {
            if let Expr::NewObject {
                class, anonymous, ..
            } = &builder.body.exprs[*id]
            {
                let anonymous = anonymous.clone();
                let info = if anonymous.as_ref().is_none_or(|info| info.is_local) {
                    resolver
                        .catalog
                        .local_class(&class.internal_name())
                        .map(|mut info| {
                            info.enclosing_instance =
                                anonymous.as_ref().and_then(|old| old.enclosing_instance);
                            info.super_enclosing_instance = anonymous.as_ref().and_then(|old| old.super_enclosing_instance);
                            info
                        })
                        .or(anonymous)
                } else {
                    anonymous
                };
                let mut info = info;
                if let Some(info) = &mut info
                    && info.is_local
                    && info.captures_enclosing_this
                    && info.enclosing_instance.is_none()
                    && let Some(ty) = &info.enclosing_this_ty
                {
                    info.enclosing_instance =
                        Some(builder.body.exprs.alloc(if resolver.is_source_local_type(info.class_name.as_str()) {
                            Expr::QualifiedThis(ty.clone())
                        } else { Expr::EnclosingThis(ty.clone()) }));
                }
                if let Expr::NewObject { anonymous, .. } = &mut builder.body.exprs[*id] {
                    *anonymous = info;
                }
            }
        }
        for id in ids {
            if let Expr::Lambda {
                params,
                body,
                captured_locals,
                captures_this: _,
                ..
            } = &builder.body.exprs[id]
            {
                let locals = captured_locals
                    .iter()
                    .map(|cap| (cap.name, cap.ty.clone()))
                    .collect();
                let (captures, this) = builder.collect_lambda_captures(body, params, &locals);
                let this = this;
                if let Expr::Lambda {
                    captured_locals,
                    captures_this,
                    ..
                } = &mut builder.body.exprs[id]
                {
                    *captured_locals = captures;
                    *captures_this = this;
                }
            }
        }
        *body = builder.body;
    }
    let resolver = resolver.for_anonymous_class(
        decl.name.as_str(),
        &decl
            .super_class
            .as_ref()
            .map(|ty| ty.internal_name())
            .unwrap_or_else(|| "java/lang/Object".into()),
    );
    let mut resolver = resolver;
    if let Some(info) = &decl.anonymous {
        resolver.lexical_locals.extend(
            info.captured_locals
                .iter()
                .map(|cap| (cap.source_name.unwrap_or(cap.name), cap.ty.clone())),
        );
    }
    for field in &mut decl.fields {
        refresh_body(
            &mut field.body,
            &resolver,
            field.access_flags & crate::classfile::ACC_STATIC == 0,
            None,
        );
    }
    for method in &mut decl.methods {
        refresh_body(
            &mut method.body,
            &resolver,
            method.access_flags & crate::classfile::ACC_STATIC == 0,
            (method.name == "<init>")
                .then(|| resolver.catalog.enclosing_instance(decl.name.as_str()))
                .flatten(),
        );
    }
    for init in &mut decl.initializers {
        refresh_body(&mut init.body, &resolver, !init.is_static, None);
    }
    for inner in &mut decl.inner_types {
        refresh_class_captures(std::sync::Arc::make_mut(inner), &resolver);
    }
}

fn has_modifier(modifiers: Option<&JavaSyntaxNode>, kind: JavaSyntaxKind) -> bool {
    modifiers.is_some_and(|node| node.descendants_with_tokens().filter_map(|element| element.into_token()).any(|token| token.kind() == kind))
}

fn lower_sealed_types(node: &JavaSyntaxNode, modifiers: Option<&JavaSyntaxNode>, resolver: &TypeResolver) -> LowerResult<Option<Vec<crate::ty::Ty>>> {
    let sealed = has_modifier(modifiers, JavaSyntaxKind::SealedKw);
    if !sealed && node.children().any(|child| child.kind() == JavaSyntaxKind::PermitsClause) {
        return Err(LowerError::Semantic { message: "permits clause requires a sealed declaration".to_owned(), line: source_line(node), range: None });
    }
    if sealed { Ok(Some(parent_types(node, JavaSyntaxKind::PermitsClause, resolver)?)) } else { Ok(None) }
}

fn declaration_modifiers(node: &JavaSyntaxNode) -> Option<JavaSyntaxNode> {
    let mut previous = node.prev_sibling();
    while let Some(modifiers) = previous {
        if modifiers.kind() != JavaSyntaxKind::ModifierList { break; }
        if modifiers.descendants_with_tokens().filter_map(|element| element.into_token()).any(|token| !matches!(token.kind(), JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment)) {
            return Some(modifiers);
        }
        previous = modifiers.prev_sibling();
    }
    None
}
