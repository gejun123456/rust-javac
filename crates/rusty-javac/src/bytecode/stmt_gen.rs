use crate::bytecode::codegen::{CleanupMonitor, CleanupResource, CleanupScope, CodegenCtx};
use crate::bytecode::local_var::{load_opcode, store_opcode};
use crate::classfile::Label;
use crate::classfile::MethodWriter;
use crate::hir::*;
use crate::ty::Ty;
use rust_asm::opcodes;

pub fn gen_stmt(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, stmt_id: StmtId) {
    emit_line_number(mw, body, stmt_id);
    let stmt = &body.stmts[stmt_id];
    match stmt {
        Stmt::Return(Some(expr_id)) => {
            let return_ty = ctx.return_ty.clone();
            crate::bytecode::expr_gen::gen_expr_as(mw, ctx, body, *expr_id, &return_ty);
            let mut value = *expr_id;
            while let Expr::Parens(inner) | Expr::Cast { expr: inner, .. } = body.exprs[value] { value = inner; }
            let conditional = matches!(body.exprs[value], Expr::Ternary { .. });
            if conditional { emit_line_number(mw, body, stmt_id); }
            if ctx.cleanup_scopes.is_empty() {
                mw.visit_insn(return_opcode(&return_ty));
                return;
            }
            let slot = ctx.alloc_temp(&return_ty);
            mw.visit_var_insn(store_opcode(&return_ty), slot);
            if !emit_abrupt_cleanups(mw, ctx, body) {
                if conditional { emit_line_number(mw, body, stmt_id); }
                mw.visit_var_insn(load_opcode(&return_ty), slot);
                mw.visit_insn(return_opcode(&return_ty));
            }
        }
        Stmt::Return(None) => {
            if !emit_cleanups_to_depth(mw, ctx, body, 0) {
                mw.visit_insn(opcodes::RETURN);
            }
        }
        Stmt::Yield(expr_id) => {
            if let Some(target) = ctx.yield_targets.last().cloned() {
                if let Some((yes, no)) = target.branches {
                    if let Some(crate::hir::constant::ConstantValue::Boolean(value)) =
                        crate::bytecode::expr_gen::constant_expr(ctx, body, *expr_id) {
                        if !emit_cleanups_to_depth(mw, ctx, body, target.control.cleanup_depth) {
                            mw.visit_jump_insn(opcodes::GOTO, if value { yes } else { no });
                        }
                        return;
                    }
                    let false_path = Label::new();
                    crate::bytecode::expr_gen::branch::emit_jump_if_false(mw, ctx, body, *expr_id, false_path);
                    if !emit_cleanups_to_depth(mw, ctx, body, target.control.cleanup_depth) {
                        mw.visit_jump_insn(opcodes::GOTO, yes);
                    }
                    mw.visit_label(false_path);
                    if !emit_cleanups_to_depth(mw, ctx, body, target.control.cleanup_depth) {
                        mw.visit_jump_insn(opcodes::GOTO, no);
                    }
                    return;
                }
                crate::bytecode::expr_gen::gen_expr_as(mw, ctx, body, *expr_id, &target.ty);
                mw.visit_var_insn(store_opcode(&target.ty), target.slot);
                if !emit_cleanups_to_depth(mw, ctx, body, target.control.cleanup_depth) {
                    mw.visit_jump_insn(opcodes::GOTO, target.control.label);
                }
            }
        }
        Stmt::Expr(expr_id) => {
            crate::bytecode::expr_gen::gen_expr_for_effect(mw, ctx, body, *expr_id);
        }
        Stmt::Empty => {}
        Stmt::LocalClass { name, .. } => ctx.writer.record_local_type(name.as_str()),
        Stmt::Block(block) => {
            let next_local = ctx.next_local;
            let locals = ctx.locals.clone();
            let types = ctx.local_types.clone();
            let constants = ctx.local_constants.clone();
            emit_block(mw, ctx, body, block);
            ctx.locals = locals;
            ctx.local_types = types;
            ctx.local_constants = constants;
            if !ctx.writer.local_variable_debug() { ctx.next_local = next_local; }
        }
        Stmt::LocalVar(var) => {
            let constant = if var.is_final {
                var.initializer
                    .and_then(|init| crate::bytecode::expr_gen::constant_expr(ctx, body, init))
                    .and_then(|v| v.cast(&var.ty))
            } else {
                None
            };
            let slot = ctx.alloc_local(var.name, var.ty.clone());
            if let Some(value) = constant {
                ctx.local_constants.insert(var.name, value);
            }
            mw.visit_local_variable(var.name.as_str(), &var.ty.erasure().descriptor(), slot);
            if let Some(init) = &var.initializer {
                crate::bytecode::expr_gen::gen_expr_as(mw, ctx, body, *init, &var.ty);
                let store_op = crate::bytecode::local_var::store_opcode(&var.ty);
                mw.visit_var_insn(store_op, slot);
            }
        }
        Stmt::If { condition, then_branch, else_branch } => {
            emit_if_stmt(mw, ctx, body, stmt_id, *condition, *then_branch, *else_branch);
        }
        Stmt::While {
            condition,
            body: loop_body,
        } => {
            emit_while_stmt(mw, ctx, body, *condition, *loop_body, None);
        }
        Stmt::Do {
            body: loop_body,
            condition,
        } => {
            emit_do_stmt(mw, ctx, body, *loop_body, *condition, None);
        }
        Stmt::For {
            init,
            condition,
            update,
            body: loop_body,
        } => {
            emit_for_stmt(mw, ctx, body, *init, *condition, update, *loop_body, None);
        }
        Stmt::ForEach {
            var_type,
            var_name,
            iterable,
            body: loop_body,
        } => {
            emit_array_for_each(
                mw,
                ctx,
                body,
                ArrayForEach {
                    var_type,
                    var_name: *var_name,
                    iterable: *iterable,
                    loop_body: *loop_body,
                    label: None,
                },
            );
        }
        Stmt::Throw(expr_id) => {
            crate::bytecode::expr_gen::gen_expr(mw, ctx, body, *expr_id);
            mw.visit_insn(opcodes::ATHROW);
        }
        Stmt::Break(label) => {
            if let Some(target) = ctx.find_break_target(*label) {
                if !emit_cleanups_to_depth(mw, ctx, body, target.cleanup_depth) {
                    mw.visit_jump_insn(opcodes::GOTO, target.label);
                }
            }
        }
        Stmt::Continue(label) => {
            if let Some(target) = ctx.find_continue_target(*label) {
                if !emit_cleanups_to_depth(mw, ctx, body, target.cleanup_depth) {
                    mw.visit_jump_insn(opcodes::GOTO, target.label);
                }
            }
        }
        Stmt::Labeled { label, body: stmt } => emit_labeled_stmt(mw, ctx, body, *label, *stmt),
        Stmt::Switch { selector, cases } => {
            crate::bytecode::expr_gen::switch::emit_switch_stmt(mw, ctx, body, *selector, cases);
        }
        Stmt::Try(try_stmt) => emit_try_stmt(mw, ctx, body, try_stmt),
        Stmt::Synchronized(lock, block) => emit_synchronized(mw, ctx, body, *lock, block),
        Stmt::Assert { condition, message } => {
            emit_assert_stmt(mw, ctx, body, *condition, *message)
        }
    }
}

