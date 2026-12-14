use crate::ast::{AstNode, ClassBody, FieldDecl as AstFieldDecl, MethodDecl as AstMethodDecl};
use crate::ast::{JavaSyntaxKind, JavaSyntaxNode};
use crate::hir::lowering::expr::BodyBuilder;
use crate::hir::lowering::modifiers::{access_flags, has_code};
use crate::hir::lowering::signature::{lower_type_params, method_signature};
use crate::hir::lowering::stmt::lower_block;
use crate::hir::lowering::syntax::{first_ident, initializer_tokens, last_ident, source_line};
use crate::hir::lowering::types::{TypeResolver, lower_type_with_vars};
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::*;
use crate::ty::{MethodSig, Ty};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use ustr::Ustr;

#[derive(Default)]
pub(super) struct ClassMembers {
    pub fields: Vec<FieldDecl>,
    pub initializers: Vec<InitializerDecl>,
    pub methods: Vec<MethodDecl>,
    pub inner_types: Vec<Arc<TypeDecl>>,
}

#[derive(Clone, Default)]
pub(super) struct MemberOptions {
    pub anonymous_counter: Option<Rc<RefCell<std::collections::HashMap<String, u32>>>>,
    pub constant_locals: std::collections::HashMap<Ustr, crate::hir::constant::ConstantValue>,
    pub default_field_flags: u16,
    pub default_method_flags: u16,
    pub lower_constructors: bool,
    pub skip_compact_constructors: bool,
    pub allow_default_methods: bool,
    pub captured_locals: Vec<CapturedField>,
}

impl MemberOptions {
    pub(super) fn class() -> Self {
        Self {
            lower_constructors: true,
            ..Self::default()
        }
    }
}

pub(super) fn lower_class_members(
    body: ClassBody,
    class_type_params: &[crate::ty::TypeParam],
    resolver: &TypeResolver,
    enclosing_static_owner: Option<Ustr>,
) -> LowerResult<ClassMembers> {
    lower_members(
        body.syntax(),
        class_type_params,
        resolver,
        enclosing_static_owner,
        MemberOptions::class(),
    )
}

struct MethodJob {
    range: text_size::TextRange,
    index: u32,
    flags: u16,
    annotations: Vec<AnnotationUse>,
}

// A local declaration or an anonymous class can allocate a name from the
// enclosing type's shared counter. Keep them on the original ordered path.
fn independent_method(node: &JavaSyntaxNode) -> bool {
    use JavaSyntaxKind::*;
    let mut saw_new = false;
    let mut dot = false;
    for token in node.descendants_with_tokens().filter_map(|e| e.into_token()) {
        match token.kind() {
            Whitespace | Comment => continue,
            ClassKw if !dot => return false,
            InterfaceKw | EnumKw | RecordKw => return false,
            Ident if token.text() == "record" => return false,
            NewKw => saw_new = true,
            LBrace if saw_new => return false,
            _ => {}
        }
        dot = token.kind() == Dot;
    }
    true
}

