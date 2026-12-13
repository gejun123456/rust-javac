use crate::ast::{JavaSyntaxKind, JavaSyntaxNode};
use crate::hir::lowering::expr::BodyBuilder;
use crate::hir::lowering::syntax::{
    ExprToken, case_pattern_tokens, expr_tokens, first_ident, initializer_tokens, source_line,
    tokens_after_keyword, tokens_in_first_parens,
};
use crate::hir::lowering::types::is_var_type;
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::*;
use crate::ty::Ty;
use ustr::Ustr;

pub(super) fn lower_block(block: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<Block> {
    body.enter_scope();
    let mut stmts = Vec::new();
    for child in block.children() {
        let lowered = lower_stmt_nodes(&child, body)?;
        for stmt in &lowered {
            body.define_pattern_bindings(crate::hir::pattern::after_statement(&body.body, *stmt));
        }
        stmts.extend(lowered);
    }
    body.exit_scope();
    Ok(Block { stmts })
}

pub(super) fn lower_stmt_as_branch(
    stmt: &JavaSyntaxNode,
    body: &mut BodyBuilder,
) -> LowerResult<StmtId> {
    if matches!(
        stmt.kind(),
        JavaSyntaxKind::LocalVarDecl
            | JavaSyntaxKind::ClassDecl
            | JavaSyntaxKind::InterfaceDecl
            | JavaSyntaxKind::EnumDecl
            | JavaSyntaxKind::RecordDecl
    ) {
        return Err(LowerError::Semantic {
            message: "declaration requires a block".to_owned(),
            line: source_line(stmt),
            range: Some(stmt.text_range()),
        });
    }
    let stmts = lower_stmt_nodes(stmt, body)?;
    Ok(match stmts.len() {
        0 => return Err(LowerError::UnsupportedExpression),
        1 => stmts[0],
        _ => body.alloc_stmt(Stmt::Block(Block { stmts })),
    })
}

fn lower_stmt_nodes(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<Vec<StmtId>> {
    let lowered = match stmt.kind() {
        JavaSyntaxKind::LocalVarDecl => lower_local_var_decl(stmt, body)?,
        JavaSyntaxKind::ExprStmt => lower_expr_stmt(stmt, body)?.into_iter().collect(),
        JavaSyntaxKind::ReturnStmt => vec![lower_return_stmt(stmt, body)?],
        JavaSyntaxKind::ThrowStmt => vec![lower_throw_stmt(stmt, body)?],
        JavaSyntaxKind::IfStmt => vec![lower_if_stmt(stmt, body)?],
        JavaSyntaxKind::ForStmt => vec![lower_for_stmt(stmt, body)?],
        JavaSyntaxKind::WhileStmt => vec![lower_while_stmt(stmt, body)?],
        JavaSyntaxKind::DoStmt => vec![lower_do_stmt(stmt, body)?],
        JavaSyntaxKind::SwitchStmt => vec![lower_switch_stmt(stmt, body)?],
        JavaSyntaxKind::TryStmt => vec![lower_try_stmt(stmt, body)?],
        JavaSyntaxKind::SynchronizedStmt => vec![lower_synchronized_stmt(stmt, body)?],
        JavaSyntaxKind::Block => {
            let block = lower_block(stmt, body)?;
            vec![body.alloc_stmt_at(Stmt::Block(block), source_line(stmt))]
        }
        JavaSyntaxKind::EmptyStmt => vec![body.alloc_stmt_at(Stmt::Empty, source_line(stmt))],
        JavaSyntaxKind::BreakStmt => vec![lower_break_stmt(stmt, body)],
        JavaSyntaxKind::ContinueStmt => vec![lower_continue_stmt(stmt, body)],
        JavaSyntaxKind::LabeledStmt => vec![lower_labeled_stmt(stmt, body)?],
        JavaSyntaxKind::YieldStmt => vec![lower_yield_stmt(stmt, body)?],
        JavaSyntaxKind::AssertStmt => vec![lower_assert_stmt(stmt, body)?],
        JavaSyntaxKind::ClassDecl
        | JavaSyntaxKind::InterfaceDecl
        | JavaSyntaxKind::EnumDecl
        | JavaSyntaxKind::RecordDecl => {
            let decl = crate::hir::lowering::unit::lower_local_type(stmt.clone(), 0, body)?;
            let simple = decl
                .name
                .as_str()
                .rsplit('$')
                .next()
                .unwrap_or("")
                .trim_start_matches(|c: char| c.is_ascii_digit());
            if !simple.is_empty() && !body.define_local_class(Ustr::from(simple)) {
                return Err(LowerError::Semantic {
                    message: format!("class {simple} is already defined in this scope"),
                    line: source_line(stmt),
                    range: Some(stmt.text_range()),
                });
            }
            let captures = decl
                .anonymous
                .as_ref()
                .map(|info| info.captured_locals.clone())
                .unwrap_or_default();
            let name = decl.name;
            body.anonymous_types.push(std::sync::Arc::new(decl));
            vec![body.alloc_stmt_at(Stmt::LocalClass { name, captures }, source_line(stmt))]
        }
        // Modifiers are adjacent metadata for a local type declaration.
        JavaSyntaxKind::ModifierList => Vec::new(),
        _ => return Err(LowerError::Semantic {
            message: format!("unsupported statement syntax: {:?}", stmt.kind()),
            line: source_line(stmt), range: Some(stmt.text_range()),
        }),
    };
    Ok(lowered)
}

fn lower_local_var_decl(decl: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<Vec<StmtId>> {
    let declared_ty = decl
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Type)
        .ok_or(LowerError::MissingType)?;
    let is_var = is_var_type(&declared_ty);
    let explicit_ty = if is_var {
        None
    } else {
        Some(body.lower_type(&declared_ty)?)
    };
    let mut stmts = Vec::new();
    let declarators = var_declarators(decl);
    if is_var { validate_var_declarators(&declared_ty, &declarators)?; }
    for declarator in declarators {
        let name = first_ident(&declarator).ok_or(LowerError::MissingMethodName)?;
        let explicit_ty = explicit_ty.clone().map(|mut ty| {
            for _ in declarator
                .children_with_tokens()
                .filter_map(|n| n.into_token())
                .take_while(|t| t.kind() != JavaSyntaxKind::Eq)
                .filter(|t| t.kind() == JavaSyntaxKind::LBrack)
            {
                ty = Ty::Array(Box::new(ty));
            }
            ty
        });
        let initializer = if let Some(tokens) = initializer_tokens(&declarator) {
            if let Some(ty) = &explicit_ty {
                body.lower_initializer_tokens(&tokens, ty)?
            } else {
                body.lower_expr_tokens(&tokens)?
            }
        } else {
            None
        };
        let ty = local_var_type(
            is_var,
            explicit_ty.as_ref(),
            initializer,
            body,
            source_line(&declarator),
        )?;
        body.define_local(Ustr::from(name.text()), ty.clone());
        if let Some(init) = initializer
            && decl
                .children()
                .filter(|n| n.kind() == JavaSyntaxKind::ModifierList)
                .any(|n| {
                    crate::hir::lowering::modifiers::access_flags(&n) & crate::classfile::ACC_FINAL
                        != 0
                })
        {
            body.define_constant(Ustr::from(name.text()), init, &ty);
        }
        stmts.push(
            body.alloc_stmt_at(
                Stmt::LocalVar(LocalVarDecl {
                    is_final: decl
                        .children()
                        .filter(|n| n.kind() == JavaSyntaxKind::ModifierList)
                        .any(|n| {
                            crate::hir::lowering::modifiers::access_flags(&n)
                                & crate::classfile::ACC_FINAL
                                != 0
                        }),
                    ty,
                    name: Ustr::from(name.text()),
                    initializer,
                }),
                source_line(&declarator),
            ),
        );
    }

    Ok(stmts)
}

fn var_declarators(decl: &JavaSyntaxNode) -> Vec<JavaSyntaxNode> {
    decl.children()
        .find(|node| node.kind() == JavaSyntaxKind::VarDeclaratorList)
        .into_iter()
        .flat_map(|list| {
            list.children()
                .filter(|node| node.kind() == JavaSyntaxKind::VarDeclarator)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn local_var_type(
    is_var: bool,
    explicit_ty: Option<&Ty>,
    initializer: Option<ExprId>,
    body: &mut BodyBuilder,
    line: u16,
) -> LowerResult<Ty> {
    if is_var {
        body.body.minimum_source_version = body.body.minimum_source_version.max(10);
        if let Some(initializer) = initializer {
            let mut core = initializer;
            while let Expr::Parens(inner) = body.body.exprs[core] { core = inner; }
            if matches!(body.body.exprs[core], Expr::NullLiteral | Expr::Lambda { .. } | Expr::MethodRef { .. }) {
                return Err(LowerError::Semantic { message: "var requires an initializer with a standalone non-null type".to_owned(), line, range: None });
            }
            if let Expr::NewObject { anonymous: Some(info), .. } = &body.body.exprs[core]
                && info.uses_diamond
            {
                // A var initializer is a standalone expression: retain the
                // anonymous type and its members instead of a poly base type.
                let ty = Ty::Class(info.class_name);
                body.body.expr_types.insert(core, ty.clone());
                body.body.expr_types.insert(initializer, ty.clone());
                return Ok(ty);
            }
        }
        let initializer = initializer.ok_or(LowerError::VarRequiresInitializer { line })?;
        let ty = body.expr_ty(initializer);
        if matches!(ty, Ty::Null | Ty::Void) {
            return Err(LowerError::Semantic { message: "var requires an initializer with a standalone non-null type".to_owned(), line, range: None });
        }
        Ok(ty.upward_projection())
    } else {
        explicit_ty.cloned().ok_or(LowerError::MissingType)
    }
}

fn validate_var_declarators(declared_ty: &JavaSyntaxNode, declarators: &[JavaSyntaxNode]) -> LowerResult<()> {
    if declarators.len() != 1
        || declared_ty.descendants_with_tokens().any(|node| node.kind() == JavaSyntaxKind::LBrack)
        || declarators.iter().any(|declarator| declarator.children_with_tokens()
            .filter_map(|node| node.into_token())
            .take_while(|token| token.kind() != JavaSyntaxKind::Eq)
            .any(|token| token.kind() == JavaSyntaxKind::LBrack))
    {
        return Err(LowerError::Semantic { message: "var requires one variable without array dimensions".to_owned(), line: source_line(declared_ty), range: Some(declared_ty.text_range()) });
    }
    Ok(())
}

fn lower_expr_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<Option<StmtId>> {
    let expr = lower_statement_expr(stmt, body)?;
    Ok(Some(body.alloc_stmt_at(Stmt::Expr(expr), source_line(stmt))))
}

fn lower_statement_expr(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<ExprId> {
    let tokens = expr_tokens(stmt);
    if tokens.is_empty() {
        return Err(LowerError::UnsupportedExpression);
    }

    let expr = body
        .lower_expr_tokens(&tokens)?
        .ok_or(LowerError::UnsupportedExpression)?;
    if !matches!(
        body.body.exprs[expr],
        Expr::Assign { .. }
            | Expr::MethodCall { .. }
            | Expr::NewObject { .. }
            | Expr::ConstructorCall { .. }
            | Expr::PostInc(_)
            | Expr::PostDec(_)
            | Expr::Unary {
                op: UnaryOp::PreInc | UnaryOp::PreDec,
                ..
            }
    ) {
        return Err(LowerError::Semantic {
            message: "not a statement".to_owned(),
            line: source_line(stmt),
            range: Some(stmt.text_range()),
        });
    }
    Ok(expr)
}

fn lower_return_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let tokens = tokens_after_keyword(stmt, JavaSyntaxKind::ReturnKw);
    let expr = body.lower_expr_tokens(&tokens)?;
    Ok(body.alloc_stmt_at(Stmt::Return(expr), source_line(stmt)))
}

fn lower_break_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> StmtId {
    body.alloc_stmt_at(Stmt::Break(optional_label(stmt)), source_line(stmt))
}

fn lower_continue_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> StmtId {
    body.alloc_stmt_at(Stmt::Continue(optional_label(stmt)), source_line(stmt))
}

fn lower_labeled_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let label = stmt
        .children_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| token.kind() == JavaSyntaxKind::Ident)
        .map(|token| Ustr::from(token.text()))
        .ok_or(LowerError::MissingMethodName)?;
    let body_node = stmt
        .children()
        .find(is_statement_node)
        .ok_or(LowerError::UnsupportedExpression)?;
    body.enter_scope();
    let labeled_body = lower_stmt_as_branch(&body_node, body)?;
    body.exit_scope();

    Ok(body.alloc_stmt_at(
        Stmt::Labeled {
            label,
            body: labeled_body,
        },
        source_line(stmt),
    ))
}

fn lower_yield_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let tokens = tokens_after_keyword(stmt, JavaSyntaxKind::YieldKw);
    let expr = body
        .lower_expr_tokens(&tokens)?
        .ok_or(LowerError::UnsupportedExpression)?;
    Ok(body.alloc_stmt_at(Stmt::Yield(expr), source_line(stmt)))
}

fn lower_assert_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let tokens = tokens_after_keyword(stmt, JavaSyntaxKind::AssertKw);
    // The condition runs until the message separator `:`. A `:` inside a
    // ternary belongs to the condition, so track `?`/`:` pairing.
    let mut split = None;
    let mut ternary_depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            JavaSyntaxKind::Question => ternary_depth += 1,
            JavaSyntaxKind::Colon if ternary_depth > 0 => ternary_depth -= 1,
            JavaSyntaxKind::Colon => {
                split = Some(index);
                break;
            }
            _ => {}
        }
    }
    let (condition_tokens, message_tokens) = match split {
        Some(index) => (&tokens[..index], Some(&tokens[index + 1..])),
        None => (&tokens[..], None),
    };
    let condition = body
        .lower_expr_tokens(condition_tokens)?
        .ok_or(LowerError::UnsupportedExpression)?;
    let message = match message_tokens {
        Some(message_tokens) => body.lower_expr_tokens(message_tokens)?,
        None => None,
    };
    Ok(body.alloc_stmt_at(Stmt::Assert { condition, message }, source_line(stmt)))
}