#[inline(never)]
fn emit_if_stmt(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    stmt: StmtId,
    condition: ExprId,
    then_branch: StmtId,
    else_branch: Option<StmtId>,
) {
    let known = match crate::bytecode::expr_gen::constant_expr(ctx, body, condition) {
        Some(crate::hir::constant::ConstantValue::Boolean(value)) => Some(value),
        _ => None,
    };
    ctx.condition_constants.insert((body as *const Body as usize, condition), known);
    if let Some(value) = known {
        if value { gen_stmt(mw, ctx, body, then_branch); }
        else if let Some(branch) = else_branch { gen_stmt(mw, ctx, body, branch); }
        return;
    }

    let saved_locals = ctx.locals.clone();
    let saved_types = ctx.local_types.clone();
    let saved_constants = ctx.local_constants.clone();
    let else_label = Label::new();
    let end_label = Label::new();
    let then_exits = stmt_definitely_exits(ctx, body, then_branch);
    crate::bytecode::expr_gen::branch::emit_jump_if_false(mw, ctx, body, condition, else_label);
    let condition_locals = ctx.locals.clone();
    let condition_types = ctx.local_types.clone();
    let condition_constants = ctx.local_constants.clone();
    let escaping = crate::hir::pattern::after_statement(body, stmt).into_iter()
        .filter_map(|(name, ty)| condition_locals.get(&name).copied().map(|slot| (name, slot, ty)))
        .collect::<Vec<_>>();
    gen_stmt(mw, ctx, body, then_branch);
    if !then_exits { mw.visit_jump_insn(opcodes::GOTO, end_label); }
    ctx.locals = condition_locals;
    ctx.local_types = condition_types;
    ctx.local_constants = condition_constants;
    mw.visit_label(else_label);
    if let Some(branch) = else_branch { gen_stmt(mw, ctx, body, branch); }
    if !then_exits { mw.visit_label(end_label); }
    ctx.locals = saved_locals;
    ctx.local_types = saved_types;
    ctx.local_constants = saved_constants;
    for (name, slot, ty) in escaping {
        ctx.locals.insert(name, slot);
        ctx.local_types.insert(name, ty);
    }
}

fn emit_assert_stmt(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    condition: ExprId,
    message: Option<ExprId>,
) {
    let end_label = Label::new();
    let owner = ctx.bridges.as_ref().map(|bridges|
        bridges.borrow_mut().assertions_owner(&ctx.catalog, ctx.class_name.as_str()))
        .unwrap_or_else(|| ctx.class_name.to_string());
    mw.visit_field_insn(
        opcodes::GETSTATIC,
        &owner,
        "$assertionsDisabled",
        "Z",
    );
    mw.visit_jump_insn(opcodes::IFNE, end_label);
    crate::bytecode::expr_gen::branch::emit_jump_if_true(mw, ctx, body, condition, end_label);
    mw.visit_type_insn(opcodes::NEW, "java/lang/AssertionError");
    mw.visit_insn(opcodes::DUP);
    match message {
        Some(message) => {
            crate::bytecode::expr_gen::gen_expr(mw, ctx, body, message);
            crate::bytecode::expr_gen::coerce(
                mw,
                &crate::bytecode::expr_gen::expr_ty(ctx, body, message),
                &Ty::object(),
            );
            mw.visit_method_insn(
                opcodes::INVOKESPECIAL,
                "java/lang/AssertionError",
                "<init>",
                "(Ljava/lang/Object;)V",
                false,
            );
        }
        None => {
            mw.visit_method_insn(
                opcodes::INVOKESPECIAL,
                "java/lang/AssertionError",
                "<init>",
                "()V",
                false,
            );
        }
    }
    mw.visit_insn(opcodes::ATHROW);
    mw.visit_label(end_label);
}

fn emit_labeled_stmt(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    label: ustr::Ustr,
    stmt_id: StmtId,
) {
    match &body.stmts[stmt_id] {
        Stmt::While {
            condition,
            body: loop_body,
        } => emit_while_stmt(mw, ctx, body, *condition, *loop_body, Some(label)),
        Stmt::Do {
            body: loop_body,
            condition,
        } => emit_do_stmt(mw, ctx, body, *loop_body, *condition, Some(label)),
        Stmt::For {
            init,
            condition,
            update,
            body: loop_body,
        } => emit_for_stmt(
            mw,
            ctx,
            body,
            *init,
            *condition,
            update,
            *loop_body,
            Some(label),
        ),
        Stmt::ForEach {
            var_type,
            var_name,
            iterable,
            body: loop_body,
        } => emit_array_for_each(
            mw,
            ctx,
            body,
            ArrayForEach {
                var_type,
                var_name: *var_name,
                iterable: *iterable,
                loop_body: *loop_body,
                label: Some(label),
            },
        ),
        _ => {
            let end_label = Label::new();
            let target = ctx.control_target(end_label);
            ctx.labeled_break_labels.push((label, target));
            gen_stmt(mw, ctx, body, stmt_id);
            ctx.labeled_break_labels.pop();
            mw.visit_label(end_label);
        }
    }
}

fn emit_while_stmt(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    condition: ExprId,
    loop_body: StmtId,
    label: Option<ustr::Ustr>,
) {
    if is_true_literal(body, condition) && stmt_is_plain_break(body, loop_body) {
        return;
    }

    let start_label = Label::new();
    let end_label = Label::new();
    let saved_locals = ctx.locals.clone();
    let saved_types = ctx.local_types.clone();
    let saved_constants = ctx.local_constants.clone();
    mw.visit_label(start_label);
    crate::bytecode::expr_gen::branch::emit_jump_if_false(mw, ctx, body, condition, end_label);
    let escaping = crate::hir::pattern::condition(body, condition).1.into_iter()
        .filter_map(|(name, ty)| ctx.locals.get(&name).copied().map(|slot| (name, slot, ty)))
        .collect::<Vec<_>>();
    push_loop_labels(ctx, label, end_label, start_label);
    gen_stmt(mw, ctx, body, loop_body);
    pop_loop_labels(ctx, label);
    if !stmt_definitely_exits(ctx, body, loop_body) {
        mw.visit_jump_insn(opcodes::GOTO, start_label);
    }
    mw.visit_label(end_label);
    ctx.locals = saved_locals;
    ctx.local_types = saved_types;
    ctx.local_constants = saved_constants;
    for (name, slot, ty) in escaping {
        ctx.locals.insert(name, slot);
        ctx.local_types.insert(name, ty);
    }
}

