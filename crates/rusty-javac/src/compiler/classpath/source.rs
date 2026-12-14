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

#[derive(Clone)]
pub(crate) struct JavaSource {
    pub label: String,
    pub source: String,
    pub parse: Parse,
    pub is_primary: bool,
    pub requires_java15: bool,
}

// Check normalized literal tokens so Unicode escapes obey the same eligibility
// rules as parsing. This also covers annotation values and unused declarations.
fn requires_java15_literal(parse: &Parse) -> bool {
    JavaSyntaxNode::new_root(parse.green_node.clone())
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .any(|token| {
            if token.kind() == JavaSyntaxKind::TextBlockLiteral { return true; }
            if !matches!(token.kind(), JavaSyntaxKind::StringLiteral | JavaSyntaxKind::CharLiteral) {
                return false;
            }
            let mut characters = token.text().chars();
            while let Some(character) = characters.next() {
                if character == '\\' && characters.next() == Some('s') { return true; }
            }
            false
        })
}

impl JavaSource {
    pub(crate) fn parse_new(label: String, source: String, is_primary: bool, source_version: u32) -> Self {
        let parse = crate::parser::Parser::parse_with_source_version(&source, source_version);
        Self {
            label,
            source,
            requires_java15: is_primary && source_version < 15 && requires_java15_literal(&parse),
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

// Each phase reads the catalog established by the previous phase. Collect
// independently, then publish in source order, even when a large file finishes last.
fn map_sources<T: Sync, U: Send>(sources: &[T], work: impl Fn(&T) -> U + Sync) -> Vec<U> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let workers = std::thread::available_parallelism().map(usize::from).unwrap_or(4)
        .min(16).min(sources.len() / 8);
    if workers < 2 {
        return sources.iter().map(work).collect();
    }
    let slots: Vec<_> = (0..sources.len()).map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let run = || loop {
            let idx = next.fetch_add(1, Ordering::Relaxed);
            let Some(source) = sources.get(idx) else { break; };
            let result = work(source);
            *slots[idx].lock().unwrap() = Some(result);
        };
        for _ in 1..workers {
            scope.spawn(run);
        }
        run();
    });
    slots.into_iter().map(|slot| slot.into_inner().unwrap().unwrap()).collect()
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
    let valid: Vec<_> = sources.iter().copied().filter(|source| source.parse.errors.is_empty()).collect();
    let parsed_headers = map_sources(&valid, |&source| {
        let root = JavaSyntaxNode::new_root(source.parse.green_node.clone());
        (source, package_name_from_root(&root), SourceImports::from_root(&root))
    });
    // Stage 1a: Register all source type headers (names, flags, interfaces,
    // inner classes, type parameter names) in one write lock so parent and
    // member signature resolution can see enclosing scopes and flags across
    // all files regardless of input order.
    let mut header_batch = crate::call_resolver::SourceHeaderBatch::default();
    for (source, package, _) in &parsed_headers {
        let root = JavaSyntaxNode::new_root(source.parse.green_node.clone());
        if let Some(unit) = AstCompilationUnit::cast(root) {
            for decl in unit.type_decls() {
                collect_source_type_headers(
                    &mut header_batch,
                    decl.syntax(),
                    package.as_deref(),
                    None,
                );
            }
        }
    }
    catalog.apply_source_header_batch(header_batch);

    // Stage 1b: Complete the raw parent graph (fixpoint) before resolving
    // generic class bounds, generic parent types, fields, and methods.
    let max_passes = parsed_headers.len().max(1) + 1;
    for _ in 0..max_passes {
        let parents = map_sources(&parsed_headers, |(source, package, imports)| {
            let mut new_parents = Vec::new();
            let root = JavaSyntaxNode::new_root(source.parse.green_node.clone());
            collect_parent_nodes(
                catalog,
                &root,
                package.as_deref(),
                imports,
                None,
                &mut new_parents,
            );
            new_parents
        });
        if !catalog.insert_parents_bulk(parents.into_iter().flatten().collect()) {
            break;
        }
    }