fn lower_throw_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let tokens = tokens_after_keyword(stmt, JavaSyntaxKind::ThrowKw);
    let expr = body
        .lower_expr_tokens(&tokens)?
        .ok_or(LowerError::UnsupportedExpression)?;
    Ok(body.alloc_stmt_at(Stmt::Throw(expr), source_line(stmt)))
}

fn lower_if_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let condition = body
        .lower_expr_tokens(&tokens_in_first_parens(stmt)?)?
        .ok_or(LowerError::UnsupportedExpression)?;
    let (yes, no) = crate::hir::pattern::condition(&body.body, condition);
    // Switch expressions share the SwitchStmt syntax kind. Ignore every node
    // inside the condition's parentheses when selecting statement branches.
    let mut depth = 0usize;
    let mut header_end = 0usize;
    for token in stmt.descendants_with_tokens().filter_map(|element| element.into_token()) {
        match token.kind() {
            JavaSyntaxKind::LParen => depth += 1,
            JavaSyntaxKind::RParen => {
                depth -= 1;
                if depth == 0 { header_end = usize::from(token.text_range().end()); break; }
            }
            _ => {}
        }
    }
    let mut branches = stmt.children().filter(move |node| {
        usize::from(node.text_range().start()) >= header_end && is_statement_node(node)
    });
    let then_node = branches.next().ok_or(LowerError::UnsupportedExpression)?;
    body.enter_scope();
    body.define_pattern_bindings(yes);
    let then_branch = lower_stmt_as_branch(&then_node, body)?;
    body.exit_scope();
    body.enter_scope();
    body.define_pattern_bindings(no);
    let else_branch = branches
        .next()
        .map(|node| lower_stmt_as_branch(&node, body))
        .transpose()?;
    body.exit_scope();

    Ok(body.alloc_stmt_at(
        Stmt::If {
            condition,
            then_branch,
            else_branch,
        },
        source_line(stmt),
    ))
}