pub(super) fn lower_members(
    body: &JavaSyntaxNode,
    class_type_params: &[crate::ty::TypeParam],
    resolver: &TypeResolver,
    enclosing_static_owner: Option<Ustr>,
    options: MemberOptions,
) -> LowerResult<ClassMembers> {
    let mut pending_flags = 0;
    let mut pending_has_default = false;
    let mut pending_annotations = Vec::new();
    let mut fields = options
        .captured_locals
        .iter()
        .enumerate()
        .map(|(index, capture)| FieldDecl {
            annotations: Vec::new(),
            id: HirId(index as u32),
            name: capture.name,
            ty: capture.ty.clone(),
            access_flags: crate::classfile::ACC_PRIVATE
                | crate::classfile::ACC_FINAL
                | crate::classfile::ACC_SYNTHETIC,
            generic_signature: None,
            body: Body::default(),
            initializer: None,
        })
        .collect::<Vec<_>>();
    let mut methods = Vec::new();
    let mut initializers = Vec::new();
    let mut inner_types = Vec::new();
    let anonymous_counter = options
        .anonymous_counter
        .clone()
        .unwrap_or_else(|| Rc::new(RefCell::new(std::collections::HashMap::new())));
    let type_vars = type_var_set(class_type_params, &[]);

    let large = u32::from(body.text_range().len()) >= 48_000
        && body.children().filter(|c| c.kind() == JavaSyntaxKind::MethodDecl).nth(95).is_some();
    let mut jobs = Vec::new();
    let flush = |jobs: &mut Vec<MethodJob>, fields: &[FieldDecl], methods: &mut Vec<MethodDecl>| -> LowerResult<()> {
        if jobs.is_empty() { return Ok(()); }
        let batch = std::mem::take(jobs);
        let jobs = &batch;
        // Rowan cursors are thread-local. Rebuild each cursor on the same
        // immutable tree, preserving absolute source ranges and line numbers.
        let lower = |root: &JavaSyntaxNode, jobs: &[MethodJob]| {
            jobs.iter().map(|job| {
                let method = root.covering_element(job.range).into_node()
                    .and_then(AstMethodDecl::cast).ok_or(LowerError::UnsupportedClassMember)?;
                let mut lowered = lower_method_decl(
                    method, job.flags, job.index, class_type_params, resolver,
                    BodyLoweringContext {
                        anonymous_counter: Default::default(),
                        enclosing_static_owner,
                        outer_fields: captured_fields(fields),
                        constant_locals: options.constant_locals.clone(),
                    },
                )?;
                debug_assert!(lowered.inner_types.is_empty());
                lowered.method.annotations = job.annotations.clone();
                Ok(lowered.method)
            }).collect::<LowerResult<Vec<_>>>()
        };
        if jobs.len() < 48 {
            methods.extend(lower(body, jobs)?);
        } else {
            let tree = body.ancestors().last().unwrap().green().into_owned();
            let chunks = crate::compiler::parallel::try_chunks(jobs, 24, |chunk| {
                lower(&JavaSyntaxNode::new_root(tree.clone()), chunk)
            })?;
            methods.extend(chunks.into_iter().flatten());
        }
        Ok(())
    };
    let scanned = body.children().try_for_each(|child| {
        // Member types publish new catalog entries, and initializers and
        // constructors can allocate names. Finish preceding bodies first.
        if !jobs.is_empty() && !matches!(child.kind(), JavaSyntaxKind::MethodDecl | JavaSyntaxKind::ModifierList) {
            flush(&mut jobs, &fields, &mut methods)?;
        }
        match child.kind() {
            // Nested type declarations are parsed with a redundant trailing
            // empty ModifierList; ignore empty lists so they don't clear the
            // real access flags of the declaration that follows.
            JavaSyntaxKind::ModifierList => {
                pending_annotations.extend(
                    crate::hir::lowering::annotation::lower_annotation_uses(
                        Some(&child),
                        resolver.package.as_ref(),
                        resolver,
                    )?,
                );
                let flags = access_flags(&child);
                if flags != 0 {
                    pending_flags = flags;
                }
                if child
                    .descendants_with_tokens()
                    .filter_map(|e| e.into_token())
                    .any(|t| t.kind() == JavaSyntaxKind::DefaultKw)
                {
                    pending_has_default = true;
                }
            }
            JavaSyntaxKind::FieldDecl => {
                let field = AstFieldDecl::cast(child).ok_or(LowerError::UnsupportedClassMember)?;
                let mut lowered = lower_field_decl(
                    field,
                    pending_flags | options.default_field_flags,
                    fields.len() as u32,
                    &type_vars,
                    resolver,
                    BodyLoweringContext {
                        anonymous_counter: anonymous_counter.clone(),
                        enclosing_static_owner,
                        outer_fields: captured_fields(&fields),
                        constant_locals: options.constant_locals.clone(),
                    },
                )?;
                for field in &mut lowered.fields {
                    field.annotations = pending_annotations.clone();
                }
                pending_annotations.clear();
                inner_types.append(&mut lowered.inner_types);
                fields.append(&mut lowered.fields);
                pending_flags = 0;
                pending_has_default = false;
            }
            JavaSyntaxKind::MethodDecl => {
                let method =
                    AstMethodDecl::cast(child).ok_or(LowerError::UnsupportedClassMember)?;
                if pending_has_default && !options.allow_default_methods {
                    return Err(LowerError::Semantic {
                        message: "modifier default not allowed here".to_owned(),
                        line: source_line(method.syntax()),
                        range: Some(method.syntax().text_range()),
                    });
                }
                if options.allow_default_methods
                    && method.body().is_some()
                    && !pending_has_default
                    && pending_flags & (crate::classfile::ACC_STATIC | crate::classfile::ACC_PRIVATE) == 0
                {
                    return Err(LowerError::Semantic {
                        message: "interface abstract methods cannot have a body".to_owned(),
                        line: source_line(method.syntax()),
                        range: Some(method.syntax().text_range()),
                    });
                }
                let mut method_flags = pending_flags | options.default_method_flags;
                if pending_flags & crate::classfile::ACC_PRIVATE != 0 {
                    method_flags &= !crate::classfile::ACC_PUBLIC;
                }
                if options.default_method_flags & crate::classfile::ACC_PUBLIC != 0
                    && pending_flags & crate::classfile::ACC_PROTECTED != 0
                {
                    return Err(LowerError::Semantic {
                        message: "modifier protected not allowed on interface method".to_owned(),
                        line: source_line(method.syntax()),
                        range: Some(method.syntax().text_range()),
                    });
                }
                if pending_has_default
                    && pending_flags
                        & (crate::classfile::ACC_PRIVATE
                            | crate::classfile::ACC_STATIC
                            | crate::classfile::ACC_ABSTRACT)
                        != 0
                {
                    return Err(LowerError::Semantic {
                        message: "illegal modifiers for default method".to_owned(),
                        line: source_line(method.syntax()),
                        range: Some(method.syntax().text_range()),
                    });
                }
                let index = (methods.len() + jobs.len()) as u32;
                if large && independent_method(method.syntax()) {
                    jobs.push(MethodJob {
                        range: method.syntax().text_range(),
                        index,
                        flags: method_flags,
                        annotations: std::mem::take(&mut pending_annotations),
                    });
                    pending_flags = 0;
                    pending_has_default = false;
                    return Ok(());
                }
                flush(&mut jobs, &fields, &mut methods)?;
                let mut lowered = lower_method_decl(
                    method,
                    method_flags,
                    index,
                    class_type_params,
                    resolver,
                    BodyLoweringContext {
                        anonymous_counter: anonymous_counter.clone(),
                        enclosing_static_owner,
                        outer_fields: captured_fields(&fields),
                        constant_locals: options.constant_locals.clone(),
                    },
                )?;
                lowered.method.annotations = std::mem::take(&mut pending_annotations);
                inner_types.append(&mut lowered.inner_types);
                methods.push(lowered.method);
                pending_flags = 0;
                pending_has_default = false;
            }
            JavaSyntaxKind::StaticInit | JavaSyntaxKind::InstanceInit => {
                let is_static = child.kind() == JavaSyntaxKind::StaticInit;
                let mut builder = BodyBuilder::with_anonymous_context(
                    resolver.clone(),
                    anonymous_counter.clone(),
                    !is_static,
                    enclosing_static_owner,
                    captured_fields(&fields),
                );
                builder
                    .inherited_constants
                    .extend(options.constant_locals.clone());
                if let Some(block) = child.children().find(|n| n.kind() == JavaSyntaxKind::Block) {
                    let block = lower_block(&block, &mut builder)?;
                    builder.resolve_lambda_target_types(&Ty::Void, Some(&block));
                    inner_types.extend(builder.take_anonymous_types());
                    initializers.push(InitializerDecl {
                        before_field: fields.len(),
                        is_static,
                        body: builder.body,
                        block,
                    });
                }
                pending_flags = 0;
                pending_has_default = false;
            }
            JavaSyntaxKind::ConstructorDecl if options.lower_constructors && options.skip_compact_constructors
                && !child.children().any(|node| node.kind() == JavaSyntaxKind::FormalParamList) => {
                pending_flags = 0;
                pending_has_default = false;
                pending_annotations.clear();
            }
            JavaSyntaxKind::ConstructorDecl if options.lower_constructors => {
                let mut lowered = lower_constructor_decl(
                    &child,
                    pending_flags,
                    methods.len() as u32,
                    class_type_params,
                    resolver,
                    BodyLoweringContext {
                        anonymous_counter: anonymous_counter.clone(),
                        enclosing_static_owner,
                        outer_fields: captured_fields(&fields),
                        constant_locals: options.constant_locals.clone(),
                    },
                )?;
                lowered.method.annotations = std::mem::take(&mut pending_annotations);
                inner_types.append(&mut lowered.inner_types);
                methods.push(lowered.method);
                pending_flags = 0;
                pending_has_default = false;
            }
            JavaSyntaxKind::ConstructorDecl => {
                pending_flags = 0;
                pending_has_default = false;
            }
            JavaSyntaxKind::ClassDecl
            | JavaSyntaxKind::InterfaceDecl
            | JavaSyntaxKind::EnumDecl
            | JavaSyntaxKind::RecordDecl
            | JavaSyntaxKind::AnnotationDecl => {
                inner_types.push(Arc::new(crate::hir::lowering::unit::lower_nested_type(
                    child,
                    pending_flags,
                    resolver,
                    std::mem::take(&mut pending_annotations),
                )?));
                pending_flags = 0;
                pending_has_default = false;
            }
            _ => {}
        }
        Ok(())
    });

    // If scanning failed on a later header, an earlier method diagnostic wins.
    flush(&mut jobs, &fields, &mut methods)?;
    scanned?;

    Ok(ClassMembers {
        fields,
        initializers,
        methods,
        inner_types,
    })
}

