use crate::ast::{JavaSyntaxKind as K, JavaSyntaxNode};
use crate::hir::{
    AnnotationLocation, AnnotationUse, ScopedAnnotationGroup, SupertypeAnnotationTarget,
    TypeAnnotationEntry,
};
use crate::ty::Ty;
use std::collections::HashSet;
use ustr::Ustr;
use super::{
    LowerError, LowerResult,
    annotation::lower_annotation_use,
    syntax::{ExprToken, first_ident, source_line},
    types::{TypeResolver, lower_type_with_vars},
};

fn path_error(node: &JavaSyntaxNode) -> LowerError {
    LowerError::Semantic {message: "type annotation path exceeds classfile limits".to_owned(),
        line: source_line(node), range: Some(node.text_range())}
}

fn add_annotations(node: &JavaSyntaxNode, target_kind: u8, index: u16, path: &[(u8,u8)], resolver: &TypeResolver,
    out: &mut Vec<ScopedAnnotationGroup>) -> LowerResult<()> {
    let annotations = node.children().filter(|child| child.kind() == K::Annotation)
        .map(|annotation| lower_annotation_use(&annotation, resolver.package.as_ref(), resolver))
        .collect::<LowerResult<Vec<_>>>()?;
    push(node, annotations, target_kind, index, path, out)
}

fn push(node: &JavaSyntaxNode, annotations: Vec<AnnotationUse>, target_kind: u8, index: u16, path: &[(u8,u8)],
    out: &mut Vec<ScopedAnnotationGroup>) -> LowerResult<()> {
    if annotations.is_empty() { return Ok(()); }
    if path.len() > 255 { return Err(path_error(node)); }
    if let Some(last) = out.last_mut()
        && last.supertype_target.as_ref().is_some_and(|target| {
            target.target == target_kind && target.index == index && target.path == path
        }) {
        last.annotations.extend(annotations);
    } else {
        let location = if matches!(target_kind, 0x00 | 0x01) {
            AnnotationLocation::TypeParameter
        } else {
            AnnotationLocation::TypeUse
        };
        out.push(ScopedAnnotationGroup { location, annotations,
            supertype_target: Some(SupertypeAnnotationTarget {target: target_kind, index, path: path.to_vec()}) });
    }
    Ok(())
}

fn annotated(node: &JavaSyntaxNode) -> bool {
    node.descendants().any(|node| node.kind() == K::Annotation)
}

