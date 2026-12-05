use crate::ast::{JavaSyntaxKind as K, JavaSyntaxNode};
use crate::hir::{AnnotationLocation, AnnotationUse, ScopedAnnotationGroup, SupertypeAnnotationTarget};
use super::{LowerError, LowerResult, annotation::lower_annotation_use, syntax::{ExprToken, source_line}, types::TypeResolver};

fn path_error(node: &JavaSyntaxNode) -> LowerError {
    LowerError::Semantic {message: "type annotation path exceeds classfile limits".to_owned(),
        line: source_line(node), range: Some(node.text_range())}
}

fn add_annotations(node: &JavaSyntaxNode, index: u16, path: &[(u8,u8)], resolver: &TypeResolver,
    out: &mut Vec<ScopedAnnotationGroup>) -> LowerResult<()> {
    let annotations = node.children().filter(|child| child.kind() == K::Annotation)
        .map(|annotation| lower_annotation_use(&annotation, resolver.package.as_ref(), resolver))
        .collect::<LowerResult<Vec<_>>>()?;
    push(node, annotations, index, path, out)
}

fn push(node: &JavaSyntaxNode, annotations: Vec<AnnotationUse>, index: u16, path: &[(u8,u8)],
    out: &mut Vec<ScopedAnnotationGroup>) -> LowerResult<()> {
    if annotations.is_empty() { return Ok(()); }
    if path.len() > 255 { return Err(path_error(node)); }
    if let Some(last) = out.last_mut()
        && last.supertype_target.as_ref().is_some_and(|target| target.index == index && target.path == path) {
        last.annotations.extend(annotations);
    } else {
        out.push(ScopedAnnotationGroup { location: AnnotationLocation::TypeUse, annotations,
            supertype_target: Some(SupertypeAnnotationTarget {index, path: path.to_vec()}) });
    }
    Ok(())
}

fn annotated(node: &JavaSyntaxNode) -> bool {
    node.descendants().any(|node| node.kind() == K::Annotation)
}

fn visit(node: &JavaSyntaxNode, index: u16, path: &[(u8,u8)], resolver: &TypeResolver,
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
                        push(node, vec![annotation], index, &annotation_path, out)?;
                    }
                    rowan::NodeOrToken::Node(child) if matches!(child.kind(), K::ClassType | K::PrimitiveType) => {
                        visit(&child, index, &element_path, resolver, out)?;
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
                    add_annotations(&child, index, &current_path, resolver, out)?;
                    for arguments in child.children().filter(|node| node.kind() == K::TypeArgList) {
                        visit(&arguments, index, &current_path, resolver, out)?;
                    }
                } else if child.kind() == K::TypeArgList {
                    visit(&child, index, &current_path, resolver, out)?;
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
                    push(node, std::mem::take(&mut leading), index, &leading_path, out)?;
                    visit(&child, index, &argument_path, resolver, out)?;
                }
                if matches!(child.kind(), K::Type | K::WildcardType) {argument += 1;}
            }
        }
        K::WildcardType => {
            add_annotations(node, index, path, resolver, out)?;
            let mut bound_path = path.to_vec();bound_path.push((2,0));
            for bound in node.children().filter(|child| child.kind() == K::Type) {
                visit(&bound, index, &bound_path, resolver, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn collect(root: &JavaSyntaxNode, resolver: &TypeResolver) -> LowerResult<Vec<ScopedAnnotationGroup>> {
    let mut result = Vec::new();
    let resolver = resolver.declaration_annotation_scope();
    for clause in root.children().filter(|node| matches!(node.kind(), K::ExtendsClause | K::ImplementsClause)) {
        let superclass = clause.kind() == K::ExtendsClause && root.kind() != K::InterfaceDecl;
        for (position, ty) in clause.children().filter(|node| node.kind() == K::Type).enumerate() {
            visit(&ty, if superclass {u16::MAX} else {position as u16}, &[], &resolver, &mut result)?;
        }
    }
    Ok(result)
}

pub(super) fn anonymous(tokens: &[ExprToken], interface: bool, resolver: &TypeResolver) -> LowerResult<Vec<ScopedAnnotationGroup>> {
    if !tokens.iter().any(|token| token.kind == K::At) {return Ok(Vec::new());}
    // Reuse the type parser for the original creation type tokens. This wrapper
    // is only a syntax container; no declaration from it enters the catalog.
    let source = format!("class __TypeAnnotations extends {} {{}}", tokens.iter().map(|token| token.text.as_str()).collect::<Vec<_>>().join(" "));
    let parsed = crate::parser::Parser::parse(&source);
    if !parsed.errors.is_empty() {return Err(LowerError::UnsupportedExpression);}
    let root = JavaSyntaxNode::new_root(parsed.green_node);
    let ty = root.descendants().find(|node| node.kind() == K::ExtendsClause)
        .and_then(|node| node.children().find(|node| node.kind() == K::Type)).ok_or(LowerError::MissingType)?;
    let mut result = Vec::new();
    visit(&ty, if interface {0} else {u16::MAX}, &[], resolver, &mut result)?;
    Ok(result)
}