fn lower_for_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    if let Some(for_each) = stmt
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::ForEach)
    {
        return lower_for_each_stmt(&for_each, body);
    }

    body.enter_scope();
    let init = stmt
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::ForInit)
        .map(|node| lower_for_init(&node, body))
        .transpose()?
        .flatten();
    let condition = stmt.children()
        .find(|node| node.kind() == JavaSyntaxKind::ForCond)
        .map(|node| body.lower_expr_tokens(&expr_tokens(&node)))
        .transpose()?
        .flatten();
    let mut update = Vec::new();
    if let Some(condition) = condition {
        body.define_pattern_bindings(crate::hir::pattern::condition(&body.body, condition).0);
    }
    for step in stmt.children().filter(|node| node.kind() == JavaSyntaxKind::ForUpdate) {
        update.push(lower_statement_expr(&step, body)?);
    }
    let body_node = stmt
        .children()
        .filter(is_statement_node)
        .last()
        .ok_or(LowerError::UnsupportedExpression)?;
    let loop_body = lower_stmt_as_branch(&body_node, body)?;
    body.exit_scope();

    Ok(body.alloc_stmt_at(
        Stmt::For {
            init,
            condition,
            update,
            body: loop_body,
        },
        source_line(stmt),
    ))
}

fn lower_for_init(init: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<Option<StmtId>> {
    if init
        .children()
        .any(|child| child.kind() == JavaSyntaxKind::Type)
    {
        let mut lowered = lower_for_init_var_decl(init, body)?;
        if lowered.len() <= 1 {
            return Ok(lowered.pop());
        }
        return Ok(Some(body.alloc_stmt_at(
            Stmt::Block(Block { stmts: lowered }),
            source_line(init),
        )));
    }

    let mut steps = Vec::new();
    for step in init.children().filter(|node| node.kind() == JavaSyntaxKind::ExprStmt) {
        let expr = lower_statement_expr(&step, body)?;
        steps.push(body.alloc_stmt_at(Stmt::Expr(expr), source_line(&step)));
    }
    if steps.len() <= 1 {
        return Ok(steps.pop());
    }
    Ok(Some(body.alloc_stmt_at(Stmt::Block(Block { stmts: steps }), source_line(init))))
}

fn lower_for_init_var_decl(
    init: &JavaSyntaxNode,
    body: &mut BodyBuilder,
) -> LowerResult<Vec<StmtId>> {
    let declared_ty = init
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Type)
        .ok_or(LowerError::MissingType)?;
    let is_var = is_var_type(&declared_ty);
    let explicit_ty = if is_var { None } else { Some(body.lower_type(&declared_ty)?) };
    let mut stmts = Vec::new();
    let declarators = var_declarators(init);
    if is_var { validate_var_declarators(&declared_ty, &declarators)?; }
    for declarator in declarators {
        let name = first_ident(&declarator).ok_or(LowerError::MissingMethodName)?;
        let initializer = if let Some(tokens) = initializer_tokens(&declarator) {
            body.lower_expr_tokens(&tokens)?
        } else {
            None
        };
        let ty = local_var_type(is_var, explicit_ty.as_ref(), initializer, body, source_line(&declarator))?;
        let name = Ustr::from(name.text());
        body.define_local(name, ty.clone());
        if let Some(expr) = initializer
            && init
                .children()
                .filter(|n| n.kind() == JavaSyntaxKind::ModifierList)
                .any(|n| {
                    crate::hir::lowering::modifiers::access_flags(&n) & crate::classfile::ACC_FINAL
                        != 0
                })
        {
            body.define_constant(name, expr, &ty);
        }
        stmts.push(
            body.alloc_stmt_at(
                Stmt::LocalVar(LocalVarDecl {
                    is_final: init
                        .children()
                        .filter(|n| n.kind() == JavaSyntaxKind::ModifierList)
                        .any(|n| {
                            crate::hir::lowering::modifiers::access_flags(&n)
                                & crate::classfile::ACC_FINAL
                                != 0
                        }),
                    ty: ty.clone(),
                    name,
                    initializer,
                }),
                source_line(&declarator),
            ),
        );
    }

    Ok(stmts)
}