    // Stage 1c: Resolve class type parameter bounds, enclosing instances, and
    // generic parent types in outer-before-inner order, then apply in one lock.
    let signatures = map_sources(&parsed_headers, |(source, package, imports)| {
        let mut sig_batch = crate::call_resolver::SourceTypeSigBatch::default();
        let root = JavaSyntaxNode::new_root(source.parse.green_node.clone());
        if let Some(unit) = AstCompilationUnit::cast(root) {
            for decl in unit.type_decls() {
                collect_source_type_sigs(
                    &mut sig_batch,
                    &lookup_catalog,
                    decl.syntax(),
                    package.as_deref(),
                    imports,
                    None,
                    false,
                    None,
                );
            }
        }
        sig_batch
    });
    let mut sig_batch = crate::call_resolver::SourceTypeSigBatch::default();
    for batch in signatures {
        sig_batch.enclosing_instances.extend(batch.enclosing_instances);
        sig_batch.class_type_parameters.extend(batch.class_type_parameters);
        sig_batch.parent_types.extend(batch.parent_types);
    }
    catalog.apply_source_type_sig_batch(sig_batch);

    for source in sources {
        if !source.parse.errors.is_empty() && !source.is_primary {
            errors.push(format!("failed to parse classpath source {}", source.label));
        }
    }
    if trace {
        eprintln!("TRACE registering {} source files in parallel", parsed_headers.len());
    }
    // Stage 2: Resolve fields, methods, constructors, and record components in parallel.
    let batches = map_sources(&parsed_headers, |(source, package, imports)| {
        let root = JavaSyntaxNode::new_root(source.parse.green_node.clone());
        let mut batch = crate::call_resolver::SourceMemberBatch::default();
        if let Some(unit) = AstCompilationUnit::cast(root) {
            for decl in unit.type_decls() {
                collect_source_type_batch(
                    &mut batch,
                    &lookup_catalog,
                    decl.syntax(),
                    package.as_deref(),
                    imports,
                    None,
                );
            }
        }
        batch
    });
    catalog.apply_source_member_batches(batches);
}

fn source_type_base_flags(node: &JavaSyntaxNode, enclosing: Option<&str>) -> u16 {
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
    let interface_member = node
        .parent()
        .and_then(|parent| parent.parent())
        .is_some_and(|parent| {
            matches!(
                parent.kind(),
                JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::AnnotationDecl
            )
        });
    if enclosing.is_some() && interface_member {
        base_flags |= ACC_PUBLIC;
    }
    if enclosing.is_some() && (!matches!(node.kind(), JavaSyntaxKind::ClassDecl) || interface_member) {
        base_flags |= ACC_STATIC;
    }
    base_flags
}

fn collect_source_type_headers(
    batch: &mut crate::call_resolver::SourceHeaderBatch,
    node: &JavaSyntaxNode,
    package: Option<&str>,
    enclosing: Option<&str>,
) {
    let Some(name) = first_ident_text(node) else {
        return;
    };
    let owner = enclosing
        .map(|outer| format!("{outer}${name}"))
        .unwrap_or_else(|| internal_name(package, &name));
    batch.internal_classes.push(owner.clone());
    batch
        .type_parameters
        .push((owner.clone(), source_type_parameter_names(node)));
    if matches!(
        node.kind(),
        JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::AnnotationDecl
    ) {
        batch.interfaces.push(owner.clone());
    }
    let base_flags = source_type_base_flags(node, enclosing);
    let effective_flags = if node.kind() == JavaSyntaxKind::EnumDecl {
        base_flags | ACC_FINAL | 0x4000
    } else if node.kind() == JavaSyntaxKind::AnnotationDecl {
        base_flags | ACC_ABSTRACT | 0x0200 | 0x2000
    } else {
        base_flags
    };
    if effective_flags != 0 {
        batch.class_flags.push((owner.clone(), effective_flags));
    }
    if let Some(outer) = enclosing {
        batch.inner_classes.push(crate::call_resolver::InnerClassMetadata {
            name: owner.clone(),
            outer_name: Some(outer.to_owned()),
            inner_name: Some(name),
            access_flags: effective_flags,
        });
    }
    if let Some(body) = node.children().find(|child| {
        matches!(
            child.kind(),
            JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody
        )
    }) {
        for child in body.children().filter(|n| is_type_declaration(n.kind())) {
            collect_source_type_headers(batch, &child, package, Some(&owner));
        }
    }
}

