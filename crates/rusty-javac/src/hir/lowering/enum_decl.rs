use crate::ast::{AstNode, EnumDecl, JavaSyntaxKind, JavaSyntaxNode};
use crate::call_resolver::ClassCatalog;
use crate::hir::lowering::expr::BodyBuilder;
use crate::hir::lowering::member::{MemberOptions, lower_members};
use crate::hir::lowering::signature::{class_signature, lower_type_params};
use crate::hir::lowering::syntax::{ExprToken, first_ident, tokens_in_first_parens};
use crate::hir::lowering::types::TypeResolver;
use crate::hir::lowering::unit::internal_class_name;
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::*;
use crate::ty::{MethodSig, Ty};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};
use ustr::Ustr;

const ENUM_VALUES_FIELD: &str = "$VALUES";

pub(super) fn lower_enum_decl(
    enum_decl: EnumDecl,
    access_flags: u16,
    modifiers: Option<&JavaSyntaxNode>,
    package: Option<&Package>,
    imports: &[Import],
    catalog: &ClassCatalog,
    owner: Option<&str>,
    parent_resolver: Option<&TypeResolver>,
) -> LowerResult<TypeDecl> {
    let name = enum_decl.name().ok_or(LowerError::MissingClassName)?;
    let internal_name = owner
        .map(str::to_owned)
        .unwrap_or_else(|| internal_class_name(package, name.text()));
    if access_flags & (crate::classfile::ACC_FINAL | crate::classfile::ACC_ABSTRACT) != 0 {
        return Err(LowerError::Semantic {
            message: "illegal modifier for enum declaration".to_owned(),
            line: crate::hir::lowering::syntax::source_line(enum_decl.syntax()),
            range: Some(enum_decl.syntax().text_range()),
        });
    }
    let mut resolver = TypeResolver::for_class(package, imports, &internal_name, catalog)?;
    if let Some(parent) = parent_resolver { resolver.with_enclosing_context(parent, false); }
    let annotations =
        crate::hir::lowering::annotation::lower_annotation_uses(modifiers, package, &resolver.declaration_annotation_scope())?;
    let type_params = lower_type_params(enum_decl.syntax(), &resolver)?;
    let resolver = resolver.with_type_parameters(&type_params);
    let generic_signature = class_signature(enum_decl.syntax(), &type_params, &resolver)?;
    let interfaces = crate::hir::lowering::unit::parent_types(
        enum_decl.syntax(),
        JavaSyntaxKind::ImplementsClause,
        &resolver,
    )?;
    let mut constructor_catalog = catalog.clone();
    let constructors = catalog
        .declared_methods(&internal_name)
        .into_iter()
        .filter(|m| m.name == "<init>")
        .collect::<Vec<_>>();
    if constructors.is_empty() {
        constructor_catalog.insert_method(
            &internal_name,
            MethodSig::new(Ustr::from("<init>"), vec![Ty::string(), Ty::Int], Ty::Void),
            crate::classfile::ACC_PRIVATE,
            false,
        );
    }
    for constructor in constructors {
        let mut params = vec![Ty::string(), Ty::Int];
        params.extend(constructor.params);
        constructor_catalog.insert_method(
            &internal_name,
            MethodSig::new(Ustr::from("<init>"), params, Ty::Void),
            constructor.access_flags,
            false,
        );
    }
    let counter = Rc::new(RefCell::new(HashMap::new()));
    let (constants, mut constant_classes) = enum_constants(
        enum_decl.syntax(),
        &internal_name,
        &resolver,
        counter.clone(),
    )?;
    let has_constant_classes = !constant_classes.is_empty();

    let mut members = enum_decl
        .body()
        .map(|body| {
            lower_members(
                body.syntax(),
                &type_params,
                &resolver,
                Some(Ustr::from(&internal_name)),
                MemberOptions {
                    anonymous_counter: Some(counter.clone()),
                    ..MemberOptions::class()
                },
            )
        })
        .transpose()?
        .unwrap_or_default();

    for initializer in &mut members.initializers {
        initializer.before_field += constants.len();
    }
    let mut fields = constants;
    fields.append(&mut members.fields);
    let mut values_field = enum_values_field(&internal_name, fields.len() as u32 + 1);
    while fields.iter().any(|field| field.name == values_field.name) {
        values_field.name = Ustr::from(&format!("{}$", values_field.name));
    }
    fields.push(values_field);

    let mut methods = members.methods;
    prepare_enum_constructors(&mut methods, &internal_name)?;
    if !methods.iter().any(|method| method.name == "<init>") {
        methods.push(default_enum_constructor(methods.len() as u32 + 1));
    }
    methods.push(enum_values_method(&internal_name, methods.len() as u32 + 1));
    methods.push(enum_value_of_method(
        &internal_name,
        methods.len() as u32 + 1,
    ));

    // Enums extend java.lang.Enum<Self>; emit that generic signature even
    // though there is no explicit extends clause.
    let generic_signature = if type_params.is_empty() {
        Some(format!(
            "Ljava/lang/Enum<L{internal_name};>;{}",
            interfaces
                .iter()
                .map(crate::hir::lowering::signature::ty_signature)
                .collect::<String>()
        ))
    } else {
        generic_signature
    };

    let object_methods = catalog.declared_methods("java/lang/Object");
    let abstract_enum = methods
        .iter()
        .any(|method| method.access_flags & crate::classfile::ACC_ABSTRACT != 0)
        || interfaces.iter().any(|interface| {
            catalog
                .lookup_order(&interface.internal_name())
                .iter()
                .flat_map(|owner| catalog.declared_methods(owner.as_str()))
                .any(|method| {
                    if method.access_flags & crate::classfile::ACC_ABSTRACT == 0 {
                        return false;
                    }
                    let implemented_by_own = methods.iter().any(|own| {
                        own.name == method.name.as_str()
                            && own.access_flags & crate::classfile::ACC_ABSTRACT == 0
                    });
                    let implemented_by_object = object_methods.iter().any(|obj| {
                        obj.name == method.name
                            && obj.access_flags
                                & (crate::classfile::ACC_PUBLIC
                                    | crate::classfile::ACC_ABSTRACT
                                    | crate::classfile::ACC_STATIC)
                                == crate::classfile::ACC_PUBLIC
                            && obj.params.len() == method.params.len()
                            && obj
                                .params
                                .iter()
                                .zip(&method.params)
                                .all(|(a, b)| a.erasure() == b.erasure())
                    });
                    !implemented_by_own && !implemented_by_object
                })
        });
    let permitted_subclasses = has_constant_classes.then(|| constant_classes.iter().map(|decl| crate::ty::Ty::Class(decl.name)).collect());
    constant_classes.append(&mut members.inner_types);
    Ok(TypeDecl {
        id: HirId(0),
        source_line: Some(crate::hir::lowering::syntax::source_line(enum_decl.syntax())),
        name: Ustr::from(&internal_name),
        kind: TypeDeclKind::Enum,
        access_flags: access_flags
            | crate::classfile::ACC_ENUM
            | if abstract_enum {
                crate::classfile::ACC_ABSTRACT
            } else if !has_constant_classes {
                crate::classfile::ACC_FINAL
            } else {
                0
            },
        super_class: Some(Ty::Applied(
            Ustr::from("java/lang/Enum"),
            vec![Ty::class(&internal_name)],
        )),
        interfaces,
        type_params,
        generic_signature,
        fields,
        initializers: members.initializers,
        methods,
        inner_types: constant_classes,
        anonymous: None,
        record_components: Vec::new(),
        permitted_subclasses,
        non_sealed: false,
        annotations,
        scoped_annotation_groups:
            crate::hir::lowering::annotation::collect_scoped_annotation_groups(
                enum_decl.syntax(),
                &resolver,
            )?,
    })
}