fn lower_for_each_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let declared_ty = stmt
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Type)
        .ok_or(LowerError::MissingType)?;
    let inferred = is_var_type(&declared_ty);
    let explicit_ty = if inferred { None } else { Some(body.lower_type(&declared_ty)?) };
    let var_name = for_each_var_name(stmt)?;
    let iterable = body
        .lower_expr_tokens(&for_each_iterable_tokens(stmt))?
        .ok_or(LowerError::UnsupportedExpression)?;
    let var_type = if inferred {
        body.body.minimum_source_version = body.body.minimum_source_version.max(10);
        let invalid = || LowerError::Semantic {
            message: "cannot infer enhanced-for variable type from this expression".to_owned(),
            line: source_line(stmt), range: Some(stmt.text_range()),
        };
        if declared_ty.descendants_with_tokens().any(|node| node.kind() == JavaSyntaxKind::LBrack) {
            return Err(invalid());
        }
        fn element_type(catalog: &crate::call_resolver::ClassCatalog, ty: &Ty) -> Option<Ty> {
            match ty {
                Ty::Array(element) => Some((**element).clone()),
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds.iter().find_map(|bound| element_type(catalog, bound)),
                Ty::Wildcard(Some(bound)) => element_type(catalog, bound),
                _ => match catalog.resolve_supertype_application_from(ty, "java/lang/Iterable") {
                    Some(Ty::Applied(_, arguments)) if arguments.len() == 1 => Some(arguments[0].clone()),
                    Some(Ty::Class(_)) => Some(Ty::object()),
                    _ => None,
                },
            }
        }
        let iterable_ty = body.expr_ty(iterable);
        let element = element_type(&body.type_resolver.catalog, &iterable_ty).ok_or_else(invalid)?;
        element.upward_projection()
    } else {
        explicit_ty.unwrap()
    };

    body.enter_scope();
    body.define_local(var_name, var_type.clone());
    let body_node = stmt
        .children()
        .filter(is_statement_node)
        .last()
        .ok_or(LowerError::UnsupportedExpression)?;
    let loop_body = lower_stmt_as_branch(&body_node, body)?;
    body.exit_scope();

    Ok(body.alloc_stmt_at(
        Stmt::ForEach {
            var_type,
            var_name,
            iterable,
            body: loop_body,
        },
        source_line(stmt),
    ))
}

fn lower_synchronized_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let lock = body.lower_expr_tokens(&tokens_in_first_parens(stmt)?)?
        .ok_or(LowerError::UnsupportedExpression)?;
    let block = stmt.children().find(|child| child.kind() == JavaSyntaxKind::Block)
        .ok_or(LowerError::UnsupportedExpression)?;
    let block = lower_block(&block, body)?;
    Ok(body.alloc_stmt_at(Stmt::Synchronized(lock, block), source_line(stmt)))
}

fn lower_while_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let condition = body
        .lower_expr_tokens(&tokens_in_first_parens(stmt)?)?
        .ok_or(LowerError::UnsupportedExpression)?;
    let body_node = stmt
        .children()
        .filter(is_statement_node)
        .last()
        .ok_or(LowerError::UnsupportedExpression)?;
    body.enter_scope();
    body.define_pattern_bindings(crate::hir::pattern::condition(&body.body, condition).0);
    let loop_body = lower_stmt_as_branch(&body_node, body)?;
    body.exit_scope();

    Ok(body.alloc_stmt_at(
        Stmt::While {
            condition,
            body: loop_body,
        },
        source_line(stmt),
    ))
}