struct LoweredFields {
    fields: Vec<FieldDecl>,
    inner_types: Vec<Arc<TypeDecl>>,
}

struct LoweredMethod {
    method: MethodDecl,
    inner_types: Vec<Arc<TypeDecl>>,
}

struct BodyLoweringContext {
    constant_locals: std::collections::HashMap<Ustr, crate::hir::constant::ConstantValue>,
    anonymous_counter: Rc<RefCell<std::collections::HashMap<String, u32>>>,
    enclosing_static_owner: Option<Ustr>,
    outer_fields: Vec<CapturedField>,
}

fn lower_field_decl(
    field: AstFieldDecl,
    access_flags: u16,
    first_field_index: u32,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
    body_context: BodyLoweringContext,
) -> LowerResult<LoweredFields> {
    let declared_ty = field.ty().ok_or(LowerError::MissingType)?;
    let ty = lower_type_with_vars(declared_ty.syntax(), type_vars, resolver)?;
    crate::hir::lowering::types::validate_type_access(declared_ty.syntax(), type_vars, resolver)?;
    let mut fields = Vec::new();
    let mut inner_types = Vec::new();

    for declarator in var_declarators(field.syntax()) {
        let name = first_ident(&declarator).ok_or(LowerError::MissingMethodName)?;
        let mut ty = ty.clone();
        let vars = type_vars.iter().map(ToString::to_string).collect();
        let mut field_signature =
            crate::hir::lowering::signature::type_signature(declared_ty.syntax(), &vars, resolver)?;
        for _ in declarator
            .children_with_tokens()
            .filter_map(|n| n.into_token())
            .take_while(|t| t.kind() != JavaSyntaxKind::Eq)
            .filter(|t| t.kind() == JavaSyntaxKind::LBrack)
        {
            ty = Ty::Array(Box::new(ty));
        }
        let mut declared_erasure = lower_type_with_vars(declared_ty.syntax(), type_vars, resolver)?;
        while ty.descriptor().len() > declared_erasure.descriptor().len() {
            field_signature.insert(0, '[');
            declared_erasure = Ty::Array(Box::new(declared_erasure));
        }
        let mut body_builder = BodyBuilder::with_anonymous_context(
            resolver.clone(),
            body_context.anonymous_counter.clone(),
            access_flags & crate::classfile::ACC_STATIC == 0,
            body_context.enclosing_static_owner,
            body_context.outer_fields.clone(),
        );
        body_builder
            .inherited_constants
            .extend(body_context.constant_locals.clone());
        let initializer = initializer_tokens(&declarator)
            .map(|tokens| body_builder.lower_initializer_tokens(&tokens, &ty))
            .transpose()?
            .flatten();
        if let Some(init_id) = initializer {
            body_builder.resolve_expr_lambda_targets(init_id, &ty);
        }
        inner_types.extend(body_builder.take_anonymous_types());

        fields.push(FieldDecl {
            annotations: Vec::new(),
            id: HirId(first_field_index + fields.len() as u32 + 1),
            name: Ustr::from(name.text()),
            ty: ty.clone(),
            access_flags,
            generic_signature: (field_signature != ty.descriptor()).then_some(field_signature),
            body: body_builder.body,
            initializer,
        });
    }

    Ok(LoweredFields {
        fields,
        inner_types,
    })
}