fn collect_parent_nodes(
    catalog: &ClassCatalog,
    node: &JavaSyntaxNode,
    package: Option<&str>,
    imports: &SourceImports,
    enclosing: Option<&str>,
    out: &mut Vec<(String, String)>,
) {
    for child in node.children().filter(|child| is_type_declaration(child.kind())) {
        let Some(name) = first_ident_text(&child) else { continue; };
        let owner = enclosing.map(|outer| format!("{outer}${name}"))
            .unwrap_or_else(|| internal_name(package, &name));
        let mut resolver = SourceTypeResolver {
            catalog: catalog.clone(),
            package,
            imports,
            type_vars: source_type_params(&child),
            variables: SourceVariableEnvironment::default(),
            owner: owner.clone(),
            class_header: true,
        };
        resolver.add_type_parameter_bounds(&child);
        if child.kind() == JavaSyntaxKind::AnnotationDecl {
            out.push((owner.clone(), "java/lang/annotation/Annotation".to_owned()));
        } else if child.kind() == JavaSyntaxKind::EnumDecl {
            out.push((owner.clone(), "java/lang/Enum".to_owned()));
        }
        for parent in declared_parent_types(&child, &resolver) {
            out.push((owner.clone(), parent.internal_name()));
        }
        for body in child.children().filter(|body| {
            matches!(
                body.kind(),
                JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody
            )
        }) {
            collect_parent_nodes(catalog, &body, package, imports, Some(&owner), out);
        }
    }
}

fn collect_source_type_sigs(
    batch: &mut crate::call_resolver::SourceTypeSigBatch,
    lookup_catalog: &ClassCatalog,
    node: &JavaSyntaxNode,
    package: Option<&str>,
    imports: &SourceImports,
    enclosing: Option<&str>,
    enclosing_is_interface: bool,
    outer_env: Option<(&HashMap<String, Vec<Ty>>, &SourceVariableEnvironment)>,
) {
    let Some(name) = first_ident_text(node) else {
        return;
    };
    let owner = enclosing
        .map(|outer| format!("{outer}${name}"))
        .unwrap_or_else(|| internal_name(package, &name));
    let is_interface = matches!(
        node.kind(),
        JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::AnnotationDecl
    );
    let base_flags = source_type_base_flags(node, enclosing);
    let inherits_enclosing = enclosing.is_some()
        && base_flags & ACC_STATIC == 0
        && node.kind() == JavaSyntaxKind::ClassDecl
        && !enclosing_is_interface;
    if inherits_enclosing && let Some(outer) = enclosing {
        batch
            .enclosing_instances
            .push((owner.clone(), outer.to_owned()));
    }
    let mut type_vars = if inherits_enclosing {
        outer_env.map(|(tv, _)| tv.clone()).unwrap_or_default()
    } else {
        HashMap::new()
    };
    type_vars.extend(source_type_params(node));
    let variables = if inherits_enclosing {
        outer_env.map(|(_, v)| v.clone()).unwrap_or_default()
    } else {
        SourceVariableEnvironment::default()
    };
    let mut resolver = SourceTypeResolver {
        catalog: lookup_catalog.clone(),
        package,
        imports,
        type_vars,
        variables,
        owner: owner.clone(),
        class_header: false,
    };
    resolver.add_type_parameter_bounds(node);
    let class_tps = source_type_parameter_names(node)
        .into_iter()
        .map(|name| crate::ty::TypeParam {
            name,
            id: name.into(),
            bounds: resolver
                .type_vars
                .get(name.as_str())
                .cloned()
                .unwrap_or_default(),
        })
        .collect::<Vec<_>>();
    batch.class_type_parameters.push((owner.clone(), class_tps));
    if node.kind() == JavaSyntaxKind::AnnotationDecl {
        batch
            .parent_types
            .push((owner.clone(), Ty::class("java/lang/annotation/Annotation")));
    }
    {
        let mut header_resolver = resolver.clone();
        header_resolver.class_header = true;
        for parent in declared_parent_types(node, &header_resolver) {
            batch.parent_types.push((owner.clone(), parent));
        }
    }
    if node.kind() == JavaSyntaxKind::EnumDecl {
        batch.parent_types.push((
            owner.clone(),
            Ty::Applied(Ustr::from("java/lang/Enum"), vec![Ty::class(&owner)]),
        ));
    }
    if let Some(body) = node.children().find(|child| {
        matches!(
            child.kind(),
            JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody
        )
    }) {
        for child in body.children().filter(|n| is_type_declaration(n.kind())) {
            collect_source_type_sigs(
                batch,
                lookup_catalog,
                &child,
                package,
                imports,
                Some(&owner),
                is_interface,
                Some((&resolver.type_vars, &resolver.variables)),
            );
        }
    }
}

