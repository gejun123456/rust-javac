use crate::ast::{AnnotationDecl, AstNode, JavaSyntaxKind, JavaSyntaxNode};
use crate::call_resolver::ClassCatalog;
use crate::hir::lowering::literal::parse_int_literal;
use crate::hir::lowering::member::{MemberOptions, lower_members};
use crate::hir::lowering::signature::lower_type_params;
use crate::hir::lowering::syntax::{ExprToken, qualified_name_text, source_line, tokens_in_first_parens};
use crate::hir::lowering::types::TypeResolver;
use crate::hir::lowering::unit::internal_class_name;
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::*;
use crate::ty::Ty;
use ustr::Ustr;

pub(super) fn lower_annotation_decl(
    annotation: AnnotationDecl,
    access_flags: u16,
    modifiers: Option<&JavaSyntaxNode>,
    package: Option<&Package>,
    imports: &[Import],
    catalog: &ClassCatalog,
    owner: Option<&str>,
) -> LowerResult<TypeDecl> {
    let name = annotation.name().ok_or(LowerError::MissingClassName)?;
    let internal_name = owner
        .map(str::to_owned)
        .unwrap_or_else(|| internal_class_name(package, name.text()));
    let resolver = TypeResolver::for_class(package, imports, &internal_name, catalog)?;
    let annotations = lower_annotation_uses(modifiers, package, &resolver.declaration_annotation_scope())?;
    let type_params = lower_type_params(annotation.syntax(), &resolver)?;
    let mut members = annotation
        .body()
        .map(|body| {
            lower_members(
                body.syntax(),
                &type_params,
                &resolver,
                Some(Ustr::from(&internal_name)),
                MemberOptions {
                    default_field_flags: crate::classfile::ACC_PUBLIC
                        | crate::classfile::ACC_STATIC
                        | crate::classfile::ACC_FINAL,
                    default_method_flags: crate::classfile::ACC_PUBLIC,
                    lower_constructors: false,
                    ..MemberOptions::default()
                },
            )
        })
        .transpose()?
        .unwrap_or_default();
    for method in &mut members.methods {
        if method.root_block.is_none() {
            method.access_flags |= crate::classfile::ACC_ABSTRACT;
        }
    }

    Ok(TypeDecl {
        id: HirId(0),
        source_line: Some(source_line(annotation.syntax())),
        name: Ustr::from(&internal_name),
        kind: TypeDeclKind::Annotation,
        access_flags: access_flags
            | crate::classfile::ACC_INTERFACE
            | crate::classfile::ACC_ABSTRACT
            | crate::classfile::ACC_ANNOTATION,
        super_class: None,
        interfaces: vec![Ty::class("java/lang/annotation/Annotation")],
        type_params,
        generic_signature: None,
        fields: members.fields,
        initializers: members.initializers,
        methods: members.methods,
        inner_types: members.inner_types,
        anonymous: None,
        record_components: Vec::new(),
        permitted_subclasses: None,
        non_sealed: false,
        annotations,
        scoped_annotation_groups: collect_scoped_annotation_groups(annotation.syntax(), &resolver)?,
    })
}

