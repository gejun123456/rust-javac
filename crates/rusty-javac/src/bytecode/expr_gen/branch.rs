use crate::bytecode::codegen::CodegenCtx;
use crate::bytecode::expr_gen::{expr_ty, gen_expr};
use crate::classfile::{Label, MethodWriter};
use crate::hir::{BinaryOp, Body, Expr, ExprId, UnaryOp};
use crate::ty::Ty;
use rust_asm::opcodes;

// A boolean can have only one possible outcome without being a constant
// expression: f() || true must still call f(). Keep those effects while avoiding
// code for branch arms that have no incoming control-flow edge.
pub(crate) fn boolean_outcomes(ctx: &CodegenCtx, body: &Body, id: ExprId) -> (bool, bool) {
    if let Some(crate::hir::constant::ConstantValue::Boolean(value)) = super::constant_expr(ctx, body, id) {
        return (value, !value);
    }
    match &body.exprs[id] {
        Expr::Parens(inner) => boolean_outcomes(ctx, body, *inner),
        Expr::Unary { op: UnaryOp::Not, operand } => { let (yes, no) = boolean_outcomes(ctx, body, *operand); (no, yes) }
        Expr::Binary { op: BinaryOp::AndAnd, left, right } => {
            let (ly, ln) = boolean_outcomes(ctx, body, *left);
            let (ry, rn) = boolean_outcomes(ctx, body, *right);
            (ly && ry, ln || (ly && rn))
        }
        Expr::Binary { op: BinaryOp::OrOr, left, right } => {
            let (ly, ln) = boolean_outcomes(ctx, body, *left);
            let (ry, rn) = boolean_outcomes(ctx, body, *right);
            (ly || (ln && ry), ln && rn)
        }
        Expr::Ternary { condition, then_expr, else_expr } => {
            let (cy, cn) = boolean_outcomes(ctx, body, *condition);
            let (ty, tn) = boolean_outcomes(ctx, body, *then_expr);
            let (ey, en) = boolean_outcomes(ctx, body, *else_expr);
            ((cy && ty) || (cn && ey), (cy && tn) || (cn && en))
        }
        _ => (true, true),
    }
}

fn emit_ternary_branch(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    condition: ExprId, then_expr: ExprId, else_expr: ExprId, target: Label, sense: BranchSense) {
    let (can_then, can_else) = boolean_outcomes(ctx, body, condition);
    let otherwise = Label::new();
    emit_jump_if_false(mw, ctx, body, condition, otherwise);
    let mut done = None;
    if can_then {
        match sense {
            BranchSense::True => emit_jump_if_true(mw, ctx, body, then_expr, target),
            BranchSense::False => emit_jump_if_false(mw, ctx, body, then_expr, target),
        }
        let (yes, no) = boolean_outcomes(ctx, body, then_expr);
        let falls_through = match sense { BranchSense::True => no, BranchSense::False => yes };
        if can_else && falls_through {
            let label = Label::new(); mw.visit_jump_insn(opcodes::GOTO, label); done = Some(label);
        }
    }
    if can_else {
        mw.visit_label(otherwise);
        match sense {
            BranchSense::True => emit_jump_if_true(mw, ctx, body, else_expr, target),
            BranchSense::False => emit_jump_if_false(mw, ctx, body, else_expr, target),
        }
    }
    if let Some(done) = done { mw.visit_label(done); }
}

pub(crate) fn emit_jump_if_false(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    expr_id: ExprId,
    target: Label,
) {
    if let Some(crate::hir::constant::ConstantValue::Boolean(value)) =
        super::constant_expr(ctx, body, expr_id)
    {
        if !value {
            mw.visit_jump_insn(opcodes::GOTO, target);
        }
        return;
    }
    match &body.exprs[expr_id] {
        Expr::BoolLiteral(false) => mw.visit_jump_insn(opcodes::GOTO, target),
        Expr::BoolLiteral(true) => {}
        Expr::Parens(inner) => emit_jump_if_false(mw, ctx, body, *inner, target),
        Expr::Switch { selector, cases, .. } => {
            let yes = Label::new();
            super::switch::emit_switch_condition(mw, ctx, body, *selector, cases, yes, target);
            mw.visit_label(yes);
        }
        Expr::Ternary { condition, then_expr, else_expr } => {
            emit_ternary_branch(mw, ctx, body, *condition, *then_expr, *else_expr, target, BranchSense::False);
        }
        Expr::Instanceof { expr, ty, binding: Some(name), record: None } => {
            emit_binding_branch(mw, ctx, body, *expr, ty, *name, target, BranchSense::False);
        }
        Expr::Unary {
            op: UnaryOp::Not,
            operand,
        } => emit_jump_if_true(mw, ctx, body, *operand, target),
        Expr::Binary {
            op: BinaryOp::AndAnd,
            left,
            right,
        } => {
            emit_jump_if_false(mw, ctx, body, *left, target);
            if boolean_outcomes(ctx, body, *left).0 { emit_jump_if_false(mw, ctx, body, *right, target); }
        }
        Expr::Binary {
            op: BinaryOp::OrOr,
            left,
            right,
        } => {
            let true_label = Label::new();
            emit_jump_if_true(mw, ctx, body, *left, true_label);
            if boolean_outcomes(ctx, body, *left).1 { emit_jump_if_false(mw, ctx, body, *right, target); }
            mw.visit_label(true_label);
        }
        Expr::Binary { op, left, right } if is_comparison(op) => {
            emit_comparison_branch(mw, ctx, body, op, *left, *right, BranchSense::False, target);
        }
        _ => {
            gen_expr(mw, ctx, body, expr_id);
            super::coerce(mw, &expr_ty(ctx, body, expr_id), &Ty::Boolean);
            mw.visit_jump_insn(opcodes::IFEQ, target);
        }
    }
}