fn emit_do_stmt(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    loop_body: StmtId,
    condition: ExprId,
    label: Option<ustr::Ustr>,
) {
    if is_false_literal(body, condition) && stmt_is_plain_continue(body, loop_body) {
        return;
    }

    let start_label = Label::new();
    let continue_label = Label::new();
    let end_label = Label::new();
    mw.visit_label(start_label);
    push_loop_labels(ctx, label, end_label, continue_label);
    gen_stmt(mw, ctx, body, loop_body);
    pop_loop_labels(ctx, label);
    mw.visit_label(continue_label);
    if !stmt_definitely_exits(ctx, body, loop_body) || stmt_has_continue(body, loop_body) {
        crate::bytecode::expr_gen::branch::emit_jump_if_true(mw, ctx, body, condition, start_label);
    }
    mw.visit_label(end_label);
}

fn expr_is_definitely_false(body: &Body, expr_id: ExprId) -> bool {
    match &body.exprs[expr_id] {
        Expr::BoolLiteral(false) => true,
        Expr::Parens(inner) => expr_is_definitely_false(body, *inner),
        Expr::Unary {
            op: UnaryOp::Not,
            operand,
        } => matches!(body.exprs[*operand], Expr::BoolLiteral(true)),
        Expr::Binary {
            op: BinaryOp::AndAnd,
            left,
            right,
        } => expr_is_definitely_false(body, *left) || expr_is_definitely_false(body, *right),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_for_stmt(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    init: Option<StmtId>,
    condition: Option<ExprId>,
    update: &[ExprId],
    loop_body: StmtId,
    label: Option<ustr::Ustr>,
) {
    let saved_locals = ctx.locals.clone();
    let saved_types = ctx.local_types.clone();
    let saved_constants = ctx.local_constants.clone();
    if let Some(init) = init {
        if let Stmt::Block(block) = &body.stmts[init] {
            emit_block(mw, ctx, body, block);
        } else {
            gen_stmt(mw, ctx, body, init);
        }
    }
    if let Some(cond) = condition
        && expr_is_definitely_false(body, cond)
        && !stmt_has_continue(body, loop_body)
    {
        let end_label = Label::new();
        crate::bytecode::expr_gen::branch::emit_jump_if_false(mw, ctx, body, cond, end_label);
        mw.visit_label(end_label);
        ctx.locals = saved_locals;
        ctx.local_types = saved_types;
        ctx.local_constants = saved_constants;
        return;
    }
    let start_label = Label::new();
    let continue_label = Label::new();
    let end_label = Label::new();
    mw.visit_label(start_label);
    if let Some(condition) = condition {
        crate::bytecode::expr_gen::branch::emit_jump_if_false(mw, ctx, body, condition, end_label);
    }
    let escaping_patterns = condition.map(|condition| crate::hir::pattern::condition(body, condition).1)
        .unwrap_or_default().into_iter().filter_map(|(name, ty)| ctx.locals.get(&name).copied().map(|slot| (name, slot, ty)))
        .collect::<Vec<_>>();
    push_loop_labels(ctx, label, end_label, continue_label);
    gen_stmt(mw, ctx, body, loop_body);
    pop_loop_labels(ctx, label);
    mw.visit_label(continue_label);
    if !stmt_definitely_exits(ctx, body, loop_body) || stmt_has_continue(body, loop_body) {
        for update in update {
            crate::bytecode::expr_gen::gen_expr_for_effect(mw, ctx, body, *update);
        }
        mw.visit_jump_insn(opcodes::GOTO, start_label);
    }
    mw.visit_label(end_label);
    ctx.locals = saved_locals;
    ctx.local_types = saved_types;
    ctx.local_constants = saved_constants;
    for (name, slot, ty) in escaping_patterns {
        ctx.locals.insert(name, slot); ctx.local_types.insert(name, ty);
    }
}

fn push_loop_labels(
    ctx: &mut CodegenCtx,
    label: Option<ustr::Ustr>,
    break_label: Label,
    continue_label: Label,
) {
    let break_target = ctx.control_target(break_label);
    let continue_target = ctx.control_target(continue_label);
    ctx.continue_labels.push(continue_target);
    ctx.break_labels.push(break_target);
    if let Some(label) = label {
        ctx.push_labeled_loop(label, break_target, continue_target);
    }
}

fn pop_loop_labels(ctx: &mut CodegenCtx, label: Option<ustr::Ustr>) {
    if label.is_some() {
        ctx.pop_labeled_loop();
    }
    ctx.break_labels.pop();
    ctx.continue_labels.pop();
}

struct ArrayForEach<'a> {
    var_type: &'a Ty,
    var_name: ustr::Ustr,
    iterable: ExprId,
    loop_body: StmtId,
    label: Option<ustr::Ustr>,
}

fn iterable_element_type(ctx: &CodegenCtx, iterable_ty: &Ty) -> Option<Ty> {
    let mut current = iterable_ty.clone();
    while let Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) = current {
        current = bounds.into_iter().next()?;
    }
    if let Ty::Wildcard(Some(bound)) = current {
        current = *bound;
    }
    let (owner, args) = match current {
        Ty::Applied(owner, args) => (owner, args),
        Ty::Class(owner) => (owner, Vec::new()),
        _ => return None,
    };
    let candidate = if let Some(Ty::Applied(_, iter_args)) = ctx
        .catalog
        .resolve_supertype_application(owner.as_str(), &args, "java/lang/Iterable")
    {
        iter_args.into_iter().next()
    } else if owner.as_str() == "java/lang/Iterable" {
        args.into_iter().next()
    } else if let Some(iter_m) =
        ctx.catalog
            .resolve_instance_method(&Ty::Applied(owner, args), "iterator", &[])
        && let Ty::Applied(_, iter_args) = iter_m.return_ty
    {
        iter_args.into_iter().next()
    } else {
        None
    }?;
    Some(match candidate {
        Ty::Wildcard(Some(bound)) => *bound,
        other => other,
    })
}

