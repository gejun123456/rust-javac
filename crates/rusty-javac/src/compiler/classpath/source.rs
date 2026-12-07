use crate::ast::{
    AstNode, CompilationUnit as AstCompilationUnit, FieldDecl as AstFieldDecl,
    MethodDecl as AstMethodDecl,
};
use crate::ast::{JavaSyntaxKind, JavaSyntaxNode};
use crate::call_resolver::ClassCatalog;
use crate::parser::Parse;
use crate::ty::{MethodSig, Ty};
use std::collections::HashMap;
use ustr::Ustr;

const ACC_PUBLIC: u16 = 0x0001;
const ACC_PRIVATE: u16 = 0x0002;
const ACC_PROTECTED: u16 = 0x0004;
const ACC_STATIC: u16 = 0x0008;
const ACC_FINAL: u16 = 0x0010;
const ACC_VARARGS: u16 = 0x0080;
const ACC_ABSTRACT: u16 = 0x0400;

pub(crate) struct JavaSource {
    pub label: String,
    pub source: String,
    pub parse: Parse,
    pub is_primary: bool,
}

impl JavaSource {
    pub(crate) fn parse_new(label: String, source: String, is_primary: bool) -> Self {
        let parse = crate::parser::Parser::parse(&source);
        Self {
            label,
            source,
            parse,
            is_primary,
        }
    }
}

pub(super) fn type_names(parse: &Parse) -> Vec<String> {
    let root = JavaSyntaxNode::new_root(parse.green_node.clone());
    let package = package_name_from_root(&root);
    let mut names = Vec::new();
    collect_type_names(&root, package.as_deref(), None, &mut names);
    names
}

fn collect_type_names(
    node: &JavaSyntaxNode,
    package: Option<&str>,
    enclosing: Option<&str>,
    names: &mut Vec<String>,
) {
    for child in node.children() {
        if !is_type_declaration(child.kind()) {
            continue;
        }
        let Some(name) = first_ident_text(&child) else {
            continue;
        };
        let owner = enclosing
            .map(|outer| format!("{outer}${name}"))
            .unwrap_or_else(|| internal_name(package, &name));
        names.push(owner.clone());
        for body in child.children().filter(|n| {
            matches!(
                n.kind(),
                JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody
            )
        }) {
            collect_type_names(&body, package, Some(&owner), names);
        }
    }
}

fn is_type_declaration(kind: JavaSyntaxKind) -> bool {
    matches!(
        kind,
        JavaSyntaxKind::ClassDecl
            | JavaSyntaxKind::InterfaceDecl
            | JavaSyntaxKind::EnumDecl
            | JavaSyntaxKind::RecordDecl
            | JavaSyntaxKind::AnnotationDecl
    )
}

pub(super) fn register_members(
    catalog: &mut ClassCatalog,
    errors: &mut Vec<String>,
    sources: &[JavaSource],
) {
    let refs: Vec<&JavaSource> = sources.iter().collect();
    register_members_refs(catalog, errors, &refs);
}

pub(super) fn register_members_refs(
    catalog: &mut ClassCatalog,
    errors: &mut Vec<String>,
    sources: &[&JavaSource],
) {
    let trace = std::env::var_os("RUSTY_JAVAC_TRACE").is_some();
    let lookup_catalog = catalog.clone();
    // A superclass may expose a member type used by an earlier input's own
    // extends/implements clause. Complete that dependency graph before using
    // it to resolve field and method signatures, regardless of input order.
    let names = sources.iter().flat_map(|source| type_names(&source.parse)).collect::<Vec<_>>();
    for _ in 0..=names.len() {
        let before = names.iter().map(|name| catalog.direct_parents(name)).collect::<Vec<_>>();
        for source in sources {
            if !source.parse.errors.is_empty() { continue; }
            let root = JavaSyntaxNode::new_root(source.parse.green_node.clone());
            let package = package_name_from_root(&root);
            let imports = SourceImports::from_root(&root);
            register_parent_nodes(catalog, &root, package.as_deref(), &imports, None);
        }
        if names.iter().zip(before).all(|(name, parents)| catalog.direct_parents(name) == parents) { break; }
    }
    for source in sources {
        if trace {
            eprintln!("TRACE source members {}", source.label);
        }
        register_source_members(catalog, &lookup_catalog, errors, source);
    }
}

fn register_parent_nodes(catalog: &mut ClassCatalog, node: &JavaSyntaxNode,
    package: Option<&str>, imports: &SourceImports, enclosing: Option<&str>) {
    for child in node.children().filter(|child| is_type_declaration(child.kind())) {
        let Some(name) = first_ident_text(&child) else { continue; };
        let owner = enclosing.map(|outer| format!("{outer}${name}"))
            .unwrap_or_else(|| internal_name(package, &name));
        let mut resolver = SourceTypeResolver { catalog: catalog.clone(), package, imports,
            type_vars: source_type_params(&child), variables: SourceVariableEnvironment::default(), owner: owner.clone(), class_header: false };
        resolver.add_type_parameter_bounds(&child);
        register_declared_parents(catalog, &owner, &child, &resolver);
        for body in child.children().filter(|body| matches!(body.kind(), JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody)) {
            register_parent_nodes(catalog, &body, package, imports, Some(&owner));
        }
    }
}