fn lower_do_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let body_node = stmt
        .children()
        .find(is_statement_node)
        .ok_or(LowerError::UnsupportedExpression)?;
    let loop_body = lower_stmt_as_branch(&body_node, body)?;
    let keyword_end = stmt.children_with_tokens().filter_map(|element| element.into_token())
        .find(|token| token.kind() == JavaSyntaxKind::WhileKw)
        .map(|token| token.text_range().end()).ok_or(LowerError::UnsupportedExpression)?;
    let condition_tokens = expr_tokens(stmt).into_iter()
        .filter(|token| token.syntax.text_range().start() >= keyword_end).collect::<Vec<_>>();
    let condition = body
        .lower_expr_tokens(&condition_tokens)?
        .ok_or(LowerError::UnsupportedExpression)?;

    Ok(body.alloc_stmt_at(
        Stmt::Do {
            body: loop_body,
            condition,
        },
        source_line(stmt),
    ))
}

fn lower_try_stmt(stmt: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let resources_node = stmt
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::TryWithResources);

    let try_block = stmt
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Block)
        .ok_or(LowerError::UnsupportedExpression)?;
    let (resources, try_body) = if let Some(resources_node) = resources_node {
        body.enter_scope();
        let resources = lower_try_resources(&resources_node, body)?;
        let try_body = lower_block(&try_block, body)?;
        body.exit_scope();
        (resources, try_body)
    } else {
        (Vec::new(), lower_block(&try_block, body)?)
    };
    let catches = stmt
        .children()
        .filter(|child| child.kind() == JavaSyntaxKind::CatchClause)
        .map(|clause| lower_catch_clause(&clause, body))
        .collect::<LowerResult<Vec<_>>>()?;
    let finally = stmt
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::FinallyClause)
        .map(|clause| lower_finally_clause(&clause, body))
        .transpose()?;

    Ok(body.alloc_stmt_at(
        Stmt::Try(TryStmt {
            resources,
            body: try_body,
            catches,
            finally,
        }),
        source_line(stmt),
    ))
}

fn lower_try_resources(
    resources: &JavaSyntaxNode,
    body: &mut BodyBuilder,
) -> LowerResult<Vec<TryResource>> {
    resources
        .children()
        .filter(|child| child.kind() == JavaSyntaxKind::Resource)
        .map(|resource| lower_try_resource(&resource, body))
        .collect()
}

fn lower_try_resource(
    resource: &JavaSyntaxNode,
    body: &mut BodyBuilder,
) -> LowerResult<TryResource> {
    let Some(declared_ty) = resource
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Type)
    else {
        // Java 9+ effectively-final variable or field-access resource: `try (out) { ... }`
        body.body.minimum_source_version = body.body.minimum_source_version.max(9);
        let tokens = expr_tokens(resource);
        let init_expr = body
            .lower_expr_tokens(&tokens)?
            .ok_or(LowerError::UnsupportedExpression)?;
        let ty = body.expr_ty(init_expr);
        let name = Ustr::from(&format!("$resource_{}", init_expr.into_raw().into_u32()));
        return Ok(TryResource {
            ty,
            infer_type: true,
            name,
            initializer: Some(init_expr),
        });
    };
    let is_var = is_var_type(&declared_ty);
    if is_var { validate_var_declarators(&declared_ty, std::slice::from_ref(resource))?; }
    let explicit_ty = if is_var {
        None
    } else {
        Some(body.lower_type(&declared_ty)?)
    };
    let initializer = if let Some(tokens) = initializer_tokens(resource) {
        body.lower_expr_tokens(&tokens)?
    } else {
        None
    };
    let ty = local_var_type(
        is_var,
        explicit_ty.as_ref(),
        initializer,
        body,
        source_line(resource),
    )?;
    let name = resource_var_name(resource)?;
    body.define_local(name, ty.clone());

    Ok(TryResource {
        ty,
        infer_type: is_var,
        name,
        initializer,
    })
}

fn lower_catch_clause(clause: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<CatchClause> {
    let is_final = clause
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::ModifierList)
        .is_some_and(|mods| {
            mods.descendants_with_tokens()
                .filter_map(|e| e.into_token())
                .any(|t| t.kind() == JavaSyntaxKind::FinalKw)
        });
    let mut caught_types = Vec::new();
    for ty_node in clause
        .children()
        .filter(|child| child.kind() == JavaSyntaxKind::Type)
    {
        caught_types.push(body.lower_type(&ty_node)?);
    }
    if caught_types.is_empty() {
        return Err(LowerError::MissingType);
    }
    let exception_type = if caught_types.len() == 1 {
        caught_types[0].clone()
    } else {
        common_exception_supertype(&body.type_resolver.catalog, &caught_types)
    };
    let var_name = catch_var_name(clause)?;
    let catch_block = clause
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Block)
        .ok_or(LowerError::UnsupportedExpression)?;

    body.enter_scope();
    body.define_local(var_name, exception_type.clone());
    let block = lower_block(&catch_block, body)?;
    body.exit_scope();

    Ok(CatchClause {
        exception_type,
        is_final: is_final || caught_types.len() > 1,
        caught_types,
        var_name,
        body: block,
    })
}

fn common_exception_supertype(catalog: &crate::call_resolver::ClassCatalog, types: &[Ty]) -> Ty {
    let first = types[0].internal_name();
    let mut parts = Vec::new();
    for ancestor in catalog.lookup_order(&first) {
        if !catalog.is_interface(ancestor.as_str())
            && types[1..]
                .iter()
                .all(|t| catalog.is_subtype(&t.internal_name(), ancestor.as_str()))
        {
            parts.push(Ty::class(ancestor.as_str()));
            break;
        }
    }
    if parts.is_empty() {
        parts.push(Ty::class("java/lang/Throwable"));
    }
    for ancestor in catalog.lookup_order(&first) {
        if catalog.is_interface(ancestor.as_str())
            && types[1..]
                .iter()
                .all(|t| catalog.is_subtype(&t.internal_name(), ancestor.as_str()))
        {
            // A multi-catch variable has the least containing parameterization
            // of each common interface, rather than its raw erasure.
            let ty = types.iter().map(|caught| {
                let projected = match caught {
                    Ty::Class(owner) => catalog.resolve_supertype_application(owner.as_str(), &[], ancestor.as_str()),
                    Ty::Applied(owner, args) => catalog.resolve_supertype_application(owner.as_str(), args, ancestor.as_str()),
                    _ => None,
                };
                projected.unwrap_or_else(|| Ty::class(ancestor.as_str()))
            }).reduce(|left, right| catalog.least_upper_bound(&left, &right))
                .unwrap_or_else(|| Ty::class(ancestor.as_str()));
            if !parts.contains(&ty) {
                parts.push(ty);
            }
        }
    }
    if parts.len() == 1 {
        parts.into_iter().next().unwrap()
    } else {
        Ty::Intersection(parts)
    }
}