fn emit_array_for_each(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    for_each: ArrayForEach<'_>,
) {
    let locals = ctx.locals.clone();
    let types = ctx.local_types.clone();
    let constants = ctx.local_constants.clone();
    emit_for_each_body(mw, ctx, body, for_each);
    ctx.locals = locals;
    ctx.local_types = types;
    ctx.local_constants = constants;
}

fn emit_for_each_body(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    for_each: ArrayForEach<'_>,
) {
    let ArrayForEach {
        var_type,
        var_name,
        iterable,
        loop_body,
        label,
    } = for_each;
    let array_ty = crate::bytecode::expr_gen::expr_ty(ctx, body, iterable);
    if !matches!(array_ty.erasure(), Ty::Array(_)) {
        let iterator_slot = ctx.alloc_temp(&Ty::class("java/util/Iterator"));
        crate::bytecode::expr_gen::gen_expr(mw, ctx, body, iterable);
        mw.visit_method_insn(
            opcodes::INVOKEINTERFACE,
            "java/lang/Iterable",
            "iterator",
            "()Ljava/util/Iterator;",
            true,
        );
        mw.visit_var_insn(opcodes::ASTORE, iterator_slot);
        let var_slot = ctx.alloc_local(var_name, var_type.clone());
        let start = Label::new();
        let end = Label::new();
        mw.visit_label(start);
        mw.visit_var_insn(opcodes::ALOAD, iterator_slot);
        mw.visit_method_insn(
            opcodes::INVOKEINTERFACE,
            "java/util/Iterator",
            "hasNext",
            "()Z",
            true,
        );
        mw.visit_jump_insn(opcodes::IFEQ, end);
        mw.visit_var_insn(opcodes::ALOAD, iterator_slot);
        mw.visit_method_insn(
            opcodes::INVOKEINTERFACE,
            "java/util/Iterator",
            "next",
            "()Ljava/lang/Object;",
            true,
        );
        let elem_ty = iterable_element_type(ctx, &array_ty);
        if var_type.is_primitive()
            && let Some(elem_ty) = elem_ty
        {
            let erased = elem_ty.erasure();
            if erased.internal_name() != "java/lang/Object"
                && matches!(erased, Ty::Class(_) | Ty::Array(_))
            {
                crate::bytecode::expr_gen::cast(mw, &Ty::object(), &erased);
            }
            crate::bytecode::expr_gen::coerce(mw, &elem_ty, var_type);
        } else if let Some(boxed) = crate::ty::check::boxing_type(var_type) {
            crate::bytecode::expr_gen::cast(mw, &Ty::object(), &boxed);
            crate::bytecode::expr_gen::coerce(mw, &boxed, var_type);
        } else {
            crate::bytecode::expr_gen::cast(mw, &Ty::object(), var_type);
        }
        mw.visit_var_insn(store_opcode(var_type), var_slot);
        push_loop_labels(ctx, label, end, start);
        gen_stmt(mw, ctx, body, loop_body);
        pop_loop_labels(ctx, label);
        if !stmt_definitely_exits(ctx, body, loop_body) {
            mw.visit_jump_insn(opcodes::GOTO, start);
        }
        mw.visit_label(end);
        return;
    }
    let element_ty = match array_ty.erasure() {
        Ty::Array(element) => *element,
        _ => var_type.clone(),
    };
    let array_slot = ctx.alloc_temp(&array_ty);
    let index_slot = ctx.alloc_temp(&Ty::Int);

    crate::bytecode::expr_gen::gen_expr(mw, ctx, body, iterable);
    mw.visit_var_insn(store_opcode(&array_ty), array_slot);
    let var_slot = ctx.alloc_local(var_name, var_type.clone());
    mw.visit_insn(opcodes::ICONST_0);
    mw.visit_var_insn(opcodes::ISTORE, index_slot);
    mw.visit_local_variable(
        var_name.as_str(),
        &var_type.erasure().descriptor(),
        var_slot,
    );

    let start_label = Label::new();
    let continue_label = Label::new();
    let end_label = Label::new();
    mw.visit_label(start_label);
    mw.visit_var_insn(opcodes::ILOAD, index_slot);
    mw.visit_var_insn(load_opcode(&array_ty), array_slot);
    mw.visit_insn(opcodes::ARRAYLENGTH);
    mw.visit_jump_insn(opcodes::IF_ICMPGE, end_label);

    mw.visit_var_insn(load_opcode(&array_ty), array_slot);
    mw.visit_var_insn(opcodes::ILOAD, index_slot);
    mw.visit_insn(crate::bytecode::expr_gen::array_load_opcode(&element_ty));
    crate::bytecode::expr_gen::coerce(mw, &element_ty, var_type);
    mw.visit_var_insn(store_opcode(var_type), var_slot);

    push_loop_labels(ctx, label, end_label, continue_label);
    gen_stmt(mw, ctx, body, loop_body);
    pop_loop_labels(ctx, label);

    mw.visit_label(continue_label);
    if !stmt_definitely_exits(ctx, body, loop_body) || stmt_has_continue(body, loop_body) {
        mw.visit_iinc_insn(index_slot, 1);
        mw.visit_jump_insn(opcodes::GOTO, start_label);
    }
    mw.visit_label(end_label);
}

fn start_monitor_region(mw: &mut MethodWriter, monitor: &CleanupMonitor) {
    let start = Label::new();
    mw.visit_label(start);
    // Each protected interval must contain an instruction, even for an empty
    // block or a duplicated cleanup followed by an abrupt control transfer.
    mw.visit_insn(opcodes::NOP);
    monitor.regions.borrow_mut().start = Some(start);
}

fn end_monitor_region(mw: &mut MethodWriter, monitor: &CleanupMonitor) {
    let mut regions = monitor.regions.borrow_mut();
    if let Some(start) = regions.start.take() {
        let end = Label::new();
        mw.visit_label(end);
        regions.ranges.push((start, end));
    }
}

fn release_monitor(mw: &mut MethodWriter, monitor: &CleanupMonitor) {
    mw.visit_var_insn(opcodes::ALOAD, monitor.slot);
    mw.visit_insn(opcodes::MONITOREXIT);
}