fn register_source_members(
    catalog: &mut ClassCatalog,
    lookup_catalog: &ClassCatalog,
    errors: &mut Vec<String>,
    source: &JavaSource,
) {
    if !source.parse.errors.is_empty() {
        if !source.is_primary {
            errors.push(format!("failed to parse classpath source {}", source.label));
        }
        return;
    }

    let root = JavaSyntaxNode::new_root(source.parse.green_node.clone());
    let Some(unit) = AstCompilationUnit::cast(root.clone()) else {
        return;
    };
    let package = package_name_from_root(&root);
    let imports = SourceImports::from_root(&root);

    for decl in unit.type_decls() {
        register_source_type(
            catalog,
            lookup_catalog,
            decl.syntax(),
            package.as_deref(),
            &imports,
            None,
        );
    }
}

// Local and anonymous classes receive their binary names during lowering,
// after the compilation unit's initial source catalog has been populated.
// Enter their member signatures before lowering any of their bodies too.
pub(crate) fn register_scoped_type(
    catalog: &ClassCatalog,
    node: &JavaSyntaxNode,
    owner: &str,
    package: Option<&str>,
    imports: &[crate::hir::Import],
    local_types: &HashMap<String, String>,
    type_vars: &HashMap<Ustr, Vec<Ty>>,
    variable_ids: &HashMap<Ustr, crate::ty::TypeVariableId>,
) {
    let mut imports_for_scope = SourceImports::default();
    for import in imports {
        let path = import.path.as_str().replace('.', "/");
        if import.is_wildcard {
            imports_for_scope.wildcard.push(path);
        } else if let Some(simple) = import.path.as_str().rsplit('.').next() {
            imports_for_scope.exact.insert(simple.to_owned(), path);
        }
    }
    imports_for_scope.local_types = local_types.clone();
    let mut catalog = catalog.clone();
    catalog.insert_internal_class(owner);
    catalog.mark_class_loaded(owner);
    catalog.insert_inner_class(crate::call_resolver::InnerClassMetadata {
        name: owner.to_owned(), outer_name: None,
        inner_name: (!matches!(node.kind(), JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody))
            .then(|| first_ident_text(node)).flatten(),
        access_flags: 0,
    });
    let body = if matches!(node.kind(), JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody) {
        Some(node.clone())
    } else {
        node.children().find(|child| {
            matches!(child.kind(), JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody)
        })
    };
    let Some(body) = body else { return; };
    let mut names = Vec::new();
    collect_type_names(&body, package, Some(owner), &mut names);
    for name in names { catalog.insert_internal_class(&name); }
    let lookup_catalog = catalog.clone();
    let mut resolver = SourceTypeResolver {
        catalog: lookup_catalog.clone(),
        package,
        imports: &imports_for_scope,
        owner: owner.to_owned(),
        type_vars: type_vars.iter()
            .map(|(name, bounds)| (name.to_string(), bounds.clone())).collect(),
        variables: SourceVariableEnvironment {
            names: variable_ids.iter().map(|(name, id)| (name.to_string(), *id)).collect(),
            bounds: type_vars.iter().filter_map(|(name, bounds)| variable_ids.get(name).map(|id| (*id, bounds.clone()))).collect(),
        },
        class_header: false,
    };
    resolver.type_vars.extend(source_type_params(node));
    resolver.add_type_parameter_bounds(node);
    register_declared_parents(&mut catalog, owner, node, &resolver);
    for child in body.children().filter(|child| is_type_declaration(child.kind())) {
        register_source_type(&mut catalog, &lookup_catalog, &child, package,
            &imports_for_scope, Some(owner));
    }
    register_member_nodes(&mut catalog, &lookup_catalog, owner, &body, package,
        &imports_for_scope,
        matches!(node.kind(), JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::AnnotationDecl),
        resolver.type_vars, resolver.variables);
}

