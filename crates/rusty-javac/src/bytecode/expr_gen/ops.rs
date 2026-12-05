use crate::bytecode::codegen::CodegenCtx;
use crate::bytecode::expr_gen::convert::{coerce, pop_ty};
use crate::bytecode::expr_gen::{expr_ty, gen_expr, is_string};
use crate::classfile::{Label, MethodWriter};
use crate::hir::*;
use crate::ty::Ty;
use crate::ty::check::numeric_promotion;
use rust_asm::opcodes;

pub(super) fn emit_binary(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    op: BinaryOp,
    left: ExprId,
    right: ExprId,
) {
    let left_ty = expr_ty(ctx, body, left);
    let right_ty = expr_ty(ctx, body, right);

    if !matches!(op, BinaryOp::AndAnd | BinaryOp::OrOr)
        && (super::contains_switch(body, left) || super::contains_switch(body, right))
    {
        emit_binary_with_switch(mw, ctx, body, op, left, right, &left_ty, &right_ty);
        return;
    }

    match op {
        BinaryOp::AndAnd => emit_short_circuit_and(mw, ctx, body, left, right),
        BinaryOp::OrOr => emit_short_circuit_or(mw, ctx, body, left, right),
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge => {
            let compare_ty = if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                && !left_ty.is_primitive()
                && !right_ty.is_primitive()
            {
                left_ty.clone()
            } else {
                comparison_operand_ty(&left_ty, &right_ty)
            };
            gen_expr(mw, ctx, body, left);
            coerce(mw, &left_ty, &compare_ty);
            gen_expr(mw, ctx, body, right);
            coerce(mw, &right_ty, &compare_ty);
            emit_comparison(mw, &op, &compare_ty);
        }
        BinaryOp::Add if is_string(&left_ty) || is_string(&right_ty) => {
            emit_string_concat(mw, ctx, body, left, right);
        }
        _ => {
            let result_ty = numeric_operand_ty(&op, &left_ty, &right_ty);
            gen_expr(mw, ctx, body, left);
            coerce(mw, &left_ty, &result_ty);
            gen_expr(mw, ctx, body, right);
            if matches!(op, BinaryOp::Shl | BinaryOp::Shr | BinaryOp::Ushr) {
                coerce(mw, &right_ty, &Ty::Int);
            } else {
                coerce(mw, &right_ty, &result_ty);
            }
            emit_arithmetic(mw, &op, &result_ty);
        }
    }
}

// Keep the cloned Body and spill bookkeeping out of the recursive arithmetic
// path's stack frame; large ordinary expressions need only the small fast path.
#[inline(never)]
fn emit_binary_with_switch(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    op: BinaryOp,
    left: ExprId,
    right: ExprId,
    left_ty: &Ty,
    right_ty: &Ty,
) {
    // A handler inside the right operand clears the operand stack. Keep
    // the already evaluated left operand in a local until both are ready.
    let mut prepared = body.clone();
    let saved_locals = ctx.locals.clone();
    let saved_types = ctx.local_types.clone();
    let mut values = Vec::new();
    let compare = matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge
    );
    let references = matches!(op, BinaryOp::Eq | BinaryOp::Ne)
        && !left_ty.is_primitive()
        && !right_ty.is_primitive();
    let strings = matches!(op, BinaryOp::Add) && (is_string(&left_ty) || is_string(&right_ty));
    let common = if compare {
        comparison_operand_ty(&left_ty, &right_ty)
    } else {
        numeric_operand_ty(&op, &left_ty, &right_ty)
    };
    let left_storage = if references || strings {
        left_ty.clone()
    } else {
        common.clone()
    };
    let right_storage = if references || strings {
        right_ty.clone()
    } else if matches!(op, BinaryOp::Shl | BinaryOp::Shr | BinaryOp::Ushr) {
        Ty::Int
    } else {
        common
    };
    for (expr, original, ty) in [
        (left, &left_ty, &left_storage),
        (right, &right_ty, &right_storage),
    ] {
        gen_expr(mw, ctx, body, expr);
        coerce(mw, original, ty);
        let name = ustr::Ustr::from(&format!("$switchOperand{}", ctx.next_local));
        let slot = ctx.alloc_local(name, ty.clone());
        mw.visit_var_insn(crate::bytecode::local_var::store_opcode(ty), slot);
        values.push(prepared.exprs.alloc(Expr::Ident(name)));
    }
    emit_binary(mw, ctx, &prepared, op, values[0], values[1]);
    ctx.locals = saved_locals;
    ctx.local_types = saved_types;
}