fn enum_constants(
    enum_decl: &JavaSyntaxNode,
    owner: &str,
    resolver: &TypeResolver,
    counter: Rc<RefCell<HashMap<String, u32>>>,
) -> LowerResult<(Vec<FieldDecl>, Vec<Arc<TypeDecl>>)> {
    let Some(list) = enum_decl
        .descendants()
        .find(|node| node.kind() == JavaSyntaxKind::EnumConstantList)
    else {
        return Ok((Vec::new(), Vec::new()));
    };

    let mut fields = Vec::new();
    let mut classes = Vec::new();
    for (index, constant) in list
        .children()
        .filter(|child| child.kind() == JavaSyntaxKind::EnumConstant)
        .enumerate()
    {
        let (field, mut inner) =
            enum_constant_field(&constant, owner, resolver, index, counter.clone())?;
        fields.push(field);
        classes.append(&mut inner);
    }
    Ok((fields, classes))
}

fn enum_constant_field(
    constant: &JavaSyntaxNode,
    owner: &str,
    resolver: &TypeResolver,
    index: usize,
    counter: Rc<RefCell<HashMap<String, u32>>>,
) -> LowerResult<(FieldDecl, Vec<Arc<TypeDecl>>)> {
    let name = first_ident(constant).ok_or(LowerError::MissingMethodName)?;
    let modifiers = constant.children().find(|child| child.kind() == JavaSyntaxKind::ModifierList);
    let mut body = BodyBuilder::new(resolver.clone());
    body.anonymous_counter = counter;
    let mut args = vec![
        body.alloc_expr(Expr::StringLiteral(Ustr::from(name.text()))),
        body.alloc_expr(Expr::IntLiteral(index as i64)),
    ];
    args.extend(enum_constant_args(constant, &mut body)?);
    let initializer = if let Some(class_body) = constant
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::ClassBody)
    {
        let tokens = class_body
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .filter(|token| {
                !matches!(
                    token.kind(),
                    JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment
                )
            })
            .map(ExprToken::from)
            .collect();
        crate::hir::lowering::anonymous::lower_object(&mut body, Ty::class(owner), args, tokens, false, None)?
    } else {
        body.alloc_expr(Expr::NewObject {
            class: Ty::class(owner),
            args,
            anonymous: None,
        })
    };
    // Enum constants need the same contextual attribution as other fields
    // before their initializer bodies reach lambda code generation.
    body.resolve_expr_lambda_targets(initializer, &Ty::class(owner));
    let mut classes = body.take_anonymous_types();
    for class in &mut classes {
        if class
            .super_class
            .as_ref()
            .is_some_and(|ty| ty.internal_name() == owner)
        {
            let class = Arc::make_mut(class);
            class.access_flags |= crate::classfile::ACC_FINAL | crate::classfile::ACC_ENUM;
            for constructor in class.methods.iter_mut().filter(|m| m.name == "<init>") {
                constructor.access_flags = crate::classfile::ACC_PRIVATE;
            }
        }
    }

    Ok((
        FieldDecl {
            annotations: crate::hir::lowering::annotation::lower_annotation_uses(
                modifiers.as_ref(), resolver.package.as_ref(), resolver,
            )?,
            id: HirId(index as u32 + 1),
            name: Ustr::from(name.text()),
            ty: Ty::class(owner),
            access_flags: crate::classfile::ACC_PUBLIC
                | crate::classfile::ACC_STATIC
                | crate::classfile::ACC_FINAL
                | crate::classfile::ACC_ENUM,
            generic_signature: None,
            body: body.body,
            initializer: Some(initializer),
        },
        classes,
    ))
}