fn emit_synchronized(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, lock: ExprId, block: &Block) {
    let next_local = ctx.next_local;
    let locals = ctx.locals.clone();
    let types = ctx.local_types.clone();
    let constants = ctx.local_constants.clone();
    let monitor = CleanupMonitor {
        slot: ctx.alloc_temp(&Ty::object()),
        regions: Default::default(),
    };
    crate::bytecode::expr_gen::gen_expr(mw, ctx, body, lock);
    mw.visit_insn(opcodes::DUP);
    mw.visit_var_insn(opcodes::ASTORE, monitor.slot);
    mw.visit_insn(opcodes::MONITORENTER);
    start_monitor_region(mw, &monitor);
    ctx.cleanup_scopes.push(CleanupScope {
        resources: Vec::new(), finally: None, monitor: Some(monitor.clone()),
    });
    emit_block(mw, ctx, body, block);
    ctx.cleanup_scopes.pop();
    end_monitor_region(mw, &monitor);
    let after = Label::new();
    if !block_definitely_exits(ctx, body, block) {
        release_monitor(mw, &monitor);
        mw.visit_jump_insn(opcodes::GOTO, after);
    }
    let handler = Label::new();
    for (start, end) in &monitor.regions.borrow().ranges {
        mw.visit_try_catch_block(*start, *end, handler, None);
    }
    mw.visit_label(handler);
    let thrown = ctx.alloc_temp(&Ty::class("java/lang/Throwable"));
    mw.visit_var_insn(opcodes::ASTORE, thrown);
    release_monitor(mw, &monitor);
    mw.visit_var_insn(opcodes::ALOAD, thrown);
    mw.visit_insn(opcodes::ATHROW);
    mw.visit_label(after);
    ctx.locals = locals;
    ctx.local_types = types;
    ctx.local_constants = constants;
    if !ctx.writer.local_variable_debug() { ctx.next_local = next_local; }
}

fn emit_try_stmt(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, try_stmt: &TryStmt) {
    let next_local = ctx.next_local;
    let locals = ctx.locals.clone();
    let types = ctx.local_types.clone();
    let constants = ctx.local_constants.clone();
    emit_try_scoped(mw, ctx, body, try_stmt);
    // Handlers, resources and duplicated finally code are all emitted before
    // these slots are released. Nothing in a completed try scope stays live.
    // Debug tables currently give names method-wide ranges. Keep their slots
    // distinct so a later local cannot acquire an earlier variable's name.
    if !ctx.writer.local_variable_debug() { ctx.next_local = next_local; }
    ctx.locals = locals;
    ctx.local_types = types;
    ctx.local_constants = constants;
}

fn structurally_empty_block(body: &Body, block: &Block) -> bool {
    let mut pending = block.stmts.clone();
    while let Some(statement) = pending.pop() {
        match &body.stmts[statement] {
            Stmt::Empty => {}
            Stmt::Block(block) => pending.extend(block.stmts.iter().copied()),
            Stmt::Try(inner) if inner.resources.is_empty() => {
                // Catches are unreachable when the protected body emits no
                // instructions. Still inspect its finally block for effects.
                pending.extend(inner.body.stmts.iter().copied());
                if let Some(finally) = &inner.finally {
                    pending.extend(finally.stmts.iter().copied());
                }
            }
            _ => return false,
        }
    }
    true
}

fn emit_try_scoped(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, try_stmt: &TryStmt) {
    // An empty protected body cannot throw. A second copy of finally for a
    // synthetic handler duplicates nested empty try/finally exponentially.
    if try_stmt.resources.is_empty() && structurally_empty_block(body, &try_stmt.body) {
        if let Some(finally) = &try_stmt.finally { emit_block(mw, ctx, body, finally); }
        return;
    }
    if !try_stmt.resources.is_empty() && try_stmt.catches.is_empty() && try_stmt.finally.is_none() {
        emit_try_with_resources_only(mw, ctx, body, try_stmt);
        return;
    }

    // Resource management is nested inside explicit catch/finally handlers.
    // This keeps initializer/close exceptions within the outer Java try.
    let resources = Vec::new();
    let start_label = Label::new();
    let end_label = Label::new();
    let after_label = Label::new();
    let catch_labels = try_stmt
        .catches
        .iter()
        .map(|_| Label::new())
        .collect::<Vec<_>>();
    let needs_cleanup = try_stmt.finally.is_some() || !resources.is_empty();
    let finally_handler = needs_cleanup.then(Label::new);
    let cleanup_scope = needs_cleanup.then(|| CleanupScope {
        resources: resources.clone(),
        finally: try_stmt.finally.clone(),
        monitor: None,
    });

    mw.visit_label(start_label);
    if let Some(scope) = cleanup_scope.clone() {
        ctx.cleanup_scopes.push(scope);
    }
    if try_stmt.resources.is_empty() {
        emit_block(mw, ctx, body, &try_stmt.body);
    } else {
        emit_try_with_resources_only(mw, ctx, body, try_stmt);
    }
    if cleanup_scope.is_some() {
        ctx.cleanup_scopes.pop();
    }
    let finally_exits = try_stmt
        .finally
        .as_ref()
        .is_some_and(|fin| block_definitely_exits(ctx, body, fin));
    mw.visit_label(end_label);
    if !block_definitely_exits(ctx, body, &try_stmt.body) {
        emit_cleanup(mw, ctx, body, &resources, try_stmt.finally.as_ref());
        if !finally_exits {
            mw.visit_jump_insn(opcodes::GOTO, after_label);
        }
    }

    // Emit the catch/finally entries for this protected region only after the
    // body has been generated. Nested try statements lowered during body
    // generation register their own handlers first, so the exception table
    // keeps inner (more specific) handlers ahead of outer ones.
    for (catch, label) in try_stmt.catches.iter().zip(&catch_labels) {
        if catch.caught_types.is_empty() {
            mw.visit_try_catch_block(
                start_label,
                end_label,
                *label,
                Some(&catch.exception_type.internal_name()),
            );
        } else {
            for ty in &catch.caught_types {
                mw.visit_try_catch_block(start_label, end_label, *label, Some(&ty.internal_name()));
            }
        }
    }
    if let Some(handler) = finally_handler {
        mw.visit_try_catch_block(start_label, end_label, handler, None);
    }

    for (catch, label) in try_stmt.catches.iter().zip(catch_labels) {
        let catch_end = Label::new();

        mw.visit_label(label);
        let slot = ctx.alloc_local(catch.var_name, catch.exception_type.clone());
        mw.visit_local_variable(
            catch.var_name.as_str(),
            &catch.exception_type.erasure().descriptor(),
            slot,
        );
        mw.visit_var_insn(opcodes::ASTORE, slot);
        if let Some(scope) = cleanup_scope.clone() {
            ctx.cleanup_scopes.push(scope);
        }
        emit_block(mw, ctx, body, &catch.body);
        if cleanup_scope.is_some() {
            ctx.cleanup_scopes.pop();
        }
        mw.visit_label(catch_end);
        // Register the finally handler for this catch body after nested try
        // statements inside it have already registered their own handlers.
        if let Some(handler) = finally_handler {
            mw.visit_try_catch_block(label, catch_end, handler, None);
        }
        if !block_definitely_exits(ctx, body, &catch.body) {
            emit_cleanup(mw, ctx, body, &resources, try_stmt.finally.as_ref());
            if !finally_exits {
                mw.visit_jump_insn(opcodes::GOTO, after_label);
            }
        }
    }

    if let Some(handler) = finally_handler {
        mw.visit_label(handler);
        let throwable = Ty::Class(ustr::Ustr::from("java/lang/Throwable"));
        let slot = ctx.alloc_temp(&throwable);
        mw.visit_var_insn(opcodes::ASTORE, slot);
        emit_cleanup(mw, ctx, body, &resources, try_stmt.finally.as_ref());
        if !finally_exits {
            mw.visit_var_insn(opcodes::ALOAD, slot);
            mw.visit_insn(opcodes::ATHROW);
        }
    }

    mw.visit_label(after_label);
}