fn lower_finally_clause(clause: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<Block> {
    let block = clause
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Block)
        .ok_or(LowerError::UnsupportedExpression)?;
    lower_block(&block, body)
}

pub(super) fn lower_switch_expr(
    switch: &JavaSyntaxNode,
    body: &mut BodyBuilder,
) -> LowerResult<ExprId> {
    body.body.minimum_source_version = body.body.minimum_source_version.max(14);
    let selector = body
        .lower_expr_tokens(&tokens_in_first_parens(switch)?)?
        .ok_or(LowerError::UnsupportedExpression)?;
    let selector_ty = body.expr_ty(selector);
    if body.active_lambda_params.is_empty() && selector_ty.erasure() != Ty::object() {
        body.body.expr_types.insert(selector, selector_ty.clone());
    }
    let mut ty = None;
    let cases = lower_switch_cases(switch, body, selector, &selector_ty, &mut ty, true)?;

    let ty = ty.unwrap_or_else(Ty::object);
    Ok(body.alloc_expr(Expr::Switch {
        selector,
        cases,
        ty,
    }))
}

fn lower_switch_stmt(switch: &JavaSyntaxNode, body: &mut BodyBuilder) -> LowerResult<StmtId> {
    let selector = body
        .lower_expr_tokens(&tokens_in_first_parens(switch)?)?
        .ok_or(LowerError::UnsupportedExpression)?;
    let selector_ty = body.expr_ty(selector);
    if body.active_lambda_params.is_empty() && selector_ty.erasure() != Ty::object() {
        body.body.expr_types.insert(selector, selector_ty.clone());
    }
    let mut ty = None;
    let cases = lower_switch_cases(switch, body, selector, &selector_ty, &mut ty, false)?;

    Ok(body.alloc_stmt_at(Stmt::Switch { selector, cases }, source_line(switch)))
}

fn lower_switch_cases(
    switch: &JavaSyntaxNode,
    body: &mut BodyBuilder,
    selector: ExprId,
    selector_ty: &Ty,
    switch_ty: &mut Option<Ty>,
    is_expr: bool,
) -> LowerResult<Vec<SwitchCase>> {
    let labels = switch.children().find(|node| node.kind() == JavaSyntaxKind::SwitchBlock)
        .into_iter().flat_map(|block| block.children()).filter(|node| node.kind() == JavaSyntaxKind::SwitchLabel);
    body.enter_scope();
    let mut result = Vec::new();
    for label in labels {
        // Colon groups share ordinary declarations, while flow-scoped pattern
        // bindings stop at the next independently reachable case entry.
        body.enter_scope();
        let cases = lower_switch_label(&label, body, selector, selector_ty, switch_ty, is_expr)?;
        let arrow = cases.first().is_some_and(|case| matches!(case, SwitchCase::Case { is_arrow: true, .. } | SwitchCase::Default { is_arrow: true, .. }));
        if arrow { body.exit_scope(); }
        else {
            let declarations = cases.iter().flat_map(|case| match case {
                SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. } => body.iter(),
            }).filter_map(|id| match &body.body.stmts[*id] {
                Stmt::LocalVar(var) => Some(var.name), _ => None,
            }).collect();
            body.finish_switch_case_scope(&declarations);
        }
        result.extend(cases);
    }
    body.exit_scope();
    Ok(result)
}

fn lower_case_pattern(
    tokens: &[ExprToken],
    body: &mut BodyBuilder,
    selector_ty: &Ty,
) -> LowerResult<ExprId> {
    if tokens.len() == 1 && tokens[0].kind == JavaSyntaxKind::Ident {
        let enum_name = selector_ty.internal_name();
        if (body.type_resolver.catalog.class_access_flags(&enum_name) & crate::classfile::ACC_ENUM
            != 0
            || body.type_resolver.catalog.super_class_of(&enum_name) == Some("java/lang/Enum"))
            && body
                .type_resolver
                .catalog
                .resolve_static_field(&enum_name, &tokens[0].text)
                .is_some()
        {
            let target = body.alloc_expr(Expr::ClassName(Ustr::from(&enum_name)));
            return Ok(body.alloc_expr(Expr::FieldAccess {
                target,
                field: Ustr::from(&tokens[0].text),
            }));
        }
    }
    let pattern = body.lower_expr_tokens(tokens)?.ok_or(LowerError::UnsupportedExpression)?;
    // A qualified integral/String constant is valid in old switches. Only a
    // qualified enum constant needs the Java 21 source-level relaxation.
    if let Expr::FieldAccess { target, field } = &body.body.exprs[pattern]
        && let Expr::ClassName(owner) = &body.body.exprs[*target]
        && body.type_resolver.catalog.resolve_static_field(owner.as_str(), field.as_str())
            .is_some_and(|field| field.access_flags & crate::classfile::ACC_ENUM != 0)
    {
        body.body.minimum_source_version = body.body.minimum_source_version.max(21);
    }
    Ok(pattern)
}