fn enum_constant_args(
    constant: &JavaSyntaxNode,
    body: &mut BodyBuilder,
) -> LowerResult<Vec<ExprId>> {
    argument_token_groups(constant)
        .into_iter()
        .map(|tokens| {
            body.lower_expr_tokens(&tokens)?
                .ok_or(LowerError::UnsupportedExpression)
        })
        .collect()
}

fn argument_token_groups(node: &JavaSyntaxNode) -> Vec<Vec<ExprToken>> {
    let has_direct_parens = node.children_with_tokens().any(|el| {
        el.as_token()
            .is_some_and(|tok| tok.kind() == JavaSyntaxKind::LParen)
    });
    if !has_direct_parens {
        return Vec::new();
    }
    let Ok(tokens) = tokens_in_first_parens(node) else {
        return Vec::new();
    };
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
                groups.push(std::mem::take(&mut current));
            }
            _ => current.push(token),
        }
    }

    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

fn enum_values_field(owner: &str, id: u32) -> FieldDecl {
    FieldDecl {
        annotations: Vec::new(),
        id: HirId(id),
        name: Ustr::from(ENUM_VALUES_FIELD),
        ty: Ty::Array(Box::new(Ty::class(owner))),
        access_flags: crate::classfile::ACC_PRIVATE
            | crate::classfile::ACC_STATIC
            | crate::classfile::ACC_FINAL
            | crate::classfile::ACC_SYNTHETIC,
        generic_signature: None,
        body: Body::default(),
        initializer: None,
    }
}