fn emit_try_with_resources_only(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    try_stmt: &TryStmt,
) {
    emit_resource_region(mw, ctx, body, &try_stmt.resources, &try_stmt.body);
}

fn emit_resource_region(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    remaining: &[TryResource],
    block: &Block,
) {
    let Some((first, rest)) = remaining.split_first() else {
        emit_block(mw, ctx, body, block);
        return;
    };
    let resources = emit_try_resources(mw, ctx, body, std::slice::from_ref(first));
    let start = Label::new();
    let end = Label::new();
    let handler = Label::new();
    let after = Label::new();
    mw.visit_label(start);
    mw.visit_insn(opcodes::NOP);
    ctx.cleanup_scopes.push(CleanupScope {
        resources: resources.clone(),
        finally: None,
        monitor: None,
    });
    emit_resource_region(mw, ctx, body, rest, block);
    ctx.cleanup_scopes.pop();
    mw.visit_label(end);
    if !block_definitely_exits(ctx, body, block) {
        emit_resource_closes(mw, &resources);
        mw.visit_jump_insn(opcodes::GOTO, after);
    }
    mw.visit_label(handler);
    let primary = ctx.alloc_temp(&Ty::class("java/lang/Throwable"));
    mw.visit_var_insn(opcodes::ASTORE, primary);
    emit_resource_closes_suppressed(mw, ctx, &resources, primary);
    mw.visit_var_insn(opcodes::ALOAD, primary);
    mw.visit_insn(opcodes::ATHROW);
    mw.visit_label(after);
    mw.visit_try_catch_block(start, end, handler, Some("java/lang/Throwable"));
}

fn emit_try_resources(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    resources: &[TryResource],
) -> Vec<CleanupResource> {
    resources
        .iter()
        .map(|resource| {
            let slot = ctx.alloc_local(resource.name, resource.ty.clone());
            mw.visit_local_variable(
                resource.name.as_str(),
                &resource.ty.erasure().descriptor(),
                slot,
            );
            if let Some(initializer) = resource.initializer {
                crate::bytecode::expr_gen::gen_expr_as(mw, ctx, body, initializer, &resource.ty);
                mw.visit_var_insn(store_opcode(&resource.ty), slot);
            } else {
                crate::bytecode::expr_gen::push_default_value(mw, &resource.ty);
                mw.visit_var_insn(store_opcode(&resource.ty), slot);
            }
            let closed_slot = ctx.alloc_temp(&Ty::Boolean);
            mw.visit_insn(opcodes::ICONST_0);
            mw.visit_var_insn(opcodes::ISTORE, closed_slot);
            CleanupResource {
                ty: resource.ty.clone(),
                slot,
                closed_slot,
                is_interface: ctx.catalog.is_interface(&resource.ty.internal_name()),
            }
        })
        .collect()
}

fn emit_cleanup(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    resources: &[CleanupResource],
    finally: Option<&Block>,
) {
    emit_resource_closes(mw, resources);
    if let Some(finally) = finally {
        emit_block(mw, ctx, body, finally);
    }
}

fn emit_resource_closes(mw: &mut MethodWriter, resources: &[CleanupResource]) {
    for resource in resources.iter().rev() {
        emit_resource_close_if_present(mw, resource);
    }
}

fn emit_resource_closes_suppressed(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    resources: &[CleanupResource],
    primary_slot: u16,
) {
    let throwable = Ty::Class(ustr::Ustr::from("java/lang/Throwable"));
    for resource in resources.iter().rev() {
        let close_start = Label::new();
        let close_end = Label::new();
        let close_handler = Label::new();
        let next_resource = Label::new();

        mw.visit_try_catch_block(
            close_start,
            close_end,
            close_handler,
            Some("java/lang/Throwable"),
        );

        mw.visit_label(close_start);
        emit_resource_close_if_present(mw, resource);
        mw.visit_label(close_end);
        mw.visit_jump_insn(opcodes::GOTO, next_resource);

        mw.visit_label(close_handler);
        let suppressed_slot = ctx.alloc_temp(&throwable);
        mw.visit_var_insn(opcodes::ASTORE, suppressed_slot);
        mw.visit_var_insn(opcodes::ALOAD, primary_slot);
        mw.visit_var_insn(opcodes::ALOAD, suppressed_slot);
        mw.visit_method_insn(
            opcodes::INVOKEVIRTUAL,
            "java/lang/Throwable",
            "addSuppressed",
            "(Ljava/lang/Throwable;)V",
            false,
        );
        mw.visit_label(next_resource);
    }
}

fn emit_resource_close(mw: &mut MethodWriter, resource: &CleanupResource) {
    mw.visit_var_insn(load_opcode(&resource.ty), resource.slot);
    mw.visit_method_insn(
        if resource.is_interface {
            opcodes::INVOKEINTERFACE
        } else {
            opcodes::INVOKEVIRTUAL
        },
        &resource.ty.internal_name(),
        "close",
        "()V",
        resource.is_interface,
    );
}

fn emit_resource_close_if_present(mw: &mut MethodWriter, resource: &CleanupResource) {
    let end_label = Label::new();
    mw.visit_var_insn(opcodes::ILOAD, resource.closed_slot);
    mw.visit_jump_insn(opcodes::IFNE, end_label);
    mw.visit_var_insn(load_opcode(&resource.ty), resource.slot);
    mw.visit_jump_insn(opcodes::IFNULL, end_label);
    mw.visit_insn(opcodes::ICONST_1);
    mw.visit_var_insn(opcodes::ISTORE, resource.closed_slot);
    emit_resource_close(mw, resource);
    mw.visit_label(end_label);
}