fn emit_string_concat(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    left: ExprId,
    right: ExprId,
) {
    mw.visit_type_insn(opcodes::NEW, "java/lang/StringBuilder");
    mw.visit_insn(opcodes::DUP);
    mw.visit_method_insn(
        opcodes::INVOKESPECIAL,
        "java/lang/StringBuilder",
        "<init>",
        "()V",
        false,
    );
    append_string_part(mw, ctx, body, left);
    append_string_part(mw, ctx, body, right);
    mw.visit_method_insn(
        opcodes::INVOKEVIRTUAL,
        "java/lang/StringBuilder",
        "toString",
        "()Ljava/lang/String;",
        false,
    );
}

fn append_string_part(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, expr_id: ExprId) {
    if let Expr::Binary {
        op: BinaryOp::Add,
        left,
        right,
    } = &body.exprs[expr_id]
    {
        let left_ty = expr_ty(ctx, body, *left);
        let right_ty = expr_ty(ctx, body, *right);
        if is_string(&left_ty) || is_string(&right_ty) {
            append_string_part(mw, ctx, body, *left);
            append_string_part(mw, ctx, body, *right);
            return;
        }
    }

    gen_expr(mw, ctx, body, expr_id);
    let ty = expr_ty(ctx, body, expr_id);
    mw.visit_method_insn(
        opcodes::INVOKEVIRTUAL,
        "java/lang/StringBuilder",
        "append",
        &string_builder_append_descriptor(&ty),
        false,
    );
}

pub(super) fn string_builder_append_descriptor(ty: &Ty) -> String {
    let arg = match ty.erasure() {
        Ty::Boolean => "Z".to_string(),
        Ty::Char => "C".to_string(),
        Ty::Int | Ty::Byte | Ty::Short => "I".to_string(),
        Ty::Long => "J".to_string(),
        Ty::Float => "F".to_string(),
        Ty::Double => "D".to_string(),
        Ty::Class(name) if name.as_str() == "java/lang/String" => "Ljava/lang/String;".to_string(),
        Ty::Class(_) | Ty::Array(_) => "Ljava/lang/Object;".to_string(),
        _ => "Ljava/lang/Object;".to_string(),
    };
    format!("({arg})Ljava/lang/StringBuilder;")
}

pub(super) fn emit_unary(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    op: &UnaryOp,
    operand: ExprId,
) {
    match op {
        UnaryOp::PreInc => super::assign::emit_pre_inc_dec(mw, ctx, body, operand, 1),
        UnaryOp::PreDec => super::assign::emit_pre_inc_dec(mw, ctx, body, operand, -1),
        UnaryOp::Neg => {
            let from = expr_ty(ctx, body, operand);
            let promoted = crate::hir::infer::unary_numeric_promotion(&from);
            gen_expr(mw, ctx, body, operand);
            coerce(mw, &from, &promoted);
            mw.visit_insn(neg_opcode(&promoted));
        }
        UnaryOp::Not => {
            gen_expr(mw, ctx, body, operand);
            coerce(mw, &expr_ty(ctx, body, operand), &Ty::Boolean);
            mw.visit_insn(opcodes::ICONST_1);
            mw.visit_insn(opcodes::IXOR);
        }
        UnaryOp::BitNot => {
            let from = expr_ty(ctx, body, operand);
            let ty = crate::hir::infer::unary_numeric_promotion(&from);
            gen_expr(mw, ctx, body, operand);
            coerce(mw, &from, &ty);
            if ty == Ty::Long {
                super::literals::emit_long(mw, -1);
                mw.visit_insn(opcodes::LXOR);
            } else {
                mw.visit_insn(opcodes::ICONST_M1);
                mw.visit_insn(opcodes::IXOR);
            }
        }
    }
}