fn collect_source_type_batch(
    batch: &mut crate::call_resolver::SourceMemberBatch,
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
    let is_interface = matches!(
        node.kind(),
        JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::AnnotationDecl
    );
    let base_flags = source_type_base_flags(node, enclosing);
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
    let record_components: Option<Vec<crate::call_resolver::RecordComponentMetadata>> =
        (node.kind() == JavaSyntaxKind::RecordDecl).then(|| {
            node.children()
                .find(|child| child.kind() == JavaSyntaxKind::RecordComponentList)
                .into_iter()
                .flat_map(|list| list.children())
                .filter(|component| component.kind() == JavaSyntaxKind::RecordComponent)
                .filter_map(|component| {
                    let name = component
                        .children_with_tokens()
                        .filter_map(|element| element.into_token())
                        .find(|token| token.kind() == JavaSyntaxKind::Ident)?
                        .text()
                        .to_owned();
                    let mut ty = resolver.resolve_type(
                        &component
                            .children()
                            .find(|node| node.kind() == JavaSyntaxKind::Type)?,
                    )?;
                    if has_token(&component, JavaSyntaxKind::Ellipsis) {
                        ty = Ty::Array(Box::new(ty));
                    }
                    Some(crate::call_resolver::RecordComponentMetadata {
                        name,
                        descriptor: ty.erasure().descriptor(),
                        ty,
                    })
                })
                .collect()
        });
    if record_components.is_some() {
        batch
            .record_components
            .push((owner.clone(), record_components.clone()));
    }
    let methods_start = batch.methods.len();
    if let Some(body) = node.children().find(|child| {
        matches!(
            child.kind(),
            JavaSyntaxKind::ClassBody | JavaSyntaxKind::EnumBody
        )
    }) {
        collect_member_nodes_batch(
            batch,
            lookup_catalog,
            &owner,
            &body,
            package,
            imports,
            is_interface,
            resolver.type_vars.clone(),
            resolver.variables.clone(),
        );
        for child in body.children().filter(|n| is_type_declaration(n.kind())) {
            collect_source_type_batch(
                batch,
                lookup_catalog,
                &child,
                package,
                imports,
                Some(&owner),
            );
        }
        if node.kind() == JavaSyntaxKind::EnumDecl {
            for constant in body
                .descendants()
                .filter(|n| n.kind() == JavaSyntaxKind::EnumConstant)
            {
                if let Some(name) = constant
                    .children_with_tokens()
                    .filter_map(|element| element.into_token())
                    .find(|token| token.kind() == JavaSyntaxKind::Ident)
                    .map(|token| token.text().to_string())
                {
                    batch.fields.push((
                        owner.clone(),
                        name,
                        format!("L{owner};"),
                        Ty::class(&owner),
                        ACC_PUBLIC | ACC_STATIC | ACC_FINAL | crate::classfile::ACC_ENUM,
                    ));
                }
            }
            let values_sig = MethodSig::new(
                Ustr::from("values"),
                vec![],
                Ty::Array(Box::new(Ty::class(&owner))),
            );
            let values_desc = values_sig.descriptor();
            batch.methods.push((
                owner.clone(),
                values_sig,
                ACC_PUBLIC | ACC_STATIC,
                false,
                values_desc,
                None,
                vec![],
            ));
            let valueof_sig = MethodSig::new(
                Ustr::from("valueOf"),
                vec![Ty::string()],
                Ty::class(&owner),
            );
            let valueof_desc = valueof_sig.descriptor();
            batch.methods.push((
                owner.clone(),
                valueof_sig,
                ACC_PUBLIC | ACC_STATIC,
                false,
                valueof_desc,
                None,
                vec![],
            ));
        }
    }
    if let Some(components) = record_components {
        let canonical = MethodSig::new(
            Ustr::from("<init>"),
            components
                .iter()
                .map(|component| component.ty.clone())
                .collect(),
            Ty::Void,
        );
        let descriptor = canonical.descriptor();
        let has_canonical = batch.methods[methods_start..]
            .iter()
            .any(|(m_owner, sig, _, _, desc, _, _)| {
                m_owner == &owner && sig.name == "<init>" && desc == &descriptor
            });
        if !has_canonical {
            let compact = node
                .children()
                .find(|child| child.kind() == JavaSyntaxKind::ClassBody)
                .and_then(|body| {
                    body.children().find(|child| {
                        child.kind() == JavaSyntaxKind::ConstructorDecl
                            && !child
                                .children()
                                .any(|node| node.kind() == JavaSyntaxKind::FormalParamList)
                    })
                });
            let visibility = compact
                .as_ref()
                .map(|constructor| {
                    constructor
                        .prev_sibling()
                        .filter(|node| node.kind() == JavaSyntaxKind::ModifierList)
                        .map(|node| source_access_flags(&node))
                        .unwrap_or(0)
                })
                .unwrap_or(base_flags)
                & (ACC_PUBLIC | ACC_PROTECTED | ACC_PRIVATE);
            let variable_arity = node
                .children()
                .find(|child| child.kind() == JavaSyntaxKind::RecordComponentList)
                .is_some_and(|list| has_token(&list, JavaSyntaxKind::Ellipsis));
            let params_meta = components
                .iter()
                .map(|component| {
                    (
                        Some(Ustr::from(&component.name)),
                        if compact.is_some() { 0x8000 } else { 0 },
                    )
                })
                .collect();
            batch.methods.push((
                owner.clone(),
                canonical,
                visibility | if variable_arity { ACC_VARARGS } else { 0 },
                false,
                descriptor,
                Some(params_meta),
                vec![],
            ));
        }
        for component in components {
            batch.fields.push((
                owner.clone(),
                component.name.clone(),
                component.descriptor.clone(),
                component.ty.clone(),
                ACC_PRIVATE | ACC_FINAL,
            ));
            let has_accessor = batch.methods[methods_start..]
                .iter()
                .any(|(m_owner, sig, _, _, _, _, _)| {
                    m_owner == &owner && sig.name == component.name.as_str() && sig.params.is_empty()
                });
            if !has_accessor {
                let acc_sig = MethodSig::new(Ustr::from(&component.name), vec![], component.ty);
                let acc_desc = acc_sig.descriptor();
                batch.methods.push((
                    owner.clone(),
                    acc_sig,
                    ACC_PUBLIC,
                    false,
                    acc_desc,
                    None,
                    vec![],
                ));
            }
        }
    }
}