pub(crate) fn emit_block(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, block: &Block) {
    for stmt in &block.stmts {
        gen_stmt(mw, ctx, body, *stmt);
        if stmt_definitely_exits(ctx, body, *stmt) {
            break;
        }
    }
}

fn emit_abrupt_cleanups(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body) -> bool {
    emit_cleanups_to_depth(mw, ctx, body, 0)
}

fn emit_cleanups_to_depth(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target_depth: usize,
) -> bool {
    let scope_count = ctx.cleanup_scopes.len();
    let mut released = Vec::new();
    let mut exits = false;
    for index in (target_depth..scope_count).rev() {
        let scope = ctx.cleanup_scopes[index].clone();
        let saved_scopes = ctx.cleanup_scopes.clone();
        ctx.cleanup_scopes.truncate(index);
        if let Some(monitor) = &scope.monitor {
            end_monitor_region(mw, monitor);
            release_monitor(mw, monitor);
            released.push(monitor.clone());
        } else {
            emit_cleanup(mw, ctx, body, &scope.resources, scope.finally.as_ref());
        }
        ctx.cleanup_scopes = saved_scopes;
        if scope
            .finally
            .as_ref()
            .is_some_and(|fin| block_definitely_exits(ctx, body, fin))
        {
            exits = true;
            break;
        }
    }
    // Outer finally bodies run after inner monitors have been released. Keep
    // those bodies outside the inner exception handler's protected intervals;
    // otherwise an outer throw would attempt to release an inner lock twice.
    for monitor in &released { start_monitor_region(mw, monitor); }
    exits
}

fn emit_line_number(mw: &mut MethodWriter, body: &Body, stmt_id: StmtId) {
    if let Some(line) = body.stmt_lines.get(&stmt_id).copied() {
        let label = Label::new();
        mw.visit_label(label);
        mw.visit_line_number(line, label);
    }
}

fn return_opcode(ty: &Ty) -> u8 {
    crate::bytecode::local_var::return_opcode(ty)
}

pub(crate) fn block_returns_or_throws(ctx: &CodegenCtx, body: &Body, block: &Block) -> bool {
    block
        .stmts
        .iter()
        .any(|stmt| stmt_returns_or_throws(ctx, body, *stmt))
}

fn block_definitely_exits(ctx: &CodegenCtx, body: &Body, block: &Block) -> bool {
    block
        .stmts
        .iter()
        .any(|stmt| stmt_definitely_exits(ctx, body, *stmt))
}

pub(crate) fn stmt_definitely_exits(ctx: &CodegenCtx, body: &Body, stmt_id: StmtId) -> bool {
    stmt_exits_mode(ctx, body, stmt_id, true)
}

fn stmt_returns_or_throws(ctx: &CodegenCtx, body: &Body, stmt_id: StmtId) -> bool {
    stmt_exits_mode(ctx, body, stmt_id, false)
}

fn stmt_exits_mode(ctx: &CodegenCtx, body: &Body, stmt_id: StmtId, count_local_jump: bool) -> bool {
    if let Stmt::If {
        condition,
        then_branch,
        else_branch,
    } = &body.stmts[stmt_id]
        && let Some(value) = ctx
            .condition_constants
            .get(&(body as *const Body as usize, *condition))
            .copied()
            .unwrap_or_else(|| {
                match crate::hir::constant::evaluate(body, *condition, &mut |_, _| None) {
                    Some(crate::hir::constant::ConstantValue::Boolean(value)) => Some(value),
                    _ => None,
                }
            })
    {
        return if value {
            stmt_exits_mode(ctx, body, *then_branch, count_local_jump)
        } else {
            else_branch.is_some_and(|stmt| stmt_exits_mode(ctx, body, stmt, count_local_jump))
        };
    }
    match &body.stmts[stmt_id] {
        Stmt::Return(_) | Stmt::Throw(_) | Stmt::Yield(_) => true,
        Stmt::While { .. } | Stmt::Do { .. } | Stmt::For { .. } => {
            crate::hir::flow::loop_cannot_complete(body, stmt_id, None)
        }
        Stmt::Break(_) | Stmt::Continue(_) => count_local_jump,
        Stmt::Block(block) | Stmt::Synchronized(_, block) => block
            .stmts
            .iter()
            .any(|stmt| stmt_exits_mode(ctx, body, *stmt, count_local_jump)),
        Stmt::If {
            then_branch,
            else_branch: Some(else_branch),
            ..
        } => {
            stmt_exits_mode(ctx, body, *then_branch, count_local_jump)
                && stmt_exits_mode(ctx, body, *else_branch, count_local_jump)
        }
        Stmt::Try(try_stmt) => {
            if try_stmt.finally.as_ref().is_some_and(|finally| {
                finally
                    .stmts
                    .iter()
                    .any(|stmt| stmt_exits_mode(ctx, body, *stmt, count_local_jump))
            }) {
                return true;
            }
            try_stmt
                .body
                .stmts
                .iter()
                .any(|stmt| stmt_exits_mode(ctx, body, *stmt, count_local_jump))
                && try_stmt.catches.iter().all(|catch| {
                    catch
                        .body
                        .stmts
                        .iter()
                        .any(|stmt| stmt_exits_mode(ctx, body, *stmt, count_local_jump))
                })
        }
        Stmt::Labeled { label, body: stmt } => {
            if matches!(
                body.stmts[*stmt],
                Stmt::While { .. } | Stmt::Do { .. } | Stmt::For { .. }
            ) {
                return crate::hir::flow::loop_cannot_complete(body, *stmt, Some(*label));
            }
            // A break targeting this label completes the labeled statement,
            // even when it originates inside a nested loop or switch.
            !crate::hir::flow::label_can_break(body, *stmt, *label)
                && stmt_exits_mode(ctx, body, *stmt, count_local_jump)
        }
        Stmt::Switch { selector, cases } => {
            let has_default = body.exhaustive_switch_selectors.contains(selector) || cases
                .iter()
                .any(|case| matches!(case, SwitchCase::Default { .. }));
            let has_break = cases.iter().any(|case| {
                let stmts = match case {
                    SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. } => body,
                };
                stmts.iter().any(|stmt| stmt_has_switch_break(body, *stmt))
            });
            let arrow_cases_exit = cases.iter().all(|case| match case {
                SwitchCase::Case {
                    body: stmts,
                    is_arrow: true,
                    ..
                }
                | SwitchCase::Default {
                    body: stmts,
                    is_arrow: true,
                    ..
                } => stmts
                    .last()
                    .is_some_and(|stmt| stmt_returns_or_throws(ctx, body, *stmt)),
                _ => true,
            });
            let last_case_exits = cases.last().is_some_and(|case| match case {
                SwitchCase::Case { body: stmts, .. } | SwitchCase::Default { body: stmts, .. } => {
                    stmts
                        .last()
                        .is_some_and(|stmt| stmt_returns_or_throws(ctx, body, *stmt))
                }
            });
            has_default && !has_break && arrow_cases_exit && last_case_exits
        }
        _ => false,
    }
}