fn register_source_type(
    catalog: &mut ClassCatalog,
    lookup_catalog: &ClassCatalog,
    node: &JavaSyntaxNode,
    package: Option<&str>,
    imports: &SourceImports,
    enclosing: Option<&str>,
) {
    let Some(name) = first_ident_text(node) else {
        return;
    };
    let owner = enclosing
        .map(|outer| format!("{outer}${name}"))
        .unwrap_or_else(|| internal_name(package, &name));
    catalog.insert_internal_class(&owner);
    catalog.mark_class_loaded(&owner);
    catalog.insert_type_parameters(&owner, source_type_parameter_names(node));
    let is_interface = matches!(
        node.kind(),
        JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::AnnotationDecl
    );
    if is_interface {
        catalog.mark_interface(&owner);
    }
    let mut base_flags = 0u16;
    let mut prev = node.prev_sibling();
    while let Some(sib) = prev {
        if sib.kind() == JavaSyntaxKind::ModifierList {
            base_flags |= source_access_flags(&sib);
            prev = sib.prev_sibling();
        } else {
            break;
        }
    }
    let interface_member = node.parent().and_then(|parent| parent.parent()).is_some_and(|parent|
        matches!(parent.kind(), JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::AnnotationDecl));
    if enclosing.is_some() && interface_member { base_flags |= ACC_PUBLIC; }
    if enclosing.is_some()
        && (!matches!(node.kind(), JavaSyntaxKind::ClassDecl)
            || node.parent().and_then(|p| p.parent()).is_some_and(|p| {
                matches!(
                    p.kind(),
                    JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::AnnotationDecl
                )
            }))
    {
        base_flags |= ACC_STATIC;
    }
    if node.kind() == JavaSyntaxKind::EnumDecl {
        catalog.set_class_access_flags(&owner, base_flags | ACC_FINAL | 0x4000);
    } else if node.kind() == JavaSyntaxKind::AnnotationDecl {
        catalog.set_class_access_flags(&owner, base_flags | ACC_ABSTRACT | 0x0200 | 0x2000);
    } else if base_flags != 0 {
        catalog.set_class_access_flags(&owner, base_flags);
    }
    if let Some(outer) = enclosing {
        catalog.insert_inner_class(crate::call_resolver::InnerClassMetadata {
            name: owner.clone(), outer_name: Some(outer.to_owned()), inner_name: Some(name),
            access_flags: catalog.class_access_flags(&owner),
        });
        if base_flags & ACC_STATIC == 0
            && node.kind() == JavaSyntaxKind::ClassDecl
            && !catalog.is_interface(outer)
        {
            catalog.set_enclosing_instance(&owner, catalog.symbolic_type(outer));
        }
    }
    let type_vars = source_type_params(node);
    let mut resolver = SourceTypeResolver {
        catalog: lookup_catalog.clone(),
        package,
        imports,
        type_vars,
        variables: SourceVariableEnvironment::default(),
        owner: owner.clone(),
        class_header: false,
    };
    resolver.add_type_parameter_bounds(node);
    catalog.insert_class_type_parameters(&owner, source_type_parameter_names(node).into_iter().map(|name| crate::ty::TypeParam {
        name, id: name.into(), bounds: resolver.type_vars.get(name.as_str()).cloned().unwrap_or_default(),
    }).collect());
    let record_components: Option<Vec<crate::call_resolver::RecordComponentMetadata>> = (node.kind() == JavaSyntaxKind::RecordDecl).then(|| node.children()
        .find(|child| child.kind() == JavaSyntaxKind::RecordComponentList).into_iter().flat_map(|list| list.children())
        .filter(|component| component.kind() == JavaSyntaxKind::RecordComponent).filter_map(|component| {
            let name = component.children_with_tokens().filter_map(|element| element.into_token())
                .find(|token| token.kind() == JavaSyntaxKind::Ident)?.text().to_owned();
            let mut ty = resolver.resolve_type(&component.children().find(|node| node.kind() == JavaSyntaxKind::Type)?)?;
            if has_token(&component, JavaSyntaxKind::Ellipsis) { ty = Ty::Array(Box::new(ty)); }
            Some(crate::call_resolver::RecordComponentMetadata { name, descriptor: ty.erasure().descriptor(), ty })
        }).collect());
    catalog.set_record_components(&owner, record_components.clone());
    register_declared_parents(catalog, &owner, node, &resolver);
    if let Some(body) = node.children().find(|child| {
        matches!(
            child.kind(),
            JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody
        )
    }) {
        register_member_nodes(
            catalog,
            lookup_catalog,
            &owner,
            &body,
            package,
            imports,
            is_interface,
            resolver.type_vars.clone(), resolver.variables.clone(),
        );
        for child in body.children().filter(|n| is_type_declaration(n.kind())) {
            register_source_type(
                catalog,
                lookup_catalog,
                &child,
                package,
                imports,
                Some(&owner),
            );
        }
        if node.kind() == JavaSyntaxKind::EnumDecl {
            catalog.insert_parent_type(&owner, Ty::Applied(Ustr::from("java/lang/Enum"), vec![Ty::class(&owner)]));
            for constant in body
                .descendants()
                .filter(|n| n.kind() == JavaSyntaxKind::EnumConstant)
            {
                if let Some(name) = constant.children_with_tokens()
                    .filter_map(|element| element.into_token())
                    .find(|token| token.kind() == JavaSyntaxKind::Ident)
                    .map(|token| token.text().to_string()) {
                    catalog.insert_field(
                        &owner,
                        name,
                        format!("L{owner};"),
                        Ty::class(&owner),
                        ACC_PUBLIC | ACC_STATIC | ACC_FINAL | crate::classfile::ACC_ENUM,
                    );
                }
            }
            catalog.insert_method(
                &owner,
                MethodSig::new(
                    Ustr::from("values"),
                    vec![],
                    Ty::Array(Box::new(Ty::class(&owner))),
                ),
                ACC_PUBLIC | ACC_STATIC,
                false,
            );
            catalog.insert_method(
                &owner,
                MethodSig::new(Ustr::from("valueOf"), vec![Ty::string()], Ty::class(&owner)),
                ACC_PUBLIC | ACC_STATIC,
                false,
            );
        }
    }
    if let Some(components) = record_components {
        // Accessors participate in method-reference inference before record
        // bodies are lowered, just like explicitly declared source methods.
        // Keep an explicit zero-argument accessor's declaration authoritative.
        let declared = catalog.declared_methods(&owner);
        let canonical = MethodSig::new(Ustr::from("<init>"), components.iter().map(|component| component.ty.clone()).collect(), Ty::Void);
        let descriptor = canonical.descriptor();
        if !declared.iter().any(|method| method.name == "<init>" && method.descriptor == descriptor) {
            // Compact and implicit canonical constructors have no formal
            // parameter list in the AST. Their component types must still
            // target lambdas in record bodies before lowering synthesizes them.
            let compact = node.children().find(|child| child.kind() == JavaSyntaxKind::ClassBody)
                .and_then(|body| body.children().find(|child| child.kind() == JavaSyntaxKind::ConstructorDecl
                    && !child.children().any(|node| node.kind() == JavaSyntaxKind::FormalParamList)));
            let visibility = compact.as_ref().map(|constructor| constructor.prev_sibling()
                .filter(|node| node.kind() == JavaSyntaxKind::ModifierList).map(|node| source_access_flags(&node)).unwrap_or(0))
                .unwrap_or(base_flags) & (ACC_PUBLIC | ACC_PROTECTED | ACC_PRIVATE);
            let variable_arity = node.children().find(|child| child.kind() == JavaSyntaxKind::RecordComponentList)
                .is_some_and(|list| has_token(&list, JavaSyntaxKind::Ellipsis));
            catalog.insert_method_parameters(&owner, "<init>", &descriptor, components.iter().map(|component|
                (Some(Ustr::from(&component.name)), if compact.is_some() { 0x8000 } else { 0 })).collect());
            catalog.insert_method(&owner, canonical, visibility | if variable_arity { ACC_VARARGS } else { 0 }, false);
        }
        for component in components {
            catalog.insert_field(
                &owner,
                &component.name,
                &component.descriptor,
                component.ty.clone(),
                ACC_PRIVATE | ACC_FINAL,
            );
            if !declared.iter().any(|method| method.name == component.name && method.params.is_empty()) {
                catalog.insert_method(&owner, MethodSig::new(Ustr::from(&component.name), vec![], component.ty), ACC_PUBLIC, false);
            }
        }
    }
}