fn collect_member_nodes_batch(
    batch: &mut crate::call_resolver::SourceMemberBatch,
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
                    if let Some(ty) = field.ty().and_then(|ty| resolver.resolve_type(ty.syntax())) {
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
                                let mut field_ty = ty.clone();
                                for _ in declarator
                                    .children_with_tokens()
                                    .filter_map(|element| element.into_token())
                                    .take_while(|token| token.kind() != JavaSyntaxKind::Eq)
                                    .filter(|token| token.kind() == JavaSyntaxKind::LBrack)
                                {
                                    field_ty = Ty::Array(Box::new(field_ty));
                                }
                                let desc = field_ty.erasure().descriptor();
                                batch.fields.push((
                                    owner.to_owned(),
                                    name,
                                    desc,
                                    field_ty,
                                    flags,
                                ));
                            }
                        }
                    }
                }
                pending_flags = 0;
            }
            JavaSyntaxKind::MethodDecl => {
                if let Some(method) = AstMethodDecl::cast(child)
                    && let Some(name) = method.name()
                {
                    let method_tps = source_type_params(method.syntax());
                    let owned_resolver;
                    let m_resolver = if method_tps.is_empty() {
                        &resolver
                    } else {
                        let mut r = resolver.clone();
                        r.type_vars.extend(method_tps);
                        r.add_type_parameter_bounds(method.syntax());
                        owned_resolver = r;
                        &owned_resolver
                    };
                    let return_ty = method
                        .return_type()
                        .and_then(|ty| m_resolver.resolve_type(ty.syntax()))
                        .unwrap_or(Ty::Void);
                    if let Some(params) = source_method_params(method.syntax(), m_resolver) {
                        let mut sig = MethodSig::new(Ustr::from(name.text()), params, return_ty);
                        if !m_resolver.type_vars.is_empty() {
                            sig.type_params = source_type_parameter_names(method.syntax())
                                .into_iter()
                                .map(|name| crate::ty::TypeParam {
                                    name,
                                    id: name.into(),
                                    bounds: m_resolver
                                        .type_vars
                                        .get(name.as_str())
                                        .cloned()
                                        .unwrap_or_default(),
                                })
                                .collect();
                        }
                        let mut flags = pending_flags;
                        if is_interface {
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
                        let throws = source_method_throws(method.syntax(), m_resolver);
                        batch.methods.push((
                            owner.to_owned(),
                            sig,
                            flags,
                            is_interface,
                            descriptor,
                            Some(source_parameter_metadata(method.syntax())),
                            throws,
                        ));
                    }
                }
                pending_flags = 0;
            }
            JavaSyntaxKind::ConstructorDecl => {
                let ctor_tps = source_type_params(&child);
                let owned_resolver;
                let ctor_resolver = if ctor_tps.is_empty() {
                    &resolver
                } else {
                    let mut r = resolver.clone();
                    r.type_vars.extend(ctor_tps);
                    r.add_type_parameter_bounds(&child);
                    owned_resolver = r;
                    &owned_resolver
                };
                if let Some(params) = source_method_params(&child, ctor_resolver) {
                    let mut sig = MethodSig::new(Ustr::from("<init>"), params, Ty::Void);
                    sig.type_params = source_type_parameter_names(&child)
                        .into_iter()
                        .map(|name| {
                            crate::ty::TypeParam::new(
                                name,
                                ctor_resolver
                                    .type_vars
                                    .get(name.as_str())
                                    .cloned()
                                    .unwrap_or_default(),
                            )
                        })
                        .collect();
                    let descriptor = sig.descriptor();
                    let throws = source_method_throws(&child, ctor_resolver);
                    let flags = if child
                        .children()
                        .filter(|node| node.kind() == JavaSyntaxKind::FormalParamList)
                        .any(|list| has_token(&list, JavaSyntaxKind::Ellipsis))
                    {
                        pending_flags | ACC_VARARGS
                    } else {
                        pending_flags
                    };
                    batch.methods.push((
                        owner.to_owned(),
                        sig,
                        flags,
                        false,
                        descriptor,
                        Some(source_parameter_metadata(&child)),
                        throws,
                    ));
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

#[allow(dead_code)]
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
                let ctor_tps = source_type_params(&child);
                let owned_resolver;
                let ctor_resolver = if ctor_tps.is_empty() {
                    &resolver
                } else {
                    let mut r = resolver.clone();
                    r.type_vars.extend(ctor_tps);
                    r.add_type_parameter_bounds(&child);
                    owned_resolver = r;
                    &owned_resolver
                };
                if let Some(params) = source_method_params(&child, ctor_resolver) {
                    let mut sig = MethodSig::new(Ustr::from("<init>"), params, Ty::Void);
                    sig.type_params = source_type_parameter_names(&child).into_iter().map(|name|
                        crate::ty::TypeParam::new(name, ctor_resolver.type_vars.get(name.as_str()).cloned().unwrap_or_default())).collect();
                    let descriptor = sig.descriptor();
                    let throws = source_method_throws(&child, ctor_resolver);
                    let flags = if child
                        .children()
                        .filter(|node| node.kind() == JavaSyntaxKind::FormalParamList)
                        .any(|list| has_token(&list, JavaSyntaxKind::Ellipsis))
                    {
                        pending_flags | ACC_VARARGS
                    } else {
                        pending_flags
                    };
                    catalog.insert_source_method_full(
                        owner,
                        sig,
                        flags,
                        false,
                        descriptor,
                        source_parameter_metadata(&child),
                        throws,
                    );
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
    let method_tps = source_type_params(method.syntax());
    let owned_resolver;
    let resolver = if method_tps.is_empty() {
        resolver
    } else {
        let mut r = resolver.clone();
        r.type_vars.extend(method_tps);
        r.add_type_parameter_bounds(method.syntax());
        owned_resolver = r;
        &owned_resolver
    };
    let return_ty = method
        .return_type()
        .and_then(|ty| resolver.resolve_type(ty.syntax()))
        .unwrap_or(Ty::Void);
    let Some(params) = source_method_params(method.syntax(), resolver) else {
        return;
    };
    let mut sig = MethodSig::new(Ustr::from(name.text()), params, return_ty);
    if !resolver.type_vars.is_empty() {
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
    }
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
    let throws = source_method_throws(method.syntax(), resolver);
    catalog.insert_source_method_full(
        owner,
        sig,
        flags,
        is_interface,
        descriptor,
        source_parameter_metadata(method.syntax()),
        throws,
    );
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
                    .flat_map(|list| {
                        list.children()
                            .filter(|arg| arg.kind() != JavaSyntaxKind::Annotation)
                            .collect::<Vec<_>>()
                    })
                    .map(|arg| {
                        if arg.kind() == JavaSyntaxKind::WildcardType {
                            // In ? extends Check<? super T>, the nested super
                            // belongs to Check, not to the outer wildcard.
                            if arg.children_with_tokens().any(|child| child.kind() == JavaSyntaxKind::SuperKw) {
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
    fn visit(node: &JavaSyntaxNode) -> Option<String> {
        for child in node.children_with_tokens() {
            match child {
                rowan::NodeOrToken::Token(token) if token.kind() == JavaSyntaxKind::Ident => {
                    return Some(token.text().to_string());
                }
                rowan::NodeOrToken::Node(sub)
                    if !matches!(
                        sub.kind(),
                        JavaSyntaxKind::Annotation | JavaSyntaxKind::ModifierList
                    ) =>
                {
                    if let Some(found) = visit(&sub) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }
    visit(node)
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