pub(super) fn collect_scoped_annotation_groups(
    root: &JavaSyntaxNode,
    resolver: &TypeResolver,
) -> LowerResult<Vec<ScopedAnnotationGroup>> {
    fn visit(
        node: &JavaSyntaxNode,
        is_root: bool,
        leading_location: Option<AnnotationLocation>,
        resolver: &TypeResolver,
        out: &mut Vec<ScopedAnnotationGroup>,
    ) -> LowerResult<()> {
        if !is_root
            && matches!(
                node.kind(),
                JavaSyntaxKind::ClassDecl
                    | JavaSyntaxKind::InterfaceDecl
                    | JavaSyntaxKind::EnumDecl
                    | JavaSyntaxKind::RecordDecl
                    | JavaSyntaxKind::AnnotationDecl
            )
        {
            return Ok(());
        }

        let skip_modifier_list = matches!(
            node.kind(),
            JavaSyntaxKind::CompilationUnit
                | JavaSyntaxKind::ClassBody
                | JavaSyntaxKind::EnumBody
                | JavaSyntaxKind::ClassDecl
                | JavaSyntaxKind::InterfaceDecl
                | JavaSyntaxKind::EnumDecl
                | JavaSyntaxKind::RecordDecl
                | JavaSyntaxKind::AnnotationDecl
                | JavaSyntaxKind::FieldDecl
                | JavaSyntaxKind::MethodDecl
                | JavaSyntaxKind::ConstructorDecl
                | JavaSyntaxKind::FormalParam
        );

        let mut consecutive_type_annos = Vec::new();
        let mut at_leading = leading_location.is_some();
        let flush_location = |node_kind: JavaSyntaxKind, leading: bool| {
            if leading && leading_location != Some(AnnotationLocation::Method) {
                return leading_location.unwrap();
            }
            if leading || node_kind == JavaSyntaxKind::MethodDecl {
                if node.children_with_tokens().filter_map(|element| element.into_token())
                    .any(|token| token.kind() == JavaSyntaxKind::VoidKw)
                    || node.children().filter(|child| matches!(child.kind(), JavaSyntaxKind::Type | JavaSyntaxKind::PrimitiveType))
                        .any(|ty| ty.descendants_with_tokens().filter_map(|element| element.into_token())
                            .any(|token| token.kind() == JavaSyntaxKind::VoidKw)) {
                    AnnotationLocation::VoidMethod
                } else {
                    AnnotationLocation::Method
                }
            } else if node_kind == JavaSyntaxKind::TypeParam {
                AnnotationLocation::TypeParameter
            } else {
                AnnotationLocation::TypeUse
            }
        };
        for element in node.children_with_tokens() {
            match element {
                rowan::NodeOrToken::Token(token) => {
                    // Nested annotations after `default` are annotation values,
                    // whose validity is checked by validate_value, not type uses.
                    if matches!(
                        node.kind(),
                        JavaSyntaxKind::AnnotationElemDecl | JavaSyntaxKind::MethodDecl
                    ) && token.kind() == JavaSyntaxKind::DefaultKw
                    {
                        break;
                    }
                    if !matches!(
                        token.kind(),
                        JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment
                    ) {
                        if !consecutive_type_annos.is_empty() {
                            out.push(ScopedAnnotationGroup {
                                supertype_target: None,
                                location: flush_location(node.kind(), at_leading),
                                annotations: std::mem::take(&mut consecutive_type_annos),
                            });
                        }
                        at_leading = false;
                    }
                }
                rowan::NodeOrToken::Node(child) => {
                    if child.kind() == JavaSyntaxKind::Annotation {
                        let lowered =
                            lower_annotation_use(&child, resolver.package.as_ref(), resolver)?;
                        consecutive_type_annos.push(lowered);
                        continue;
                    }
                    if !consecutive_type_annos.is_empty() {
                        out.push(ScopedAnnotationGroup {
                            supertype_target: None,
                            location: flush_location(node.kind(), at_leading),
                            annotations: std::mem::take(&mut consecutive_type_annos),
                        });
                    }
                    at_leading = false;
                    if child.kind() == JavaSyntaxKind::ModifierList {
                        // Local type modifiers are siblings inside a Block.
                        // Their declaration owns these annotations and validates
                        // them separately, just like a member type declaration.
                        let local_type_modifiers = child.next_sibling().is_some_and(|next| matches!(next.kind(),
                            JavaSyntaxKind::ClassDecl | JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::EnumDecl
                                | JavaSyntaxKind::RecordDecl | JavaSyntaxKind::AnnotationDecl));
                        if skip_modifier_list || local_type_modifiers {
                            continue;
                        }
                        let loc = match node.kind() {
                            JavaSyntaxKind::LocalVarDecl
                            | JavaSyntaxKind::Resource
                            | JavaSyntaxKind::CatchClause
                            | JavaSyntaxKind::ForInit
                            | JavaSyntaxKind::ForStmt
                            | JavaSyntaxKind::ForEach => AnnotationLocation::LocalVariable,
                            JavaSyntaxKind::LambdaParam => AnnotationLocation::Parameter,
                            JavaSyntaxKind::RecordComponent => AnnotationLocation::RecordComponent,
                            JavaSyntaxKind::EnumConstant => AnnotationLocation::Field,
                            JavaSyntaxKind::TypeParam => AnnotationLocation::TypeParameter,
                            _ => AnnotationLocation::TypeUse,
                        };
                        let annos = lower_annotation_uses(
                            Some(&child),
                            resolver.package.as_ref(),
                            resolver,
                        )?;
                        if !annos.is_empty() {
                            out.push(ScopedAnnotationGroup {
                                supertype_target: None,
                                location: loc,
                                annotations: annos,
                            });
                        }
                        continue;
                    }
                    let mut location = (node.kind() == JavaSyntaxKind::MethodDecl
                        && child.kind() == JavaSyntaxKind::Type).then_some(AnnotationLocation::Method);
                    if node.kind() == JavaSyntaxKind::RecordComponent && child.kind() == JavaSyntaxKind::Type {
                        location = Some(AnnotationLocation::RecordComponent);
                    }
                    if child.kind() == JavaSyntaxKind::Type {
                        let next = std::iter::successors(child.next_sibling_or_token(), |token| token.next_sibling_or_token())
                            .find(|token| !matches!(token.kind(), JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment));
                        let previous = std::iter::successors(child.prev_sibling_or_token(), |token| token.prev_sibling_or_token())
                            .find(|token| !matches!(token.kind(), JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment | JavaSyntaxKind::FinalKw));
                        if next.is_some_and(|token| token.kind() == JavaSyntaxKind::Ident)
                            && (node.kind() == JavaSyntaxKind::PatternExpr || previous.is_some_and(|token| token.kind() == JavaSyntaxKind::InstanceofKw)) {
                            location = Some(AnnotationLocation::LocalVariable);
                        }
                    }
                    let header_scope = matches!(node.kind(), JavaSyntaxKind::ClassDecl
                        | JavaSyntaxKind::InterfaceDecl | JavaSyntaxKind::EnumDecl
                        | JavaSyntaxKind::RecordDecl | JavaSyntaxKind::AnnotationDecl)
                        && matches!(child.kind(), JavaSyntaxKind::TypeParamList
                            | JavaSyntaxKind::ExtendsClause | JavaSyntaxKind::ImplementsClause);
                    let header_resolver = header_scope.then(|| resolver.declaration_annotation_scope());
                    visit(&child, false, location,
                        header_resolver.as_ref().unwrap_or(resolver), out)?;
                }
            }
        }
        if !consecutive_type_annos.is_empty() {
            out.push(ScopedAnnotationGroup {
                supertype_target: None,
                location: flush_location(node.kind(), at_leading),
                annotations: consecutive_type_annos,
            });
        }
        Ok(())
    }

    let mut groups = Vec::new();
    visit(root, true, None, resolver, &mut groups)?;
    groups.extend(super::super_annotations::collect(root, resolver)?);
    Ok(groups)
}