fn lower_switch_label(
    label: &JavaSyntaxNode,
    body: &mut BodyBuilder,
    selector: ExprId,
    selector_ty: &Ty,
    switch_ty: &mut Option<Ty>,
    is_expr: bool,
) -> LowerResult<Vec<SwitchCase>> {
    let rule = label.children().find(|child| child.kind() == JavaSyntaxKind::SwitchRule);
    let is_arrow = rule.is_some();
    if is_arrow {
        body.body.minimum_source_version = body.body.minimum_source_version.max(14);
    }
    let is_default = has_token(label, JavaSyntaxKind::DefaultKw);
    let tokens = case_pattern_tokens(label);
    let source_patterns = label.children().filter(|child| child.kind() == JavaSyntaxKind::PatternExpr).count();
    let is_pattern = source_patterns != 0;
    let guard = tokens.iter().position(|token| token.kind == JavaSyntaxKind::Ident && token.text == "when"
        && token.syntax.parent().is_some_and(|parent| parent.kind() == JavaSyntaxKind::SwitchLabel));
    // Resolve labels before the following declarations can shadow a field or
    // constant used by that label itself.
    let patterns = if is_default {
        if tokens.iter().any(|token| token.kind == JavaSyntaxKind::NullKw) { vec![body.alloc_expr(Expr::NullLiteral)] } else { vec![] }
    } else if is_pattern {
        if source_patterns != 1 {
            return Err(LowerError::Semantic { message: "multiple patterns are not allowed in one case label".to_owned(), line: source_line(label), range: None });
        }
        let pattern_tokens = &tokens[..guard.unwrap_or(tokens.len())];
        let first = pattern_tokens.first().ok_or(LowerError::UnsupportedExpression)?;
        let mut operand = first.clone(); operand.kind = JavaSyntaxKind::NullKw; operand.text = "null".to_owned();
        let mut operator = first.clone(); operator.kind = JavaSyntaxKind::InstanceofKw; operator.text = "instanceof".to_owned();
        let mut test_tokens = vec![operand, operator]; test_tokens.extend_from_slice(pattern_tokens);
        let previous = body.pattern_input.replace((selector_ty.clone(), selector));
        let lowered = body.lower_expr_tokens(&test_tokens);
        body.pattern_input = previous;
        let mut pattern = lowered?.ok_or(LowerError::UnsupportedExpression)?;
        body.define_pattern_bindings(crate::hir::pattern::condition(&body.body, pattern).0);
        if let Some(guard) = guard {
            let guard = body.lower_expr_tokens(&tokens[guard + 1..])?.ok_or(LowerError::UnsupportedExpression)?;
            pattern = body.alloc_expr(Expr::Binary { op: BinaryOp::AndAnd, left: pattern, right: guard });
            body.define_pattern_bindings(crate::hir::pattern::condition(&body.body, pattern).0);
        }
        vec![pattern]
    } else {
        if guard.is_some() { return Err(LowerError::Semantic { message: "guard requires a pattern case label".to_owned(), line: source_line(label), range: None }); }
        split_top_level_commas(&tokens).into_iter().map(|tokens| lower_case_pattern(tokens, body, selector_ty)).collect::<LowerResult<Vec<_>>>()?
    };
    if patterns.len() > 1 {
        body.body.minimum_source_version = body.body.minimum_source_version.max(14);
    }
    let statements = if let Some(rule) = rule { lower_switch_rule(&rule, body, switch_ty, is_expr)? }
        else { lower_switch_colon_body(label, body, switch_ty)? };
    let count = patterns.len();
    let mut result = patterns.into_iter().enumerate().map(|(index, pattern)| SwitchCase::Case {
        pattern,
        body: if is_arrow || (!is_default && index + 1 == count) { statements.clone() } else { vec![] },
        is_arrow,
        is_pattern,
    }).collect::<Vec<_>>();
    if is_default { result.push(SwitchCase::Default { body: statements, is_arrow }); }
    Ok(result)
}

fn collect_switch_yield_ty_stmt(body: &BodyBuilder, stmt_id: StmtId, switch_ty: &mut Option<Ty>) {
    match &body.body.stmts[stmt_id] {
        Stmt::Yield(expr) => {
            let ty = body.expr_ty(*expr);
            let primitive =
                |ty: &Ty| crate::ty::check::unboxing_type(ty).unwrap_or_else(|| ty.clone());
            *switch_ty = Some(match switch_ty.as_ref() {
                Some(previous) if previous == &ty => ty,
                Some(previous)
                    if primitive(previous).is_numeric() && primitive(&ty).is_numeric() =>
                {
                    crate::ty::check::numeric_promotion(&primitive(previous), &primitive(&ty))
                        .unwrap_or(Ty::Int)
                }
                Some(previous) => body.type_resolver.catalog.least_upper_bound(previous, &ty),
                None => ty,
            });
        }
        Stmt::Block(block) | Stmt::Synchronized(_, block) => {
            collect_switch_yield_ty(body, &block.stmts, switch_ty);
        }
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_switch_yield_ty_stmt(body, *then_branch, switch_ty);
            if let Some(else_branch) = else_branch {
                collect_switch_yield_ty_stmt(body, *else_branch, switch_ty);
            }
        }
        Stmt::While { body: inner, .. }
        | Stmt::Do { body: inner, .. }
        | Stmt::For { body: inner, .. }
        | Stmt::ForEach { body: inner, .. }
        | Stmt::Labeled { body: inner, .. } => {
            collect_switch_yield_ty_stmt(body, *inner, switch_ty);
        }
        Stmt::Switch { cases, .. } => {
            // A switch statement does not establish a yield target. Its
            // yields still contribute values to the enclosing expression.
            for case in cases {
                let (SwitchCase::Case { body: stmts, .. } | SwitchCase::Default { body: stmts, .. }) = case;
                collect_switch_yield_ty(body, stmts, switch_ty);
            }
        }
        Stmt::Try(try_stmt) => {
            collect_switch_yield_ty(body, &try_stmt.body.stmts, switch_ty);
            for catch in &try_stmt.catches {
                collect_switch_yield_ty(body, &catch.body.stmts, switch_ty);
            }
            if let Some(finally) = &try_stmt.finally {
                collect_switch_yield_ty(body, &finally.stmts, switch_ty);
            }
        }
        _ => {}
    }
}

fn collect_switch_yield_ty(body: &BodyBuilder, stmts: &[StmtId], switch_ty: &mut Option<Ty>) {
    for &stmt_id in stmts {
        collect_switch_yield_ty_stmt(body, stmt_id, switch_ty);
    }
}