fn register_member_nodes(
    catalog: &mut ClassCatalog,
    lookup_catalog: &ClassCatalog,
    owner: &str,
    body: &JavaSyntaxNode,
    package: Option<&str>,
    imports: &SourceImports,
    is_interface: bool,
    type_vars: HashMap<String, Vec<Ty>>,
    variables: SourceVariableEnvironment,
) {
    let resolver = SourceTypeResolver {
        catalog: lookup_catalog.clone(),
        package,
        imports,
        type_vars,
        variables,
        owner: owner.to_owned(),
        class_header: false,
    };
    let mut pending_flags = 0;

    for child in body.children() {
        match child.kind() {
            JavaSyntaxKind::ModifierList => pending_flags = source_access_flags(&child),
            JavaSyntaxKind::FieldDecl => {
                if let Some(field) = AstFieldDecl::cast(child) {
                    let flags = if is_interface {
                        pending_flags | ACC_PUBLIC | ACC_STATIC | ACC_FINAL
                    } else {
                        pending_flags
                    };
                    register_source_field(catalog, owner, field, flags, &resolver);
                }
                pending_flags = 0;
            }
            JavaSyntaxKind::MethodDecl => {
                if let Some(method) = AstMethodDecl::cast(child) {
                    register_source_method(
                        catalog,
                        owner,
                        method,
                        pending_flags,
                        &resolver,
                        is_interface,
                    );
                }
                pending_flags = 0;
            }
            JavaSyntaxKind::ConstructorDecl => {
                let mut ctor_resolver = resolver.clone();
                ctor_resolver.type_vars.extend(source_type_params(&child));
                ctor_resolver.add_type_parameter_bounds(&child);
                if let Some(params) = source_method_params(&child, &ctor_resolver) {
                    let mut sig = MethodSig::new(Ustr::from("<init>"), params, Ty::Void);
                    sig.type_params = source_type_parameter_names(&child).into_iter().map(|name|
                        crate::ty::TypeParam::new(name, ctor_resolver.type_vars.get(name.as_str()).cloned().unwrap_or_default())).collect();
                    let descriptor = sig.descriptor();
                    let throws = source_method_throws(&child, &ctor_resolver);
                    let flags = if child
                        .children()
                        .filter(|node| node.kind() == JavaSyntaxKind::FormalParamList)
                        .any(|list| has_token(&list, JavaSyntaxKind::Ellipsis))
                    {
                        pending_flags | ACC_VARARGS
                    } else {
                        pending_flags
                    };
                    catalog.insert_method_parameters(owner, "<init>", &descriptor, source_parameter_metadata(&child));
                    catalog.insert_method(owner, sig, flags, false);
                    catalog.insert_method_throws(owner, "<init>", &descriptor, throws);
                }
                pending_flags = 0;
            }
            JavaSyntaxKind::ClassDecl
            | JavaSyntaxKind::InterfaceDecl
            | JavaSyntaxKind::EnumDecl
            | JavaSyntaxKind::RecordDecl => pending_flags = 0,
            _ => {}
        }
    }
}

fn register_source_field(
    catalog: &mut ClassCatalog,
    owner: &str,
    field: AstFieldDecl,
    access_flags: u16,
    resolver: &SourceTypeResolver<'_>,
) {
    let Some(ty) = field.ty().and_then(|ty| resolver.resolve_type(ty.syntax())) else {
        return;
    };

    for declarator in field
        .syntax()
        .children()
        .find(|node| node.kind() == JavaSyntaxKind::VarDeclaratorList)
        .into_iter()
        .flat_map(|list| {
            list.children()
                .filter(|node| node.kind() == JavaSyntaxKind::VarDeclarator)
                .collect::<Vec<_>>()
        })
    {
        if let Some(name) = first_ident_text(&declarator) {
            // Dimensions following a variable name belong to that declarator,
            // independently of dimensions preceding all the names.
            let mut ty = ty.clone();
            for _ in declarator.children_with_tokens()
                .filter_map(|element| element.into_token())
                .take_while(|token| token.kind() != JavaSyntaxKind::Eq)
                .filter(|token| token.kind() == JavaSyntaxKind::LBrack)
            {
                ty = Ty::Array(Box::new(ty));
            }
            catalog.insert_field(
                owner,
                name,
                ty.erasure().descriptor(),
                ty.clone(),
                access_flags,
            );
        }
    }
}