pub(super) fn lower_annotation_uses(
    modifiers: Option<&JavaSyntaxNode>,
    package: Option<&Package>,
    resolver: &TypeResolver,
) -> LowerResult<Vec<AnnotationUse>> {
    let Some(modifiers) = modifiers else {
        return Ok(Vec::new());
    };

    modifiers
        .children()
        .filter(|child| child.kind() == JavaSyntaxKind::Annotation)
        .map(|annotation| lower_annotation_use(&annotation, package, resolver))
        .collect()
}

pub(super) fn lower_annotation_use(
    annotation: &JavaSyntaxNode,
    _package: Option<&Package>,
    resolver: &TypeResolver,
) -> LowerResult<AnnotationUse> {
    let name = qualified_name_text(annotation)?;
    let internal_name = resolver
        .resolve_type_name(&name, source_line(annotation), &std::collections::HashSet::new())?
        .internal_name();

    Ok(AnnotationUse {
        descriptor: format!("L{internal_name};"),
        elements: annotation_elements(annotation, resolver)?,
    })
}

fn annotation_elements(
    annotation: &JavaSyntaxNode,
    resolver: &TypeResolver,
) -> LowerResult<Vec<AnnotationElement>> {
    let Ok(tokens) = tokens_in_first_parens(annotation) else {
        return Ok(Vec::new());
    };
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    split_annotation_args(tokens)
        .into_iter()
        .map(|tokens| lower_annotation_element(tokens, resolver))
        .collect()
}