pub(crate) fn emit_jump_if_true(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    expr_id: ExprId,
    target: Label,
) {
    if let Some(crate::hir::constant::ConstantValue::Boolean(value)) =
        super::constant_expr(ctx, body, expr_id)
    {
        if value {
            mw.visit_jump_insn(opcodes::GOTO, target);
        }
        return;
    }
    match &body.exprs[expr_id] {
        Expr::BoolLiteral(true) => mw.visit_jump_insn(opcodes::GOTO, target),
        Expr::BoolLiteral(false) => {}
        Expr::Parens(inner) => emit_jump_if_true(mw, ctx, body, *inner, target),
        Expr::Switch { selector, cases, .. } => {
            let no = Label::new();
            super::switch::emit_switch_condition(mw, ctx, body, *selector, cases, target, no);
            mw.visit_label(no);
        }
        Expr::Ternary { condition, then_expr, else_expr } => {
            emit_ternary_branch(mw, ctx, body, *condition, *then_expr, *else_expr, target, BranchSense::True);
        }
        Expr::Instanceof { expr, ty, binding: Some(name), record: None } => {
            emit_binding_branch(mw, ctx, body, *expr, ty, *name, target, BranchSense::True);
        }
        Expr::Unary {
            op: UnaryOp::Not,
            operand,
        } => emit_jump_if_false(mw, ctx, body, *operand, target),
        Expr::Binary {
            op: BinaryOp::AndAnd,
            left,
            right,
        } => {
            let false_label = Label::new();
            emit_jump_if_false(mw, ctx, body, *left, false_label);
            if boolean_outcomes(ctx, body, *left).0 { emit_jump_if_true(mw, ctx, body, *right, target); }
            mw.visit_label(false_label);
        }
        Expr::Binary {
            op: BinaryOp::OrOr,
            left,
            right,
        } => {
            emit_jump_if_true(mw, ctx, body, *left, target);
            if boolean_outcomes(ctx, body, *left).1 { emit_jump_if_true(mw, ctx, body, *right, target); }
        }
        Expr::Binary { op, left, right } if is_comparison(op) => {
            emit_comparison_branch(mw, ctx, body, op, *left, *right, BranchSense::True, target);
        }
        _ => {
            gen_expr(mw, ctx, body, expr_id);
            super::coerce(mw, &expr_ty(ctx, body, expr_id), &Ty::Boolean);
            mw.visit_jump_insn(opcodes::IFNE, target);
        }
    }
}

#[derive(Clone, Copy)]
enum BranchSense {
    True,
    False,
}