fn register_source_method(
    catalog: &mut ClassCatalog,
    owner: &str,
    method: AstMethodDecl,
    access_flags: u16,
    resolver: &SourceTypeResolver<'_>,
    is_interface: bool,
) {
    let Some(name) = method.name() else {
        return;
    };
    let mut method_resolver = resolver.clone();
    method_resolver
        .type_vars
        .extend(source_type_params(method.syntax()));
    method_resolver.add_type_parameter_bounds(method.syntax());
    let resolver = &method_resolver;
    let return_ty = method
        .return_type()
        .and_then(|ty| resolver.resolve_type(ty.syntax()))
        .unwrap_or(Ty::Void);
    let Some(params) = source_method_params(method.syntax(), resolver) else {
        return;
    };
    let mut sig = MethodSig::new(Ustr::from(name.text()), params, return_ty);
    sig.type_params = source_type_parameter_names(method.syntax())
        .into_iter()
        .map(|name| crate::ty::TypeParam {
            name, id: name.into(),
            bounds: resolver
                .type_vars
                .get(name.as_str())
                .cloned()
                .unwrap_or_default(),
        })
        .collect();
    let mut flags = access_flags;
    if is_interface {
        // Earlier sibling bodies use this metadata before the interface is
        // lowered, so defaults must already suppress inherited abstractions.
        if flags & ACC_PRIVATE == 0 {
            flags |= ACC_PUBLIC;
        }
        if method.body().is_none() && flags & (ACC_STATIC | ACC_PRIVATE) == 0 {
            flags |= ACC_ABSTRACT;
        }
    }
    if has_token(method.syntax(), JavaSyntaxKind::Ellipsis) {
        flags |= ACC_VARARGS;
    }
    let descriptor = sig.descriptor();
    let method_name = sig.name.to_string();
    let throws = source_method_throws(method.syntax(), resolver);
    catalog.insert_method_parameters(owner, &method_name, &descriptor, source_parameter_metadata(method.syntax()));
    catalog.insert_method(owner, sig, flags, is_interface);
    catalog.insert_method_throws(owner, &method_name, &descriptor, throws);
}

fn register_declared_parents(
    catalog: &mut ClassCatalog,
    owner: &str,
    node: &JavaSyntaxNode,
    resolver: &SourceTypeResolver<'_>,
) {
    if node.kind() == JavaSyntaxKind::AnnotationDecl {
        catalog.insert_parent_type(owner, Ty::class("java/lang/annotation/Annotation"));
    }
    let mut header_resolver = resolver.clone();
    header_resolver.class_header = true;
    for parent in declared_parent_types(node, &header_resolver) {
        catalog.insert_parent_type(owner, parent);
    }
}

#[derive(Debug, Clone)]
struct Token {
    kind: JavaSyntaxKind,
    text: String,
}

#[derive(Debug, Clone, Default)]
struct SourceImports {
    exact: HashMap<String, String>,
    wildcard: Vec<String>,
    local_types: HashMap<String, String>,
}

impl SourceImports {
    fn from_root(root: &JavaSyntaxNode) -> Self {
        let mut imports = Self::default();
        for child in root.children() {
            if child.kind() != JavaSyntaxKind::ImportDecl {
                continue;
            }
            let tokens = node_tokens(&child);
            let mut i = 0usize;
            if tokens
                .get(i)
                .is_some_and(|t| t.kind == JavaSyntaxKind::ImportKw)
            {
                i += 1;
            }
            if tokens
                .get(i)
                .is_some_and(|t| t.kind == JavaSyntaxKind::StaticKw)
            {
                i += 1;
            }
            let (path, _, wildcard) = import_path(&tokens, i);
            if let Some(path) = path {
                let internal = path.replace('.', "/");
                if wildcard {
                    imports.wildcard.push(internal);
                } else if let Some(simple) = path.rsplit('.').next() {
                    imports.exact.insert(simple.to_string(), internal);
                }
            }
        }
        imports
    }
}

#[derive(Clone, Default)]
struct SourceVariableEnvironment {
    names: HashMap<String, crate::ty::TypeVariableId>,
    bounds: HashMap<crate::ty::TypeVariableId, Vec<Ty>>,
}

#[derive(Clone)]
struct SourceTypeResolver<'a> {
    catalog: ClassCatalog,
    package: Option<&'a str>,
    imports: &'a SourceImports,
    type_vars: HashMap<String, Vec<Ty>>,
    variables: SourceVariableEnvironment,
    owner: String,
    class_header: bool,
}