pub(super) fn emit_assign_op(mw: &mut MethodWriter, op: &AssignOp, ty: &Ty) {
    match op {
        AssignOp::Add => mw.visit_insn(add_opcode(ty)),
        AssignOp::Sub => mw.visit_insn(sub_opcode(ty)),
        AssignOp::Mul => mw.visit_insn(mul_opcode(ty)),
        AssignOp::Div => mw.visit_insn(div_opcode(ty)),
        AssignOp::Rem => mw.visit_insn(rem_opcode(ty)),
        AssignOp::And => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LAND
        } else {
            opcodes::IAND
        }),
        AssignOp::Or => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LOR
        } else {
            opcodes::IOR
        }),
        AssignOp::Xor => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LXOR
        } else {
            opcodes::IXOR
        }),
        AssignOp::Shl => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LSHL
        } else {
            opcodes::ISHL
        }),
        AssignOp::Shr => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LSHR
        } else {
            opcodes::ISHR
        }),
        AssignOp::Ushr => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LUSHR
        } else {
            opcodes::IUSHR
        }),
        AssignOp::Plain => {}
    }
}

fn emit_short_circuit_and(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    left: ExprId,
    right: ExprId,
) {
    let false_label = Label::new();
    let end_label = Label::new();
    super::branch::emit_jump_if_false(mw, ctx, body, left, false_label);
    if super::branch::boolean_outcomes(ctx, body, left).0 {
        super::branch::emit_jump_if_false(mw, ctx, body, right, false_label);
    }
    mw.visit_insn(opcodes::ICONST_1);
    mw.visit_jump_insn(opcodes::GOTO, end_label);
    mw.visit_label(false_label);
    mw.visit_insn(opcodes::ICONST_0);
    mw.visit_label(end_label);
}

fn emit_short_circuit_or(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    left: ExprId,
    right: ExprId,
) {
    let true_label = Label::new();
    let end_label = Label::new();
    super::branch::emit_jump_if_true(mw, ctx, body, left, true_label);
    if super::branch::boolean_outcomes(ctx, body, left).1 {
        super::branch::emit_jump_if_true(mw, ctx, body, right, true_label);
    }
    mw.visit_insn(opcodes::ICONST_0);
    mw.visit_jump_insn(opcodes::GOTO, end_label);
    mw.visit_label(true_label);
    mw.visit_insn(opcodes::ICONST_1);
    mw.visit_label(end_label);
}

fn emit_comparison(mw: &mut MethodWriter, op: &BinaryOp, ty: &Ty) {
    let jump = match ty.erasure() {
        Ty::Long => {
            mw.visit_insn(opcodes::LCMP);
            single_value_compare_opcode(op)
        }
        Ty::Float => {
            mw.visit_insn(if matches!(op, BinaryOp::Gt | BinaryOp::Ge) {
                opcodes::FCMPL
            } else {
                opcodes::FCMPG
            });
            single_value_compare_opcode(op)
        }
        Ty::Double => {
            mw.visit_insn(if matches!(op, BinaryOp::Gt | BinaryOp::Ge) {
                opcodes::DCMPL
            } else {
                opcodes::DCMPG
            });
            single_value_compare_opcode(op)
        }
        Ty::Class(_) | Ty::Array(_) => match op {
            BinaryOp::Eq => opcodes::IF_ACMPEQ,
            BinaryOp::Ne => opcodes::IF_ACMPNE,
            _ => opcodes::IF_ACMPEQ,
        },
        _ => int_compare_opcode(op),
    };
    emit_bool_from_jump(mw, jump);
}

fn emit_bool_from_jump(mw: &mut MethodWriter, jump_opcode: u8) {
    let true_label = Label::new();
    let end_label = Label::new();
    mw.visit_jump_insn(jump_opcode, true_label);
    mw.visit_insn(opcodes::ICONST_0);
    mw.visit_jump_insn(opcodes::GOTO, end_label);
    mw.visit_label(true_label);
    mw.visit_insn(opcodes::ICONST_1);
    mw.visit_label(end_label);
}

fn emit_arithmetic(mw: &mut MethodWriter, op: &BinaryOp, ty: &Ty) {
    match op {
        BinaryOp::Add => mw.visit_insn(add_opcode(ty)),
        BinaryOp::Sub => mw.visit_insn(sub_opcode(ty)),
        BinaryOp::Mul => mw.visit_insn(mul_opcode(ty)),
        BinaryOp::Div => mw.visit_insn(div_opcode(ty)),
        BinaryOp::Rem => mw.visit_insn(rem_opcode(ty)),
        BinaryOp::And => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LAND
        } else {
            opcodes::IAND
        }),
        BinaryOp::Or => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LOR
        } else {
            opcodes::IOR
        }),
        BinaryOp::Xor => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LXOR
        } else {
            opcodes::IXOR
        }),
        BinaryOp::Shl => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LSHL
        } else {
            opcodes::ISHL
        }),
        BinaryOp::Shr => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LSHR
        } else {
            opcodes::ISHR
        }),
        BinaryOp::Ushr => mw.visit_insn(if ty == &Ty::Long {
            opcodes::LUSHR
        } else {
            opcodes::IUSHR
        }),
        _ => pop_ty(mw, ty),
    }
}