fn split_annotation_args(tokens: Vec<ExprToken>) -> Vec<Vec<ExprToken>> {
    let mut groups = Vec::new();
    let mut current = Vec::new();
    let mut depth = 0usize;

    for token in tokens {
        match token.kind {
            JavaSyntaxKind::LParen | JavaSyntaxKind::LBrace | JavaSyntaxKind::LBrack => {
                depth += 1;
                current.push(token);
            }
            JavaSyntaxKind::RParen | JavaSyntaxKind::RBrace | JavaSyntaxKind::RBrack => {
                depth = depth.saturating_sub(1);
                current.push(token);
            }
            JavaSyntaxKind::Comma if depth == 0 => {
                if !current.is_empty() {
                    groups.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(token),
        }
    }

    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

fn lower_annotation_element(
    tokens: Vec<ExprToken>,
    resolver: &TypeResolver,
) -> LowerResult<AnnotationElement> {
    let (name, value_tokens) = split_named_annotation_value(&tokens);
    Ok(AnnotationElement {
        name: Ustr::from(name),
        value: lower_annotation_value(value_tokens, resolver)?,
    })
}

fn split_named_annotation_value(tokens: &[ExprToken]) -> (&str, &[ExprToken]) {
    if tokens.len() >= 2
        && tokens[0].kind == JavaSyntaxKind::Ident
        && tokens[1].kind == JavaSyntaxKind::Eq
    {
        (&tokens[0].text, &tokens[2..])
    } else {
        ("value", tokens)
    }
}

pub(super) fn lower_annotation_value(
    tokens: &[ExprToken],
    resolver: &TypeResolver,
) -> LowerResult<AnnotationValue> {
    use JavaSyntaxKind::*;
    if tokens.iter().any(|token| token.kind == NewKw) {
        return Err(LowerError::Semantic {
            message: "annotation value must be a constant expression".to_owned(),
            line: tokens.first().map_or(1, |token| token.line), range: None,
        });
    }
    if tokens.len() == 1 && tokens[0].kind == Ident
        && let Some(field) = resolver.annotation_field(&tokens[0].text, tokens[0].line)?
        && field.access_flags & crate::classfile::ACC_ENUM != 0 {
        return Ok(AnnotationValue::Enum {
            descriptor: field.ty.descriptor(),
            constant: Ustr::from(field.name.as_str()),
        });
    }
    if tokens.first().is_some_and(|t| t.kind == LBrace)
        && tokens.last().is_some_and(|t| t.kind == RBrace)
    {
        let values = split_annotation_args(tokens[1..tokens.len() - 1].to_vec())
            .into_iter()
            .map(|group| lower_annotation_value(&group, resolver))
            .collect::<LowerResult<Vec<_>>>()?;
        return Ok(AnnotationValue::Array(values));
    }
    if tokens.last().is_some_and(|t| t.kind == ClassKw) {
        let mut body = crate::hir::lowering::expr::BodyBuilder::new(resolver.clone());
        if let Some(id) = body.lower_expr_tokens(tokens)?
            && let Expr::ClassLiteral(ty) = &body.body.exprs[id]
        {
            return Ok(AnnotationValue::Class(ty.clone()));
        }
        return Err(LowerError::UnsupportedExpression);
    }
    if tokens.first().is_some_and(|t| t.kind == At) {
        let end = tokens
            .iter()
            .position(|t| t.kind == LParen)
            .unwrap_or(tokens.len());
        let name = tokens[1..end]
            .iter()
            .map(|t| t.text.as_str())
            .collect::<String>();
        let owner = resolver
            .resolve_type_name(&name, tokens[0].line, &std::collections::HashSet::new())?
            .internal_name();
        let elements = if end < tokens.len() {
            split_annotation_args(tokens[end + 1..tokens.len() - 1].to_vec())
                .into_iter()
                .map(|group| lower_annotation_element(group, resolver))
                .collect::<LowerResult<Vec<_>>>()?
        } else {
            Vec::new()
        };
        return Ok(AnnotationValue::Annotation(Box::new(AnnotationUse {
            descriptor: format!("L{owner};"),
            elements,
        })));
    }
    if tokens.len() >= 3
        && tokens[tokens.len() - 2].kind == Dot
        && tokens.last().is_some_and(|t| t.kind == Ident)
    {
        let name = tokens[..tokens.len() - 2]
            .iter()
            .map(|t| t.text.as_str())
            .collect::<String>();
        if let Some(owner) = resolver.resolve_class_reference(&name)
            && resolver.catalog.class_access_flags(&owner) & crate::classfile::ACC_ENUM != 0
        {
            return Ok(AnnotationValue::Enum {
                descriptor: format!("L{owner};"),
                constant: Ustr::from(&tokens.last().unwrap().text),
            });
        }
    }
    let mut body = crate::hir::lowering::expr::BodyBuilder::new(resolver.clone());
    if let Some(expr) = body.lower_expr_tokens(tokens)? {
        return Ok(AnnotationValue::Expression {
            body: body.body,
            expr,
        });
    }
    let Some(token) = tokens
        .iter()
        .find(|token| token.kind != JavaSyntaxKind::Comma)
    else {
        return Err(LowerError::UnsupportedExpression);
    };

    match token.kind {
        JavaSyntaxKind::StringLiteral => match crate::hir::lowering::literal::string_literal_value(&token.text) {
            crate::hir::lowering::literal::StringLiteralValue::Utf8(s) => Ok(AnnotationValue::String(s)),
            crate::hir::lowering::literal::StringLiteralValue::Utf16(units) => Ok(AnnotationValue::StringUnits(units)),
        },
        JavaSyntaxKind::IntLiteral => Ok(AnnotationValue::Int(parse_int_literal(&token.text))),
        JavaSyntaxKind::TrueKw => Ok(AnnotationValue::Boolean(true)),
        JavaSyntaxKind::FalseKw => Ok(AnnotationValue::Boolean(false)),
        _ => Err(LowerError::UnsupportedExpression),
    }
}