#[allow(clippy::too_many_arguments)]
fn emit_binding_branch(
    mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    operand: ExprId, ty: &Ty, name: ustr::Ustr, target: Label, sense: BranchSense,
) {
    let mut value = operand;
    while let Expr::Parens(inner) = body.exprs[value] { value = inner; }
    // A stack local is stable between instanceof and checkcast. Every other
    // operand, including fields, must be evaluated exactly once before the new
    // binding enters scope; field reads can be volatile or change concurrently.
    let source = if let Expr::Ident(name) = body.exprs[value]
        && let Some(slot) = ctx.get_local(name)
    { slot } else {
        gen_expr(mw, ctx, body, operand);
        let slot = ctx.alloc_temp(&Ty::object());
        mw.visit_var_insn(opcodes::ASTORE, slot);
        slot
    };
    let slot = ctx.alloc_local(name, ty.clone());
    let failed = match sense { BranchSense::False => target, BranchSense::True => Label::new() };
    mw.visit_var_insn(opcodes::ALOAD, source);
    mw.visit_type_insn(opcodes::INSTANCEOF, &ty.erasure().internal_name());
    mw.visit_jump_insn(opcodes::IFEQ, failed);
    mw.visit_var_insn(opcodes::ALOAD, source);
    mw.visit_type_insn(opcodes::CHECKCAST, &ty.erasure().internal_name());
    mw.visit_var_insn(opcodes::ASTORE, slot);
    mw.visit_local_variable(name.as_str(), &ty.erasure().descriptor(), slot);
    if matches!(sense, BranchSense::True) {
        mw.visit_jump_insn(opcodes::GOTO, target);
        mw.visit_label(failed);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_comparison_branch(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    op: &BinaryOp,
    left: ExprId,
    right: ExprId,
    sense: BranchSense,
    target: Label,
) {
    let left_ty = expr_ty(ctx, body, left);
    let right_ty = expr_ty(ctx, body, right);
    let reference_equality = matches!(op, BinaryOp::Eq | BinaryOp::Ne)
        && !left_ty.is_primitive()
        && !right_ty.is_primitive();
    let compare_ty = if reference_equality {
        left_ty.clone()
    } else {
        super::ops::comparison_operand_ty(&left_ty, &right_ty)
    };
    gen_expr(mw, ctx, body, left);
    super::coerce(mw, &left_ty, &compare_ty);
    gen_expr(mw, ctx, body, right);
    super::coerce(mw, &right_ty, &compare_ty);
    match compare_ty.erasure() {
        Ty::Long => {
            mw.visit_insn(opcodes::LCMP);
            mw.visit_jump_insn(single_value_branch(op, sense), target);
        }
        Ty::Float => {
            mw.visit_insn(if matches!(op, BinaryOp::Gt | BinaryOp::Ge) {
                opcodes::FCMPL
            } else {
                opcodes::FCMPG
            });
            mw.visit_jump_insn(single_value_branch(op, sense), target);
        }
        Ty::Double => {
            mw.visit_insn(if matches!(op, BinaryOp::Gt | BinaryOp::Ge) {
                opcodes::DCMPL
            } else {
                opcodes::DCMPG
            });
            mw.visit_jump_insn(single_value_branch(op, sense), target);
        }
        Ty::Class(_) | Ty::Array(_) => {
            mw.visit_jump_insn(reference_branch(op, sense), target);
        }
        _ => {
            mw.visit_jump_insn(int_branch(op, sense), target);
        }
    }
}

fn is_comparison(op: &BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge
    )
}

fn int_branch(op: &BinaryOp, sense: BranchSense) -> u8 {
    match (op, sense) {
        (BinaryOp::Eq, BranchSense::True) | (BinaryOp::Ne, BranchSense::False) => {
            opcodes::IF_ICMPEQ
        }
        (BinaryOp::Ne, BranchSense::True) | (BinaryOp::Eq, BranchSense::False) => {
            opcodes::IF_ICMPNE
        }
        (BinaryOp::Lt, BranchSense::True) | (BinaryOp::Ge, BranchSense::False) => {
            opcodes::IF_ICMPLT
        }
        (BinaryOp::Gt, BranchSense::True) | (BinaryOp::Le, BranchSense::False) => {
            opcodes::IF_ICMPGT
        }
        (BinaryOp::Le, BranchSense::True) | (BinaryOp::Gt, BranchSense::False) => {
            opcodes::IF_ICMPLE
        }
        (BinaryOp::Ge, BranchSense::True) | (BinaryOp::Lt, BranchSense::False) => {
            opcodes::IF_ICMPGE
        }
        _ => opcodes::IF_ICMPNE,
    }
}

fn single_value_branch(op: &BinaryOp, sense: BranchSense) -> u8 {
    match (op, sense) {
        (BinaryOp::Eq, BranchSense::True) | (BinaryOp::Ne, BranchSense::False) => opcodes::IFEQ,
        (BinaryOp::Ne, BranchSense::True) | (BinaryOp::Eq, BranchSense::False) => opcodes::IFNE,
        (BinaryOp::Lt, BranchSense::True) | (BinaryOp::Ge, BranchSense::False) => opcodes::IFLT,
        (BinaryOp::Gt, BranchSense::True) | (BinaryOp::Le, BranchSense::False) => opcodes::IFGT,
        (BinaryOp::Le, BranchSense::True) | (BinaryOp::Gt, BranchSense::False) => opcodes::IFLE,
        (BinaryOp::Ge, BranchSense::True) | (BinaryOp::Lt, BranchSense::False) => opcodes::IFGE,
        _ => opcodes::IFNE,
    }
}

fn reference_branch(op: &BinaryOp, sense: BranchSense) -> u8 {
    match (op, sense) {
        (BinaryOp::Eq, BranchSense::True) | (BinaryOp::Ne, BranchSense::False) => {
            opcodes::IF_ACMPEQ
        }
        (BinaryOp::Ne, BranchSense::True) | (BinaryOp::Eq, BranchSense::False) => {
            opcodes::IF_ACMPNE
        }
        _ => opcodes::IF_ACMPNE,
    }
}