fn numeric_operand_ty(op: &BinaryOp, left: &Ty, right: &Ty) -> Ty {
    if matches!(op, BinaryOp::Shl | BinaryOp::Shr | BinaryOp::Ushr) {
        return shift_left_operand_ty(left);
    }
    numeric_promotion(left, right).unwrap_or_else(|| left.clone())
}

pub(super) fn comparison_operand_ty(left: &Ty, right: &Ty) -> Ty {
    if (left == &Ty::Boolean || right == &Ty::Boolean)
        && is_boolean_like(left)
        && is_boolean_like(right)
    {
        return Ty::Boolean;
    }
    numeric_promotion(left, right).unwrap_or_else(|| left.clone())
}

fn is_boolean_like(ty: &Ty) -> bool {
    ty == &Ty::Boolean || crate::ty::check::unboxing_type(&ty.erasure()) == Some(Ty::Boolean)
}

fn shift_left_operand_ty(ty: &Ty) -> Ty {
    let unboxed = crate::ty::check::unboxing_type(&ty.erasure()).unwrap_or_else(|| ty.clone());
    match unboxed {
        Ty::Byte | Ty::Short | Ty::Char => Ty::Int,
        _ => unboxed,
    }
}

fn add_opcode(ty: &Ty) -> u8 {
    match ty {
        Ty::Long => opcodes::LADD,
        Ty::Float => opcodes::FADD,
        Ty::Double => opcodes::DADD,
        _ => opcodes::IADD,
    }
}

fn sub_opcode(ty: &Ty) -> u8 {
    match ty {
        Ty::Long => opcodes::LSUB,
        Ty::Float => opcodes::FSUB,
        Ty::Double => opcodes::DSUB,
        _ => opcodes::ISUB,
    }
}

fn mul_opcode(ty: &Ty) -> u8 {
    match ty {
        Ty::Long => opcodes::LMUL,
        Ty::Float => opcodes::FMUL,
        Ty::Double => opcodes::DMUL,
        _ => opcodes::IMUL,
    }
}

fn div_opcode(ty: &Ty) -> u8 {
    match ty {
        Ty::Long => opcodes::LDIV,
        Ty::Float => opcodes::FDIV,
        Ty::Double => opcodes::DDIV,
        _ => opcodes::IDIV,
    }
}

fn rem_opcode(ty: &Ty) -> u8 {
    match ty {
        Ty::Long => opcodes::LREM,
        Ty::Float => opcodes::FREM,
        Ty::Double => opcodes::DREM,
        _ => opcodes::IREM,
    }
}

fn neg_opcode(ty: &Ty) -> u8 {
    match ty {
        Ty::Long => opcodes::LNEG,
        Ty::Float => opcodes::FNEG,
        Ty::Double => opcodes::DNEG,
        _ => opcodes::INEG,
    }
}

fn int_compare_opcode(op: &BinaryOp) -> u8 {
    match op {
        BinaryOp::Eq => opcodes::IF_ICMPEQ,
        BinaryOp::Ne => opcodes::IF_ICMPNE,
        BinaryOp::Lt => opcodes::IF_ICMPLT,
        BinaryOp::Gt => opcodes::IF_ICMPGT,
        BinaryOp::Le => opcodes::IF_ICMPLE,
        BinaryOp::Ge => opcodes::IF_ICMPGE,
        _ => opcodes::IF_ICMPEQ,
    }
}

fn single_value_compare_opcode(op: &BinaryOp) -> u8 {
    match op {
        BinaryOp::Eq => opcodes::IFEQ,
        BinaryOp::Ne => opcodes::IFNE,
        BinaryOp::Lt => opcodes::IFLT,
        BinaryOp::Gt => opcodes::IFGT,
        BinaryOp::Le => opcodes::IFLE,
        BinaryOp::Ge => opcodes::IFGE,
        _ => opcodes::IFEQ,
    }
}