fn stmt_has_continue(body: &Body, stmt_id: StmtId) -> bool {
    match &body.stmts[stmt_id] {
        Stmt::Continue(_) => true,
        Stmt::Block(block) => block
            .stmts
            .iter()
            .any(|stmt| stmt_has_continue(body, *stmt)),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            stmt_has_continue(body, *then_branch)
                || else_branch.is_some_and(|stmt| stmt_has_continue(body, stmt))
        }
        Stmt::Try(try_stmt) => {
            try_stmt
                .body
                .stmts
                .iter()
                .any(|stmt| stmt_has_continue(body, *stmt))
                || try_stmt.catches.iter().any(|catch| {
                    catch
                        .body
                        .stmts
                        .iter()
                        .any(|stmt| stmt_has_continue(body, *stmt))
                })
                || try_stmt.finally.as_ref().is_some_and(|finally| {
                    finally
                        .stmts
                        .iter()
                        .any(|stmt| stmt_has_continue(body, *stmt))
                })
        }
        Stmt::Labeled { body: inner, .. } => stmt_has_continue(body, *inner),
        Stmt::Synchronized(_, block) => block
            .stmts
            .iter()
            .any(|stmt| stmt_has_continue(body, *stmt)),
        Stmt::Switch { cases, .. } => cases.iter().any(|case| {
            let stmts = match case {
                SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. } => body,
            };
            stmts.iter().any(|stmt| stmt_has_continue(body, *stmt))
        }),
        Stmt::While { body: inner, .. }
        | Stmt::Do { body: inner, .. }
        | Stmt::For { body: inner, .. }
        | Stmt::ForEach { body: inner, .. } => stmt_has_labeled_continue(body, *inner),
        _ => false,
    }
}

fn stmt_has_labeled_continue(body: &Body, stmt_id: StmtId) -> bool {
    match &body.stmts[stmt_id] {
        Stmt::Continue(Some(_)) => true,
        Stmt::Block(block) => block
            .stmts
            .iter()
            .any(|stmt| stmt_has_labeled_continue(body, *stmt)),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            stmt_has_labeled_continue(body, *then_branch)
                || else_branch.is_some_and(|stmt| stmt_has_labeled_continue(body, stmt))
        }
        Stmt::Try(try_stmt) => {
            try_stmt
                .body
                .stmts
                .iter()
                .any(|stmt| stmt_has_labeled_continue(body, *stmt))
                || try_stmt.catches.iter().any(|catch| {
                    catch
                        .body
                        .stmts
                        .iter()
                        .any(|stmt| stmt_has_labeled_continue(body, *stmt))
                })
                || try_stmt.finally.as_ref().is_some_and(|finally| {
                    finally
                        .stmts
                        .iter()
                        .any(|stmt| stmt_has_labeled_continue(body, *stmt))
                })
        }
        Stmt::Labeled { body: inner, .. }
        | Stmt::While { body: inner, .. }
        | Stmt::Do { body: inner, .. }
        | Stmt::For { body: inner, .. }
        | Stmt::ForEach { body: inner, .. } => stmt_has_labeled_continue(body, *inner),
        Stmt::Synchronized(_, block) => block
            .stmts
            .iter()
            .any(|stmt| stmt_has_labeled_continue(body, *stmt)),
        Stmt::Switch { cases, .. } => cases.iter().any(|case| {
            let stmts = match case {
                SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. } => body,
            };
            stmts
                .iter()
                .any(|stmt| stmt_has_labeled_continue(body, *stmt))
        }),
        _ => false,
    }
}

fn stmt_has_switch_break(body: &Body, stmt_id: StmtId) -> bool {
    match &body.stmts[stmt_id] {
        Stmt::Break(_) => true,
        Stmt::Block(block) => block
            .stmts
            .iter()
            .any(|stmt| stmt_has_switch_break(body, *stmt)),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            stmt_has_switch_break(body, *then_branch)
                || else_branch.is_some_and(|stmt| stmt_has_switch_break(body, stmt))
        }
        Stmt::Try(try_stmt) => {
            try_stmt
                .body
                .stmts
                .iter()
                .any(|stmt| stmt_has_switch_break(body, *stmt))
                || try_stmt.catches.iter().any(|catch| {
                    catch
                        .body
                        .stmts
                        .iter()
                        .any(|stmt| stmt_has_switch_break(body, *stmt))
                })
                || try_stmt.finally.as_ref().is_some_and(|finally| {
                    finally
                        .stmts
                        .iter()
                        .any(|stmt| stmt_has_switch_break(body, *stmt))
                })
        }
        Stmt::Labeled { body: inner, .. } => stmt_has_switch_break(body, *inner),
        Stmt::Synchronized(_, block) => block
            .stmts
            .iter()
            .any(|stmt| stmt_has_switch_break(body, *stmt)),
        _ => false,
    }
}

fn is_true_literal(body: &Body, expr_id: ExprId) -> bool {
    matches!(body.exprs[expr_id], Expr::BoolLiteral(true))
}

fn is_false_literal(body: &Body, expr_id: ExprId) -> bool {
    matches!(body.exprs[expr_id], Expr::BoolLiteral(false))
}

fn stmt_is_plain_break(body: &Body, stmt_id: StmtId) -> bool {
    match &body.stmts[stmt_id] {
        Stmt::Break(None) => true,
        Stmt::Block(block) => block.stmts.len() == 1 && stmt_is_plain_break(body, block.stmts[0]),
        _ => false,
    }
}

fn stmt_is_plain_continue(body: &Body, stmt_id: StmtId) -> bool {
    match &body.stmts[stmt_id] {
        Stmt::Continue(None) => true,
        Stmt::Block(block) => {
            block.stmts.len() == 1 && stmt_is_plain_continue(body, block.stmts[0])
        }
        _ => false,
    }
}