fn visit(node: &JavaSyntaxNode, target_kind: u8, index: u16, path: &[(u8,u8)], resolver: &TypeResolver,
    out: &mut Vec<ScopedAnnotationGroup>) -> LowerResult<()> {
    if !annotated(node) { return Ok(()); }
    match node.kind() {
        K::Type => {
            let dimensions = node.children_with_tokens().filter_map(|element| element.into_token())
                .filter(|token| token.kind() == K::LBrack).count();
            let mut element_path = path.to_vec();
            element_path.extend(std::iter::repeat_n((0,0), dimensions));
            let mut before_base = true;
            let mut seen_dimensions = 0;
            for element in node.children_with_tokens() {
                match element {
                    rowan::NodeOrToken::Token(token) if token.kind() == K::LBrack => seen_dimensions += 1,
                    rowan::NodeOrToken::Node(child) if child.kind() == K::Annotation => {
                        let mut annotation_path = path.to_vec();
                        annotation_path.extend(std::iter::repeat_n((0,0), if before_base {dimensions} else {seen_dimensions}));
                        let annotation = lower_annotation_use(&child, resolver.package.as_ref(), resolver)?;
                        push(node, vec![annotation], target_kind, index, &annotation_path, out)?;
                    }
                    rowan::NodeOrToken::Node(child) if matches!(child.kind(), K::ClassType | K::PrimitiveType) => {
                        visit(&child, target_kind, index, &element_path, resolver, out)?;
                        before_base = false;
                    }
                    _ => {}
                }
            }
        }
        K::ClassType => {
            let mut prefix = node.children_with_tokens().filter_map(|element| element.into_token())
                .find(|token| token.kind() == K::Ident).map(|token| token.text().to_owned()).unwrap_or_default();
            let mut current_path = path.to_vec();
            for child in node.children() {
                if child.kind() == K::ClassTypeSegment {
                    let segment = child.children_with_tokens().filter_map(|element| element.into_token())
                        .find(|token| token.kind() == K::Ident).map(|token| token.text().to_owned()).unwrap_or_default();
                    let qualifier_is_type = resolver.resolve_type_name(&prefix, source_line(node), &Default::default()).is_ok();
                    prefix.push('.');prefix.push_str(&segment);
                    if qualifier_is_type {
                        let is_static = resolver.resolve_type_name(&prefix, source_line(node), &Default::default())
                            .is_ok_and(|ty| resolver.member_type_flags(&ty) & crate::classfile::ACC_STATIC != 0);
                        if is_static {current_path = path.to_vec();} else {current_path.push((1,0));}
                    }
                    add_annotations(&child, target_kind, index, &current_path, resolver, out)?;
                    for arguments in child.children().filter(|node| node.kind() == K::TypeArgList) {
                        visit(&arguments, target_kind, index, &current_path, resolver, out)?;
                    }
                } else if child.kind() == K::TypeArgList {
                    visit(&child, target_kind, index, &current_path, resolver, out)?;
                }
            }
        }
        K::TypeArgList => {
            let mut argument = 0usize;
            let mut leading = Vec::new();
            for child in node.children() {
                if child.kind() == K::Annotation {
                    leading.push(lower_annotation_use(&child, resolver.package.as_ref(), resolver)?);
                    continue;
                }
                if !leading.is_empty() || annotated(&child) {
                    let position = u8::try_from(argument).map_err(|_| path_error(&child))?;
                    let mut argument_path = path.to_vec();argument_path.push((3,position));
                    let mut leading_path = argument_path.clone();
                    if child.kind() == K::Type {
                        let dimensions = child.children_with_tokens().filter_map(|element| element.into_token())
                            .filter(|token| token.kind() == K::LBrack).count();
                        leading_path.extend(std::iter::repeat_n((0,0), dimensions));
                    }
                    push(node, std::mem::take(&mut leading), target_kind, index, &leading_path, out)?;
                    visit(&child, target_kind, index, &argument_path, resolver, out)?;
                }
                if matches!(child.kind(), K::Type | K::WildcardType) {argument += 1;}
            }
        }
        K::WildcardType => {
            add_annotations(node, target_kind, index, path, resolver, out)?;
            let mut bound_path = path.to_vec();bound_path.push((2,0));
            for bound in node.children().filter(|child| child.kind() == K::Type) {
                visit(&bound, target_kind, index, &bound_path, resolver, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn collect_type_param_bounds(
    root: &JavaSyntaxNode,
    param_target: u8,
    bound_target: u8,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
    out: &mut Vec<ScopedAnnotationGroup>,
) -> LowerResult<()> {
    let Some(list) = root.children().find(|node| node.kind() == K::TypeParamList) else {
        return Ok(());
    };
    if !annotated(&list) {
        return Ok(());
    }
    let mut local_vars = type_vars.clone();
    for tp in list.children().filter(|n| n.kind() == K::TypeParam) {
        if let Some(ident) = first_ident(&tp) {
            local_vars.insert(Ustr::from(ident.text()));
        }
    }
    for (param_idx, tp) in list.children().filter(|n| n.kind() == K::TypeParam).enumerate() {
        let Ok(param_idx_u8) = u8::try_from(param_idx) else {
            continue;
        };
        add_annotations(&tp, param_target, param_idx_u8 as u16, &[], resolver, out)?;
        let Some(type_bound) = tp.children().find(|n| n.kind() == K::TypeBound) else {
            continue;
        };
        if !annotated(&type_bound) {
            continue;
        }
        let bounds: Vec<JavaSyntaxNode> = type_bound
            .children()
            .filter(|n| n.kind() == K::Type)
            .collect();
        let first_is_interface = bounds.first().is_some_and(|first| {
            lower_type_with_vars(first, &local_vars, resolver)
                .ok()
                .is_some_and(|ty| match &ty {
                    Ty::TypeVar(..) => false,
                    Ty::Class(name) | Ty::Applied(name, _) => {
                        resolver.catalog.is_interface(name.as_str())
                    }
                    Ty::Enclosed(_, member) => {
                        resolver.catalog.is_interface(&member.internal_name())
                    }
                    _ => false,
                })
        });
        let offset = usize::from(first_is_interface);
        for (raw_idx, bound_node) in bounds.iter().enumerate() {
            let Ok(bound_idx_u8) = u8::try_from(raw_idx + offset) else {
                continue;
            };
            let packed = ((param_idx_u8 as u16) << 8) | (bound_idx_u8 as u16);
            visit(bound_node, bound_target, packed, &[], resolver, out)?;
        }
    }
    Ok(())
}

pub(super) fn collect(root: &JavaSyntaxNode, resolver: &TypeResolver) -> LowerResult<Vec<ScopedAnnotationGroup>> {
    let mut result = Vec::new();
    let resolver = resolver.declaration_annotation_scope();
    let mut type_vars = HashSet::new();
    for clause in root.children().filter(|node| matches!(node.kind(), K::ExtendsClause | K::ImplementsClause)) {
        let superclass = clause.kind() == K::ExtendsClause && root.kind() != K::InterfaceDecl;
        for (position, ty) in clause.children().filter(|node| node.kind() == K::Type).enumerate() {
            visit(&ty, 0x10, if superclass {u16::MAX} else {position as u16}, &[], &resolver, &mut result)?;
        }
    }
    for name in resolver.declared_type_var_names() {
        type_vars.insert(name);
    }
    collect_type_param_bounds(root, 0x00, 0x11, &type_vars, &resolver, &mut result)?;
    Ok(result)
}

pub(super) fn collect_method_type_annotations(
    method: &JavaSyntaxNode,
    return_type: Option<&JavaSyntaxNode>,
    return_extra_dims: usize,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
) -> LowerResult<Vec<TypeAnnotationEntry>> {
    let mut groups = Vec::new();
    collect_type_param_bounds(method, 0x01, 0x12, type_vars, resolver, &mut groups)?;
    if let Some(ret_node) = return_type
        && annotated(ret_node)
    {
        let base_path: Vec<(u8, u8)> = std::iter::repeat_n((0, 0), return_extra_dims).collect();
        visit(ret_node, 0x14, 0, &base_path, resolver, &mut groups)?;
    }
    Ok(groups
        .into_iter()
        .filter_map(|g| {
            let target = g.supertype_target?;
            Some(TypeAnnotationEntry {
                target: target.target,
                parameter: target.index,
                path: target.path,
                annotations: g.annotations,
            })
        })
        .collect())
}

pub(super) fn collect_formal_param_type_annotations(
    param: &JavaSyntaxNode,
    ty_node: &JavaSyntaxNode,
    resolver: &TypeResolver,
) -> LowerResult<Vec<(Vec<(u8, u8)>, Vec<AnnotationUse>)>> {
    let mut entries: Vec<(Vec<(u8, u8)>, Vec<AnnotationUse>)> = Vec::new();
    let has_ellipsis = param
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .any(|t| t.kind() == K::Ellipsis);
    let post_bracks = param
        .children_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| t.kind() == K::LBrack)
        .count();
    let extra_dims = usize::from(has_ellipsis) + post_bracks;

    // 1. Direct `K::Annotation` children on `FormalParam` (varargs `...` or post-name `[]`).
    let mut seen_type = false;
    let mut seen_ident = false;
    let mut seen_post_bracks = 0usize;
    for elem in param.children_with_tokens() {
        match elem {
            rowan::NodeOrToken::Node(child) if child.kind() == K::Type => {
                seen_type = true;
            }
            rowan::NodeOrToken::Token(tok) if tok.kind() == K::Ident && seen_type => {
                seen_ident = true;
            }
            rowan::NodeOrToken::Token(tok) if tok.kind() == K::LBrack && seen_ident => {
                seen_post_bracks += 1;
            }
            rowan::NodeOrToken::Node(child) if child.kind() == K::Annotation && seen_type => {
                let ann = lower_annotation_use(&child, resolver.package.as_ref(), resolver)?;
                let path = if !seen_ident {
                    // Annotation directly before `...` annotates the outermost varargs array type.
                    Vec::new()
                } else {
                    std::iter::repeat_n((0, 0), seen_post_bracks).collect()
                };
                entries.push((path, vec![ann]));
            }
            _ => {}
        }
    }

    // 2. Annotations inside `K::Type` (qualified types like `java.util.@Nullable Optional<T>`,
    //    type arguments like `List<@Nullable String>`, array brackets like `Object @Nullable []`).
    if annotated(ty_node) {
        let base_path: Vec<(u8, u8)> = std::iter::repeat_n((0, 0), extra_dims).collect();
        let mut groups = Vec::new();
        visit(ty_node, 0x16, 0, &base_path, resolver, &mut groups)?;
        for g in groups {
            if let Some(target) = g.supertype_target {
                entries.push((target.path, g.annotations));
            }
        }
    }

    Ok(entries)
}

pub(super) fn anonymous(tokens: &[ExprToken], interface: bool, resolver: &TypeResolver) -> LowerResult<Vec<ScopedAnnotationGroup>> {
    if !tokens.iter().any(|token| token.kind == K::At) {return Ok(Vec::new());}
    // Reuse the type parser for the original creation type tokens. This wrapper
    // is only a syntax container; no declaration from it enters the catalog.
    let mut source = "class __TypeAnnotations extends ".to_owned();
    let mut identifiers = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if index != 0 { source.push(' '); }
        if token.kind == K::Ident
            && matches!(token.text.as_str(), "_" | "var" | "yield" | "record" | "sealed" | "permits")
        { identifiers.push(source.len()); }
        source.push_str(&token.text);
    }
    source.push_str(" {}");
    let parsed = crate::parser::Parser::parse_with_identifier_offsets(&source, &identifiers);
    if !parsed.errors.is_empty() {return Err(LowerError::UnsupportedExpression);}
    let root = JavaSyntaxNode::new_root(parsed.green_node);
    let ty = root.descendants().find(|node| node.kind() == K::ExtendsClause)
        .and_then(|node| node.children().find(|node| node.kind() == K::Type)).ok_or(LowerError::MissingType)?;
    let mut result = Vec::new();
    visit(&ty, 0x10, if interface {0} else {u16::MAX}, &[], resolver, &mut result)?;
    Ok(result)
}