impl SourceTypeResolver<'_> {
    fn add_type_parameter_bounds(&mut self, owner: &JavaSyntaxNode) {
        let class_scope = self.catalog.source_variable_scope(&self.owner);
        for (name, id) in class_scope {
            self.variables.names.entry(name.to_string()).or_insert(id);
            let bounds = self.catalog.declaration_variable_bounds(id).unwrap_or_default();
            self.type_vars.entry(name.to_string()).or_insert_with(|| bounds.clone());
            self.variables.bounds.entry(id).or_insert(bounds);
        }
        let method = matches!(owner.kind(), JavaSyntaxKind::MethodDecl | JavaSyntaxKind::ConstructorDecl);
        for (index, name) in source_type_parameter_names(owner).into_iter().enumerate() {
            let id = if method { name.into() } else { crate::ty::TypeVariableId::class(&self.owner, index as u16, name) };
            self.variables.names.insert(name.to_string(), id);
            self.variables.bounds.entry(id).or_default();
        }
        for parameter in owner
            .children()
            .filter(|node| node.kind() == JavaSyntaxKind::TypeParamList)
            .flat_map(|list| list.children().collect::<Vec<_>>())
            .filter(|node| node.kind() == JavaSyntaxKind::TypeParam)
        {
            let Some(name) = first_ident_text(&parameter) else {
                continue;
            };
            let bounds: Vec<Ty> = parameter
                .children()
                .filter(|node| node.kind() == JavaSyntaxKind::TypeBound)
                .flat_map(|bound| {
                    bound
                        .children()
                        .filter(|node| node.kind() == JavaSyntaxKind::Type)
                        .collect::<Vec<_>>()
                })
                .filter_map(|bound| self.resolve_type(&bound))
                .collect();
            if let Some(id) = self.variables.names.get(&name) { self.variables.bounds.insert(*id, bounds.clone()); }
            self.type_vars.insert(name, bounds);
        }
    }

    fn resolve_type(&self, node: &JavaSyntaxNode) -> Option<Ty> {
        let tokens = node_tokens(node);
        let mut ty = self.resolve_base_type(&tokens)?;

        if let Ty::Class(name) = ty {
            if let Some(class_type) = node
                .children()
                .find(|n| n.kind() == JavaSyntaxKind::ClassType)
            {
                let arg_owner = class_type
                    .children()
                    .filter(|n| n.kind() == JavaSyntaxKind::ClassTypeSegment)
                    .last()
                    .unwrap_or(class_type);
                let args = arg_owner
                    .children()
                    .filter(|n| n.kind() == JavaSyntaxKind::TypeArgList)
                    .flat_map(|list| list.children().collect::<Vec<_>>())
                    .map(|arg| {
                        if arg.kind() == JavaSyntaxKind::WildcardType {
                            if has_token(&arg, JavaSyntaxKind::SuperKw) {
                                return Some(Ty::WildcardSuper(Box::new(self.resolve_type(
                                    &arg.children().find(|n| n.kind() == JavaSyntaxKind::Type)?,
                                )?)));
                            }
                            Some(Ty::Wildcard(
                                arg.children()
                                    .find(|n| n.kind() == JavaSyntaxKind::Type)
                                    .and_then(|n| self.resolve_type(&n))
                                    .map(Box::new),
                            ))
                        } else {
                            self.resolve_type(&arg)
                        }
                    })
                    .collect::<Option<Vec<_>>>()?;
                if !args.is_empty() {
                    ty = Ty::Applied(name, args);
                }
            }
        }

        for _ in node
            .children_with_tokens()
            .filter_map(|n| n.into_token())
            .filter(|t| t.kind() == JavaSyntaxKind::LBrack)
        {
            ty = Ty::Array(Box::new(ty));
        }
        if tokens
            .iter()
            .any(|token| token.kind == JavaSyntaxKind::Ellipsis)
        {
            ty = Ty::Array(Box::new(ty));
        }

        Some(ty)
    }

    fn resolve_base_type(&self, tokens: &[Token]) -> Option<Ty> {
        let index = tokens.iter().position(|token| is_type_token(token.kind))?;
        match tokens[index].kind {
            JavaSyntaxKind::VoidKw => Some(Ty::Void),
            JavaSyntaxKind::BooleanKw => Some(Ty::Boolean),
            JavaSyntaxKind::ByteKw => Some(Ty::Byte),
            JavaSyntaxKind::CharKw => Some(Ty::Char),
            JavaSyntaxKind::ShortKw => Some(Ty::Short),
            JavaSyntaxKind::IntKw => Some(Ty::Int),
            JavaSyntaxKind::LongKw => Some(Ty::Long),
            JavaSyntaxKind::FloatKw => Some(Ty::Float),
            JavaSyntaxKind::DoubleKw => Some(Ty::Double),
            JavaSyntaxKind::Ident => {
                let name = type_name_from_tokens(tokens, index)?;
                self.resolve_named_type(&name)
            }
            _ => None,
        }
    }

    fn resolve_named_type(&self, name: &str) -> Option<Ty> {
        if let Some(bounds) = self.type_vars.get(name) {
            let id = self.variables.names.get(name).copied().unwrap_or_else(|| Ustr::from(name).into());
            return Some(crate::ty::generic::hydrate(&Ty::TypeVar(id, bounds.clone()), &self.variables.bounds));
        }

        let local = self.imports.local_types.get(name);
        let local_owner = local.and_then(|name| name.rsplit_once('$').map(|(owner, _)| owner));
        let mut cur_owner = self.owner.as_str();
        loop {
            if Some(cur_owner) == local_owner { return local.map(Ty::class); }
            if !(self.class_header && cur_owner == self.owner)
                && let Some(nested) = self.member_path(cur_owner, name)
            {
                return Some(Ty::class(nested));
            }
            if let Some((outer, _)) = cur_owner.rsplit_once('$') {
                cur_owner = outer;
            } else {
                break;
            }
        }
        let simple_owner = self.owner.rsplit('/').next().unwrap_or(self.owner.as_str());
        if simple_owner == name || simple_owner.rsplit('$').next() == Some(name) {
            return Some(Ty::class(&self.owner));
        }

        if name.contains('.') {
            if let Some((head, tail)) = name.split_once('.')
                && let Some(owner) = self.resolve_named_type(head)
                && let Some(nested) = self.member_path(&owner.internal_name(), tail)
            {
                return Some(Ty::class(nested));
            }
            return self.qualified_member_type(name).map(Ty::class);
        }

        if let Some(local) = local { return Some(Ty::class(local)); }
        if let Some(internal) = self.imports.exact.get(name)
            && let Some(ty) = self.qualified_member_type(&internal.replace('/', ".")) {
            return Some(Ty::class(ty));
        }

        let same_pkg = match self.package {
            Some(package) => format!("{}/{}", package.replace('.', "/"), name),
            None => name.to_owned(),
        };
        if self.catalog.contains_internal_class(&same_pkg) {
            return Some(Ty::class(Ustr::from(&same_pkg)));
        }

        if let Some(internal) = self.catalog.resolve_java_lang(name) {
            return Some(Ty::class(Ustr::from(internal)));
        }

        for package in &self.imports.wildcard {
            if let Some(owner) = self.qualified_member_type(&package.replace('/', "."))
                && let Some(nested) = self.member_path(&owner, name) {
                return Some(Ty::class(nested));
            }
            let internal = format!("{package}/{name}");
            if self.catalog.contains_internal_class(&internal) {
                return Some(Ty::class(Ustr::from(&internal)));
            }
        }

        None
    }

    fn member_path(&self, owner: &str, path: &str) -> Option<String> {
        let mut owner = owner.to_owned();
        for segment in path.split('.') { owner = self.catalog.member_type(&owner, segment)?; }
        Some(owner)
    }

    fn qualified_member_type(&self, name: &str) -> Option<String> {
        if let Some(owner) = self.catalog.resolve_qualified_name(name) { return Some(owner.to_owned()); }
        for (index, _) in name.match_indices('.').rev() {
            if let Some(owner) = self.catalog.resolve_qualified_name(&name[..index])
                && let Some(nested) = self.member_path(owner, &name[index+1..]) {
                return Some(nested);
            }
        }
        None
    }
}