fn lower_switch_rule(
    rule: &JavaSyntaxNode,
    body: &mut BodyBuilder,
    switch_ty: &mut Option<Ty>,
    is_expr: bool,
) -> LowerResult<Vec<StmtId>> {
    if let Some(block) = rule
        .children()
        .find(|child| child.kind() == JavaSyntaxKind::Block)
    {
        let block = lower_block(&block, body)?;
        collect_switch_yield_ty(body, &block.stmts, switch_ty);
        return Ok(vec![
            body.alloc_stmt_at(Stmt::Block(block), source_line(rule)),
        ]);
    }

    let mut stmts = Vec::new();
    for child in rule
        .children()
        .filter(|node| is_statement_node(node) && node.kind() != JavaSyntaxKind::SwitchStmt)
    {
        stmts.extend(lower_stmt_nodes(&child, body)?);
    }
    if !stmts.is_empty() {
        collect_switch_yield_ty(body, &stmts, switch_ty);
        return Ok(stmts);
    }

    let value = body
        .lower_expr_tokens(&expr_tokens(rule))?
        .ok_or(LowerError::UnsupportedExpression)?;
    let stmt = body.alloc_stmt_at(
        if is_expr {
            Stmt::Yield(value)
        } else {
            Stmt::Expr(value)
        },
        source_line(rule),
    );
    collect_switch_yield_ty_stmt(body, stmt, switch_ty);
    Ok(vec![stmt])
}

fn lower_switch_colon_body(
    label: &JavaSyntaxNode,
    body: &mut BodyBuilder,
    switch_ty: &mut Option<Ty>,
) -> LowerResult<Vec<StmtId>> {
    let mut stmts = Vec::new();
    for child in label.children().filter(is_statement_node) {
        let lowered = lower_stmt_nodes(&child, body)?;
        for stmt in &lowered {
            body.define_pattern_bindings(crate::hir::pattern::after_statement(&body.body, *stmt));
        }
        stmts.extend(lowered);
    }
    collect_switch_yield_ty(body, &stmts, switch_ty);
    Ok(stmts)
}

fn is_statement_node(node: &JavaSyntaxNode) -> bool {
    matches!(
        node.kind(),
        JavaSyntaxKind::Block
            | JavaSyntaxKind::ExprStmt
            | JavaSyntaxKind::EmptyStmt
            | JavaSyntaxKind::LocalVarDecl
            | JavaSyntaxKind::IfStmt
            | JavaSyntaxKind::ForStmt
            | JavaSyntaxKind::WhileStmt
            | JavaSyntaxKind::DoStmt
            | JavaSyntaxKind::TryStmt
            | JavaSyntaxKind::SynchronizedStmt
            | JavaSyntaxKind::AssertStmt
            | JavaSyntaxKind::ReturnStmt
            | JavaSyntaxKind::ThrowStmt
            | JavaSyntaxKind::BreakStmt
            | JavaSyntaxKind::ContinueStmt
            | JavaSyntaxKind::LabeledStmt
            | JavaSyntaxKind::SwitchStmt
            | JavaSyntaxKind::YieldStmt
    )
}

fn split_top_level_commas(tokens: &[ExprToken]) -> Vec<&[ExprToken]> {
    let mut parts = Vec::new();
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut start = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            JavaSyntaxKind::LParen => paren += 1,
            JavaSyntaxKind::RParen => paren = paren.saturating_sub(1),
            JavaSyntaxKind::LBrack => bracket += 1,
            JavaSyntaxKind::RBrack => bracket = bracket.saturating_sub(1),
            JavaSyntaxKind::Comma if paren == 0 && bracket == 0 => {
                if index > start {
                    parts.push(&tokens[start..index]);
                }
                start = index + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

fn for_each_var_name(stmt: &JavaSyntaxNode) -> LowerResult<Ustr> {
    last_ident_before(stmt, JavaSyntaxKind::Colon)
}

fn for_each_iterable_tokens(stmt: &JavaSyntaxNode) -> Vec<ExprToken> {
    let mut seen_colon = false;
    let mut paren_depth = 0usize;
    let mut tokens = Vec::new();

    for token in stmt
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
    {
        if !seen_colon {
            seen_colon = token.kind() == JavaSyntaxKind::Colon;
            continue;
        }

        match token.kind() {
            JavaSyntaxKind::LParen => {
                paren_depth += 1;
                tokens.push(ExprToken::from(token));
            }
            JavaSyntaxKind::RParen if paren_depth == 0 => break,
            JavaSyntaxKind::RParen => {
                paren_depth = paren_depth.saturating_sub(1);
                tokens.push(ExprToken::from(token));
            }
            JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment => {}
            _ => tokens.push(ExprToken::from(token)),
        }
    }

    tokens
}

fn catch_var_name(clause: &JavaSyntaxNode) -> LowerResult<Ustr> {
    // Parentheses inside a parameter annotation belong to the modifier list.
    clause.children_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| token.kind() == JavaSyntaxKind::Ident)
        .map(|token| Ustr::from(token.text()))
        .ok_or(LowerError::MissingMethodName)
}

fn resource_var_name(resource: &JavaSyntaxNode) -> LowerResult<Ustr> {
    last_ident_before(resource, JavaSyntaxKind::Eq)
}

fn last_ident_before(node: &JavaSyntaxNode, stop: JavaSyntaxKind) -> LowerResult<Ustr> {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .take_while(|token| token.kind() != stop)
        .filter(|token| token.kind() == JavaSyntaxKind::Ident)
        .last()
        .map(|token| Ustr::from(token.text()))
        .ok_or(LowerError::MissingMethodName)
}

fn has_token(node: &JavaSyntaxNode, kind: JavaSyntaxKind) -> bool {
    node.children_with_tokens()
        .filter_map(|element| element.into_token())
        .any(|token| token.kind() == kind)
}

fn optional_label(node: &JavaSyntaxNode) -> Option<Ustr> {
    node.children_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| token.kind() == JavaSyntaxKind::Ident)
        .map(|token| Ustr::from(token.text()))
}