fn prepare_enum_constructors(methods: &mut [MethodDecl], owner: &str) -> LowerResult<()> {
    for method in methods.iter_mut().filter(|method| method.name == "<init>") {
        if method.access_flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PROTECTED)
            != 0
        {
            return Err(LowerError::Semantic {
                message: "modifier public or protected not allowed on enum constructor".to_owned(),
                line: method.source_line.unwrap_or(1),
                range: None,
            });
        }
        if method.generic_signature.is_none() {
            method.generic_signature = Some(method.signature.descriptor());
        }
        let mut params = enum_synthetic_params();
        // Hidden JVM parameters must not shadow source parameters or fields
        // referenced by an unqualified identifier in this constructor.
        for parameter in &mut params {
            while method.params.iter().any(|source| source.name == parameter.name)
                || method.body.exprs.iter().any(|(_, expr)| matches!(expr, Expr::Ident(name) if *name == parameter.name))
            { parameter.name = Ustr::from(&format!("{}$", parameter.name)); }
        }
        let first_call = method.root_block.as_ref().and_then(|block| block.stmts.first())
            .and_then(|statement| match method.body.stmts[*statement] {
                Stmt::Expr(expression) if matches!(method.body.exprs[expression], Expr::ConstructorCall { .. }) => Some(expression),
                _ => None,
            });
        if let Some(expression) = first_call {
            if matches!(&method.body.exprs[expression], Expr::ConstructorCall { owner: target, .. } if target.internal_name() != owner) {
                return Err(LowerError::Semantic { message: "call to super is not allowed in an enum constructor".to_owned(),
                    line: method.source_line.unwrap_or(1), range: None });
            }
            let name = method.body.exprs.alloc(Expr::Ident(params[0].name));
            let ordinal = method.body.exprs.alloc(Expr::Ident(params[1].name));
            if let Expr::ConstructorCall { args, .. } = &mut method.body.exprs[expression] {
                args.splice(0..0, [name, ordinal]);
            }
        }
        params.extend(method.params.clone());
        method.params = params;
        method.signature.params = method.params.iter().map(|param| param.ty.clone()).collect();
        method.access_flags = private_access(method.access_flags);
        method.constructor_call = Some(enum_super_call());
    }
    Ok(())
}

fn default_enum_constructor(id: u32) -> MethodDecl {
    let params = enum_synthetic_params();
    MethodDecl {
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        annotation_default: None,
        id: HirId(id),
        name: Ustr::from("<init>"),
        params: params.clone(),
        signature: MethodSig::new(
            Ustr::from("<init>"),
            params.iter().map(|param| param.ty.clone()).collect(),
            Ty::Void,
        ),
        access_flags: crate::classfile::ACC_PRIVATE,
        source_line: Some(1),
        end_line: None,
        generic_signature: Some("()V".to_owned()),
        throws: Vec::new(),
        body: Body::default(),
        root_block: Some(Block { stmts: Vec::new() }),
        constructor_call: Some(enum_super_call()),
    }
}

fn enum_synthetic_params() -> Vec<ParamDecl> {
    vec![
        ParamDecl {
            metadata_name: None,
            metadata_flags: 0,
            is_final: false,
            annotations: Vec::new(),
            type_annotations: Vec::new(),
            name: Ustr::from("$name"),
            ty: Ty::string(),
        },
        ParamDecl {
            metadata_name: None,
            metadata_flags: 0,
            is_final: false,
            annotations: Vec::new(),
            type_annotations: Vec::new(),
            name: Ustr::from("$ordinal"),
            ty: Ty::Int,
        },
    ]
}

fn enum_super_call() -> SuperConstructorCall {
    SuperConstructorCall {
        owner: Ty::class("java/lang/Enum"),
        params: vec![Ty::string(), Ty::Int],
        arg_offset: 0,
    }
}

fn private_access(flags: u16) -> u16 {
    let access_mask = crate::classfile::ACC_PUBLIC
        | crate::classfile::ACC_PROTECTED
        | crate::classfile::ACC_PRIVATE;
    (flags & !access_mask) | crate::classfile::ACC_PRIVATE
}

fn enum_values_method(owner: &str, id: u32) -> MethodDecl {
    let return_ty = Ty::Array(Box::new(Ty::class(owner)));
    MethodDecl {
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        annotation_default: None,
        id: HirId(id),
        name: Ustr::from("values"),
        params: Vec::new(),
        signature: MethodSig::new(Ustr::from("values"), Vec::new(), return_ty),
        access_flags: crate::classfile::ACC_PUBLIC | crate::classfile::ACC_STATIC,
        source_line: Some(1),
        end_line: None,
        generic_signature: None,
        throws: Vec::new(),
        body: Body::default(),
        root_block: None,
        constructor_call: None,
    }
}

fn enum_value_of_method(owner: &str, id: u32) -> MethodDecl {
    let params = vec![ParamDecl {
        metadata_name: None,
        metadata_flags: 0,
        is_final: false,
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        name: Ustr::from("name"),
        ty: Ty::string(),
    }];
    MethodDecl {
        annotations: Vec::new(),
        type_annotations: Vec::new(),
        annotation_default: None,
        id: HirId(id),
        name: Ustr::from("valueOf"),
        params: params.clone(),
        signature: MethodSig::new(
            Ustr::from("valueOf"),
            params.iter().map(|param| param.ty.clone()).collect(),
            Ty::class(owner),
        ),
        access_flags: crate::classfile::ACC_PUBLIC | crate::classfile::ACC_STATIC,
        source_line: Some(1),
        end_line: None,
        generic_signature: None,
        throws: Vec::new(),
        body: Body::default(),
        root_block: None,
        constructor_call: None,
    }
}