fn package_name_from_root(root: &JavaSyntaxNode) -> Option<String> {
    let decl = root
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::PackageDecl)?;
    let tokens = node_tokens(&decl);
    let package_index = tokens
        .iter()
        .position(|token| token.kind == JavaSyntaxKind::PackageKw)?;
    let (package, _) = qualified_name(&tokens, package_index + 1)?;
    Some(package)
}

fn node_tokens(node: &JavaSyntaxNode) -> Vec<Token> {
    fn visit(node: &JavaSyntaxNode, out: &mut Vec<Token>) {
        for child in node.children_with_tokens() {
            match child {
                rowan::NodeOrToken::Token(token) => {
                    if !matches!(
                        token.kind(),
                        JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment
                    ) {
                        out.push(Token {
                            kind: token.kind(),
                            text: token.text().to_string(),
                        });
                    }
                }
                rowan::NodeOrToken::Node(sub) => {
                    if sub.kind() != JavaSyntaxKind::Annotation {
                        visit(&sub, out);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    visit(node, &mut out);
    out
}

fn import_path(tokens: &[Token], start: usize) -> (Option<String>, usize, bool) {
    let mut parts = Vec::new();
    let mut i = start;
    let mut wildcard = false;

    while let Some(token) = tokens.get(i) {
        match token.kind {
            JavaSyntaxKind::Ident => {
                parts.push(token.text.clone());
                i += 1;
            }
            JavaSyntaxKind::Dot => {
                if tokens
                    .get(i + 1)
                    .is_some_and(|next| next.kind == JavaSyntaxKind::Star)
                {
                    wildcard = true;
                    i += 2;
                    break;
                }
                i += 1;
            }
            _ => break,
        }
    }

    ((!parts.is_empty()).then_some(parts.join(".")), i, wildcard)
}

fn qualified_name(tokens: &[Token], start: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut i = start;
    let mut expecting_ident = true;

    while let Some(token) = tokens.get(i) {
        match token.kind {
            JavaSyntaxKind::Ident if expecting_ident => {
                name.push_str(&token.text);
                expecting_ident = false;
            }
            JavaSyntaxKind::Dot if !expecting_ident => {
                name.push('.');
                expecting_ident = true;
            }
            _ => break,
        }
        i += 1;
    }

    (!name.is_empty() && !expecting_ident).then_some((name, i))
}

fn internal_name(package: Option<&str>, simple_name: &str) -> String {
    match package {
        Some(package) => format!("{}/{}", package.replace('.', "/"), simple_name),
        None => simple_name.to_string(),
    }
}

fn source_method_throws(method: &JavaSyntaxNode, resolver: &SourceTypeResolver<'_>) -> Vec<Ty> {
    let Some(throws_clause) = method
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::ThrowsClause)
    else {
        return Vec::new();
    };
    throws_clause
        .descendants()
        .filter(|node| node.kind() == JavaSyntaxKind::Type)
        .filter_map(|ty| resolver.resolve_type(&ty))
        .collect()
}

fn source_parameter_metadata(method: &JavaSyntaxNode) -> Vec<(Option<Ustr>, u16)> {
    method.children().find(|child| child.kind() == JavaSyntaxKind::FormalParamList).into_iter()
        .flat_map(|list| list.children().filter(|child| child.kind() == JavaSyntaxKind::FormalParam).collect::<Vec<_>>())
        .map(|parameter| {
            let name = parameter.children_with_tokens().filter_map(|element| element.into_token())
                .filter(|token| token.kind() == JavaSyntaxKind::Ident).last().map(|token| Ustr::from(token.text()));
            (name, if has_token(&parameter, JavaSyntaxKind::FinalKw) { 0x0010 } else { 0 })
        }).collect()
}

fn source_method_params(
    method: &JavaSyntaxNode,
    resolver: &SourceTypeResolver<'_>,
) -> Option<Vec<Ty>> {
    let params = method
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::FormalParamList)?;

    params
        .children()
        .filter(|child| child.kind() == JavaSyntaxKind::FormalParam)
        .map(|param| {
            let mut ty = param
                .children()
                .find(|child| child.kind() == JavaSyntaxKind::Type)
                .and_then(|ty| resolver.resolve_type(&ty))?;
            if has_token(&param, JavaSyntaxKind::Ellipsis) {
                ty = Ty::Array(Box::new(ty));
            }
            for _ in param
                .children_with_tokens()
                .filter_map(|n| n.into_token())
                .filter(|t| t.kind() == JavaSyntaxKind::LBrack)
            {
                ty = Ty::Array(Box::new(ty));
            }
            Some(ty)
        })
        .collect()
}

fn declared_parent_types(node: &JavaSyntaxNode, resolver: &SourceTypeResolver<'_>) -> Vec<Ty> {
    node.children()
        .filter(|child| {
            matches!(
                child.kind(),
                JavaSyntaxKind::ExtendsClause | JavaSyntaxKind::ImplementsClause
            )
        })
        .flat_map(|clause| {
            clause
                .children()
                .filter(|n| n.kind() == JavaSyntaxKind::Type)
                .collect::<Vec<_>>()
        })
        .filter_map(|ty| resolver.resolve_type(&ty))
        .collect()
}

fn first_ident_text(node: &JavaSyntaxNode) -> Option<String> {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| token.kind() == JavaSyntaxKind::Ident)
        .map(|token| token.text().to_string())
}

fn has_token(node: &JavaSyntaxNode, kind: JavaSyntaxKind) -> bool {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .any(|token| token.kind() == kind)
}

fn source_type_params(node: &JavaSyntaxNode) -> HashMap<String, Vec<Ty>> {
    source_type_parameter_names(node)
        .into_iter()
        .map(|name| (name.to_string(), Vec::new()))
        .collect()
}

fn source_type_parameter_names(node: &JavaSyntaxNode) -> Vec<Ustr> {
    node.children()
        .filter(|n| n.kind() == JavaSyntaxKind::TypeParamList)
        .flat_map(|list| {
            list.children()
                .filter(|n| n.kind() == JavaSyntaxKind::TypeParam)
                .collect::<Vec<_>>()
        })
        .filter_map(|param| first_ident_text(&param).map(|name| Ustr::from(&name)))
        .collect()
}

fn source_access_flags(node: &JavaSyntaxNode) -> u16 {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .fold(0, |flags, token| {
            flags
                | match token.kind() {
                    JavaSyntaxKind::PublicKw => ACC_PUBLIC,
                    JavaSyntaxKind::PrivateKw => ACC_PRIVATE,
                    JavaSyntaxKind::ProtectedKw => ACC_PROTECTED,
                    JavaSyntaxKind::StaticKw => ACC_STATIC,
                    JavaSyntaxKind::FinalKw => ACC_FINAL,
                    JavaSyntaxKind::VolatileKw => 0x0040,
                    JavaSyntaxKind::TransientKw => 0x0080,
                    JavaSyntaxKind::AbstractKw => ACC_ABSTRACT,
                    _ => 0,
                }
        })
}

fn type_name_from_tokens(tokens: &[Token], start: usize) -> Option<String> {
    let mut name = String::new();
    let mut expecting_ident = true;
    let mut angle_depth = 0usize;
    let mut i = start;

    while let Some(token) = tokens.get(i) {
        if angle_depth > 0 {
            match token.kind {
                JavaSyntaxKind::Lt => angle_depth += 1,
                JavaSyntaxKind::Gt => angle_depth -= 1,
                JavaSyntaxKind::GtGt => angle_depth = angle_depth.saturating_sub(2),
                JavaSyntaxKind::GtGtGt => angle_depth = angle_depth.saturating_sub(3),
                _ => {}
            }
            i += 1;
            continue;
        }
        match token.kind {
            JavaSyntaxKind::Ident if expecting_ident => {
                name.push_str(&token.text);
                expecting_ident = false;
            }
            JavaSyntaxKind::Dot if !expecting_ident => {
                name.push('.');
                expecting_ident = true;
            }
            JavaSyntaxKind::Lt if !name.is_empty() => angle_depth += 1,
            JavaSyntaxKind::LBrack | JavaSyntaxKind::Ellipsis => break,
            _ if !name.is_empty() => break,
            _ => {}
        }
        i += 1;
    }

    (!name.is_empty() && !expecting_ident).then_some(name)
}

fn is_type_token(kind: JavaSyntaxKind) -> bool {
    matches!(
        kind,
        JavaSyntaxKind::VoidKw
            | JavaSyntaxKind::BooleanKw
            | JavaSyntaxKind::ByteKw
            | JavaSyntaxKind::CharKw
            | JavaSyntaxKind::ShortKw
            | JavaSyntaxKind::IntKw
            | JavaSyntaxKind::LongKw
            | JavaSyntaxKind::FloatKw
            | JavaSyntaxKind::DoubleKw
            | JavaSyntaxKind::Ident
    )
}