fn var_declarators(field: &JavaSyntaxNode) -> Vec<JavaSyntaxNode> {
    field
        .children()
        .find(|node| node.kind() == JavaSyntaxKind::VarDeclaratorList)
        .into_iter()
        .flat_map(|list| {
            list.children()
                .filter(|node| node.kind() == JavaSyntaxKind::VarDeclarator)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn lower_constructor_decl(
    constructor: &JavaSyntaxNode,
    access_flags: u16,
    method_index: u32,
    class_type_params: &[crate::ty::TypeParam],
    resolver: &TypeResolver,
    body_context: BodyLoweringContext,
) -> LowerResult<LoweredMethod> {
    let access_flags = if constructor
        .children()
        .filter(|node| node.kind() == JavaSyntaxKind::FormalParamList)
        .any(|list| {
            list.descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .any(|token| token.kind() == JavaSyntaxKind::Ellipsis)
        }) {
        access_flags | crate::classfile::ACC_VARARGS
    } else {
        access_flags
    };
    let method_type_params = lower_type_params(constructor, resolver)?;
    let method_resolver = resolver.with_method_type_parameters(&method_type_params);
    let resolver = &method_resolver;
    let type_vars = type_var_set(class_type_params, &method_type_params);
    let generic_signature = method_signature(
        constructor,
        class_type_params,
        &method_type_params,
        resolver,
    )?;
    let method_type_annotations = super::super_annotations::collect_method_type_annotations(
        constructor,
        None,
        0,
        &type_vars,
        resolver,
    )?;
    let mut params = lower_method_params(constructor, &type_vars, resolver, false)?;
    let mut throws = lower_throws(constructor, &type_vars, resolver)?;
    let mut signature = MethodSig::new(
        Ustr::from("<init>"),
        params.iter().map(|param| param.ty.clone()).collect(),
        Ty::Void,
    );
    signature.type_params = method_type_params;
    let aliases = crate::ty::generic::canonical_method_signature(resolver.current_class_name().unwrap_or(""), &mut signature);
    for parameter in &mut params {
        parameter.ty = crate::ty::generic::map_variable_ids(&parameter.ty, &mut |id| aliases.get(&id).copied().unwrap_or(id));
    }
    throws = throws.iter().map(|ty| crate::ty::generic::map_variable_ids(ty, &mut |id| aliases.get(&id).copied().unwrap_or(id))).collect();
    let canonical_resolver = resolver.with_method_type_parameters(&signature.type_params);
    let resolver = &canonical_resolver;
    let mut body_builder = BodyBuilder::with_anonymous_context(
        resolver.clone(),
        body_context.anonymous_counter,
        true,
        body_context.enclosing_static_owner,
        body_context.outer_fields,
    );
    body_builder
        .inherited_constants
        .extend(body_context.constant_locals);
    body_builder.enclosing_method = Some(("<init>".to_owned(), signature.descriptor()));
    define_params(&mut body_builder, &params);
    if let Some(owner) = resolver.current_class_name()
        && let Some(outer) = resolver.catalog.enclosing_instance(owner)
    {
        body_builder.define_local(Ustr::from("this$0"), outer);
    }
    let block_node = constructor
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::MethodBody)
        .and_then(|body| {
            body.children()
                .find(|child| child.kind() == JavaSyntaxKind::Block)
        });
    let end_line = block_node
        .as_ref()
        .and_then(crate::hir::lowering::syntax::closing_brace_line);
    let root_block = block_node
        .map(|block| lower_block(&block, &mut body_builder))
        .transpose()?;
    body_builder.resolve_lambda_target_types(&Ty::Void, root_block.as_ref());

    let inner_types = body_builder.take_anonymous_types();
    Ok(LoweredMethod {
        inner_types,
        method: MethodDecl {
            annotations: Vec::new(),
            type_annotations: method_type_annotations,
            annotation_default: None,
            id: HirId(method_index + 1),
            name: Ustr::from("<init>"),
            params,
            signature,
            access_flags,
            source_line: Some(source_line(constructor)),
            end_line,
            generic_signature,
            throws,
            body: body_builder.body,
            root_block,
            constructor_call: None,
        },
    })
}

fn lower_method_decl(
    method: AstMethodDecl,
    access_flags: u16,
    method_index: u32,
    class_type_params: &[crate::ty::TypeParam],
    resolver: &TypeResolver,
    body_context: BodyLoweringContext,
) -> LowerResult<LoweredMethod> {
    let access_flags = if method
        .syntax()
        .children()
        .filter(|n| n.kind() == JavaSyntaxKind::FormalParamList)
        .any(|list| {
            list.descendants_with_tokens()
                .filter_map(|n| n.into_token())
                .any(|t| t.kind() == JavaSyntaxKind::Ellipsis)
        }) {
        access_flags | crate::classfile::ACC_VARARGS
    } else {
        access_flags
    };
    let name = method.name().ok_or(LowerError::MissingMethodName)?;
    let method_type_params = lower_type_params(method.syntax(), resolver)?;
    let method_resolver = resolver.with_method_type_parameters(&method_type_params);
    let resolver = &method_resolver;
    let type_vars = type_var_set(class_type_params, &method_type_params);
    let mut return_type = method
        .return_type()
        .map(|ty| lower_type_with_vars(ty.syntax(), &type_vars, resolver))
        .transpose()?
        .unwrap_or(Ty::Void);
    let mut return_extra_dims = 0usize;
    for _ in method
        .syntax()
        .children_with_tokens()
        .filter_map(|n| n.into_token())
        .take_while(|t| {
            !matches!(
                t.kind(),
                JavaSyntaxKind::DefaultKw | JavaSyntaxKind::ThrowsKw | JavaSyntaxKind::Semi
            )
        })
        .filter(|t| t.kind() == JavaSyntaxKind::LBrack)
    {
        return_type = Ty::Array(Box::new(return_type));
        return_extra_dims += 1;
    }
    let method_type_annotations = super::super_annotations::collect_method_type_annotations(
        method.syntax(),
        method.return_type().as_ref().map(|t| t.syntax()),
        return_extra_dims,
        &type_vars,
        resolver,
    )?;
    let mut params = lower_method_params(method.syntax(), &type_vars, resolver,
        access_flags & crate::classfile::ACC_STATIC != 0)?;
    let mut throws = lower_throws(method.syntax(), &type_vars, resolver)?;
    let generic_signature = method_signature(
        method.syntax(),
        class_type_params,
        &method_type_params,
        resolver,
    )?;
    let mut signature = MethodSig::new(
        Ustr::from(name.text()),
        params.iter().map(|param| param.ty.clone()).collect(),
        return_type,
    );
    signature.type_params = method_type_params;
    let aliases = crate::ty::generic::canonical_method_signature(resolver.current_class_name().unwrap_or(""), &mut signature);
    for parameter in &mut params {
        parameter.ty = crate::ty::generic::map_variable_ids(&parameter.ty, &mut |id| aliases.get(&id).copied().unwrap_or(id));
    }
    throws = throws.iter().map(|ty| crate::ty::generic::map_variable_ids(ty, &mut |id| aliases.get(&id).copied().unwrap_or(id))).collect();
    let canonical_resolver = resolver.with_method_type_parameters(&signature.type_params);
    let resolver = &canonical_resolver;
    let mut body_builder = BodyBuilder::with_anonymous_context(
        resolver.clone(),
        body_context.anonymous_counter,
        access_flags & crate::classfile::ACC_STATIC == 0,
        body_context.enclosing_static_owner,
        body_context.outer_fields,
    );
    body_builder
        .inherited_constants
        .extend(body_context.constant_locals);
    body_builder.enclosing_method = Some((signature.name.to_string(), signature.descriptor()));
    define_params(&mut body_builder, &params);
    let end_line = method
        .body()
        .and_then(|body| {
            body.syntax()
                .children()
                .find(|child| child.kind() == JavaSyntaxKind::Block)
        })
        .and_then(|block| crate::hir::lowering::syntax::closing_brace_line(&block));
    let root_block = lower_method_body(access_flags, &method, &mut body_builder)?;
    let ret_ty = signature.return_type.clone();
    body_builder.resolve_lambda_target_types(&ret_ty, root_block.as_ref());
    let inner_types = body_builder.take_anonymous_types();

    // Annotation elements cannot have bodies. Avoid materializing every token
    // of an ordinary method a second time just to discard the result.
    let annotation_default = if root_block.is_some() {
        None
    } else {
        let tokens = crate::hir::lowering::syntax::expr_tokens(method.syntax())
            .into_iter()
            .skip_while(|token| token.kind != JavaSyntaxKind::DefaultKw)
            .skip(1)
            .take_while(|token| token.kind != JavaSyntaxKind::Semi)
            .collect::<Vec<_>>();
        (!tokens.is_empty()).then(|| {
            crate::hir::lowering::annotation::lower_annotation_value(&tokens, resolver)
        }).transpose()?
    };
    Ok(LoweredMethod {
        method: MethodDecl {
            annotations: Vec::new(),
            type_annotations: method_type_annotations,
            annotation_default,
            id: HirId(method_index + 1),
            name: Ustr::from(name.text()),
            params,
            signature,
            access_flags,
            source_line: Some(source_line(method.syntax())),
            end_line,
            generic_signature,
            throws,
            body: body_builder.body,
            root_block,
            constructor_call: None,
        },
        inner_types,
    })
}

fn captured_fields(fields: &[FieldDecl]) -> Vec<CapturedField> {
    fields
        .iter()
        .map(|field| CapturedField {
            source_name: None,
            name: field.name,
            ty: field.ty.clone(),
            access_flags: field.access_flags,
        })
        .collect()
}

fn lower_method_params(
    method: &JavaSyntaxNode,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
    is_static: bool,
) -> LowerResult<Vec<ParamDecl>> {
    let Some(params) = method
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::FormalParamList)
    else {
        return Ok(Vec::new());
    };

    for (position, recv) in params
        .children()
        .filter(|child| matches!(child.kind(), JavaSyntaxKind::ReceiverParam | JavaSyntaxKind::FormalParam))
        .enumerate().filter(|(_, child)| child.kind() == JavaSyntaxKind::ReceiverParam)
    {
        if let Some(modifiers) = recv
            .children()
            .find(|node| node.kind() == JavaSyntaxKind::ModifierList)
            && modifiers
                .descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .any(|t| t.kind() == JavaSyntaxKind::FinalKw)
        {
            return Err(LowerError::Semantic {
                message: "modifier final not allowed on receiver parameter".to_owned(),
                line: source_line(&recv),
                range: Some(recv.text_range()),
            });
        }
        let invalid = |message: String| LowerError::Semantic {
            message, line: source_line(&recv), range: Some(recv.text_range()),
        };
        if position != 0 || is_static {
            return Err(invalid("receiver parameter must be first and belong to an instance method or inner constructor".to_owned()));
        }
        let current = resolver.current_class_ty();
        if resolver.catalog.class_access_flags(&current.internal_name()) & crate::classfile::ACC_ANNOTATION != 0 {
            return Err(invalid("annotation elements cannot have receiver parameters".to_owned()));
        }
        let constructor = method.kind() == JavaSyntaxKind::ConstructorDecl;
        let expected = if constructor {
            resolver.catalog.enclosing_instance(&current.internal_name())
                .ok_or_else(|| invalid("receiver parameter requires an enclosing instance for this constructor".to_owned()))?
        } else { current };
        let receiver_type = recv.children().find(|node| node.kind() == JavaSyntaxKind::Type)
            .ok_or(LowerError::MissingType)?;
        let actual = lower_type_with_vars(&receiver_type, type_vars, resolver)?;
        let method_variables = method.children().find(|node| node.kind() == JavaSyntaxKind::TypeParamList)
            .into_iter().flat_map(|list| list.children().collect::<Vec<_>>())
            .filter_map(|parameter| first_ident(&parameter).map(|token| token.text().to_owned())).collect::<HashSet<_>>();
        fn uses_method_variable(ty: &Ty, variables: &HashSet<String>) -> bool {
            match ty {
                Ty::TypeVar(name, _) => variables.contains(name.as_str()),
                Ty::Applied(_, args) => args.iter().any(|arg| uses_method_variable(arg, variables)),
                Ty::Array(inner) | Ty::Wildcard(Some(inner)) | Ty::WildcardSuper(inner) => uses_method_variable(inner, variables),
                _ => false,
            }
        }
        if actual.to_string() != expected.to_string() || uses_method_variable(&actual, &method_variables) {
            return Err(invalid(format!("incorrect receiver type: expected {expected}, found {actual}")));
        }
        let qualifier = recv.children_with_tokens().filter_map(|element| element.into_token())
            .find(|token| token.kind() == JavaSyntaxKind::Ident).map(|token| token.text().to_owned());
        let owner = expected.internal_name();
        let simple = owner.rsplit(['/', '$']).next().unwrap_or(&owner);
        if qualifier.as_deref().is_some_and(|name| name != simple) || (constructor && qualifier.is_none()) {
            return Err(invalid("incorrect receiver parameter name".to_owned()));
        }
    }

    let mut parameter_names = HashSet::new();
    params
        .children()
        .filter(|child| child.kind() == JavaSyntaxKind::FormalParam)
        .map(|param| {
            let ty = param
                .children()
                .find(|child| child.kind() == JavaSyntaxKind::Type)
                .ok_or(LowerError::MissingType)?;
            let name = last_ident(&param).ok_or(LowerError::MissingMethodName)?;
            if !parameter_names.insert(name.text().to_owned()) {
                return Err(LowerError::Semantic {
                    message: format!("variable {} is already defined in this parameter list", name.text()),
                    line: source_line(&param), range: Some(param.text_range()),
                });
            }
            let mut resolved_ty = lower_type_with_vars(&ty, type_vars, resolver)?;
            for _ in param
                .children_with_tokens()
                .filter_map(|n| n.into_token())
                .filter(|t| matches!(t.kind(), JavaSyntaxKind::LBrack | JavaSyntaxKind::Ellipsis))
            {
                resolved_ty = Ty::Array(Box::new(resolved_ty));
            }
            let modifiers = param
                .children()
                .find(|node| node.kind() == JavaSyntaxKind::ModifierList);
            let annotations = crate::hir::lowering::annotation::lower_annotation_uses(
                modifiers.as_ref(),
                resolver.package.as_ref(),
                resolver,
            )?;
            let type_annotations =
                super::super_annotations::collect_formal_param_type_annotations(
                    &param, &ty, resolver,
                )?;
            Ok(ParamDecl {
                metadata_name: None,
                metadata_flags: 0,
                is_final: modifiers.as_ref().is_some_and(|modifiers| {
                    modifiers
                        .descendants_with_tokens()
                        .filter_map(|e| e.into_token())
                        .any(|t| t.kind() == JavaSyntaxKind::FinalKw)
                }),
                annotations,
                type_annotations,
                name: Ustr::from(name.text()),
                ty: resolved_ty,
            })
        })
        .collect()
}

fn lower_throws(
    method: &JavaSyntaxNode,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
) -> LowerResult<Vec<Ty>> {
    let Some(throws_clause) = method
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::ThrowsClause)
    else {
        return Ok(Vec::new());
    };

    throws_clause
        .descendants()
        .filter(|node| node.kind() == JavaSyntaxKind::Type)
        .map(|ty| lower_type_with_vars(&ty, type_vars, resolver))
        .collect()
}

fn type_var_set(
    class_type_params: &[crate::ty::TypeParam],
    method_type_params: &[crate::ty::TypeParam],
) -> HashSet<Ustr> {
    class_type_params
        .iter()
        .chain(method_type_params)
        .map(|param| param.name)
        .collect()
}

fn define_params(body: &mut BodyBuilder, params: &[ParamDecl]) {
    for param in params {
        body.define_local(param.name, param.ty.clone());
    }
}

fn lower_method_body(
    access_flags: u16,
    method: &AstMethodDecl,
    body: &mut BodyBuilder,
) -> LowerResult<Option<Block>> {
    if !has_code(access_flags) && method.body().is_some() {
        return Err(LowerError::Semantic {
            message: "abstract or native method cannot have a body".to_owned(),
            line: source_line(method.syntax()),
            range: Some(method.syntax().text_range()),
        });
    }
    if has_code(access_flags)
        && let Some(method_body) = method.body()
    {
        method_body
            .block()
            .map(|block| lower_block(block.syntax(), body).map(Some))
            .unwrap_or(Ok(Some(Block { stmts: Vec::new() })))
    } else {
        Ok(None)
    }
}
