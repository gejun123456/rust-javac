use crate::bytecode::codegen::CodegenCtx;
use crate::bytecode::expr_gen::{coerce, expr_ty, gen_expr};
use crate::bytecode::local_var::{load_opcode, store_opcode};
use crate::call_resolver::FieldRef;
use crate::classfile::MethodWriter;
use crate::hir::*;
use crate::ty::Ty;
use crate::ty::check::{numeric_promotion, unboxing_type};
use rust_asm::opcodes;

// Materialize receivers and indices once, before the RHS, as required by JLS
// 15.26. Temporary slots also avoid DUP variants for category-2 values.
enum Place {
    Local(u16, Ty),
    Field(FieldRef, Option<u16>, Option<Ty>, Option<Ty>),
    Array { array: u16, index: u16, ty: Ty },
}

impl Place {
    fn ty(&self) -> &Ty {
        match self {
            Self::Local(_, ty) | Self::Array { ty, .. } => ty,
            Self::Field(f, _, _, _) => &f.ty,
        }
    }
    fn load(&self, mw: &mut MethodWriter, ctx: &CodegenCtx) {
        match self {
            Self::Local(slot, ty) => mw.visit_var_insn(load_opcode(ty), *slot),
            Self::Field(f, receiver, receiver_ty, qualifier) => {
                if let Some(slot) = receiver {
                    mw.visit_var_insn(opcodes::ALOAD, *slot);
                }
                ctx.emit_get_field_qualified(mw, receiver.is_none(), &f.owner, &f.name, &f.descriptor, receiver_ty.as_ref(), qualifier.as_ref());
                let erased = f.ty.erasure();
                if f.descriptor != erased.descriptor()
                    && matches!(erased, Ty::Class(_) | Ty::Array(_))
                {
                    mw.visit_type_insn(opcodes::CHECKCAST, &erased.internal_name());
                }
            }
            Self::Array { array, index, ty } => {
                mw.visit_var_insn(opcodes::ALOAD, *array);
                mw.visit_var_insn(opcodes::ILOAD, *index);
                mw.visit_insn(super::arrays::array_load_opcode(ty));
            }
        }
    }
    fn store(&self, mw: &mut MethodWriter, ctx: &mut CodegenCtx, value: u16) {
        let ty = self.ty();
        match self {
            Self::Local(slot, _) => {
                mw.visit_var_insn(load_opcode(ty), value);
                mw.visit_var_insn(store_opcode(ty), *slot);
            }
            Self::Field(f, receiver, receiver_ty, qualifier) => {
                if let Some(slot) = receiver {
                    mw.visit_var_insn(opcodes::ALOAD, *slot);
                }
                mw.visit_var_insn(load_opcode(ty), value);
                ctx.emit_put_field_qualified(mw, receiver.is_none(), &f.owner, &f.name, &f.descriptor, receiver_ty.as_ref(), qualifier.as_ref());
            }
            Self::Array { array, index, .. } => {
                mw.visit_var_insn(opcodes::ALOAD, *array);
                mw.visit_var_insn(opcodes::ILOAD, *index);
                mw.visit_var_insn(load_opcode(ty), value);
                mw.visit_insn(super::arrays::array_store_opcode(ty));
            }
        }
    }
    fn release_temps(&self, mw: &mut MethodWriter) {
        match self {
            Self::Field(_, Some(slot), _, _) => {
                mw.visit_insn(opcodes::ACONST_NULL);
                mw.visit_var_insn(opcodes::ASTORE, *slot);
            }
            Self::Array { array, .. } => {
                mw.visit_insn(opcodes::ACONST_NULL);
                mw.visit_var_insn(opcodes::ASTORE, *array);
            }
            Self::Local(..) | Self::Field(_, None, _, _) => {}
        }
    }
}

fn prepare(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
) -> Option<Place> {
    let (field, receiver) = match &body.exprs[target] {
        Expr::Parens(inner) => return prepare(mw, ctx, body, *inner),
        Expr::Ident(name) => {
            if let Some(slot) = ctx.get_local(*name) {
                return Some(Place::Local(slot, ctx.local_ty(*name)?));
            }
            if let Some(field) = ctx
                .catalog
                .resolve_field(&ctx.catalog.symbolic_type(ctx.class_name.as_str()), name.as_str())
            {
                (field, None)
            } else if let Some(field) = ctx
                .catalog
                .enclosing_field(ctx.class_name.as_str(), name.as_str())
            {
                let is_static = field.access_flags & crate::classfile::ACC_STATIC != 0;
                if is_static {
                    return Some(Place::Field(field, None, None, None));
                }
                super::values::emit_enclosing_field_this(mw, ctx, &field);
                let slot = ctx.alloc_temp(&Ty::object());
                mw.visit_var_insn(opcodes::ASTORE, slot);
                return Some(Place::Field(field, Some(slot), None, None));
            } else {
                let mut owner = ctx.class_name.as_str();
                loop {
                    owner = owner.rsplit_once('$')?.0;
                    if let Some(field) = ctx.catalog.resolve_static_field(owner, name.as_str()) {
                        return Some(Place::Field(field, None, None, None));
                    }
                }
            }
        }
        Expr::FieldAccess { target, field } => {
            let ty = super::values::static_class_name(body, *target)
                .map(Ty::class)
                .unwrap_or_else(|| expr_ty(ctx, body, *target));
            (
                ctx.catalog.resolve_field_from(&ty, field.as_str(), ctx.class_name.as_str())?,
                Some(*target),
            )
        }
        Expr::ArrayAccess { array, index } => {
            let ty = super::arrays::array_element_type(ctx, body, *array);
            gen_expr(mw, ctx, body, *array);
            let array_slot = ctx.alloc_temp(&Ty::object());
            mw.visit_var_insn(opcodes::ASTORE, array_slot);
            gen_expr(mw, ctx, body, *index);
            coerce(mw, &expr_ty(ctx, body, *index), &Ty::Int);
            let index_slot = ctx.alloc_temp(&Ty::Int);
            mw.visit_var_insn(opcodes::ISTORE, index_slot);
            return Some(Place::Array {
                array: array_slot,
                index: index_slot,
                ty,
            });
        }
        _ => return None,
    };
    let is_static = field.access_flags & crate::classfile::ACC_STATIC != 0;
    let receiver_ty = receiver.map(|id| if is_static { expr_ty(ctx, body, id) } else { super::values::receiver_ty(ctx, body, id) });
    let qualifier = receiver.map(|id| expr_ty(ctx, body, id));
    if let Some(receiver) = receiver {
        if super::values::static_class_name(body, receiver).is_none() {
            gen_expr(mw, ctx, body, receiver);
            if is_static {
                mw.visit_insn(opcodes::POP);
            } else {
                ctx.emit_field_receiver_coercion(mw, &field.owner, &field.name, &field.descriptor,
                    receiver_ty.as_ref().unwrap(), qualifier.as_ref().unwrap());
            }
        } else if !is_static {
            return None;
        }
    } else if !is_static {
        mw.visit_var_insn(opcodes::ALOAD, 0);
    }
    let slot = if is_static {
        None
    } else {
        let slot = ctx.alloc_temp(&Ty::object());
        mw.visit_var_insn(opcodes::ASTORE, slot);
        Some(slot)
    };
    Some(Place::Field(field, slot, receiver_ty, qualifier))
}

pub(super) fn emit_assign(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    op: &AssignOp,
    value: ExprId,
) {
    if !assign(mw, ctx, body, target, op, value, true) {
        ctx.writer.visit_error(format!(
            "unresolved assignment target: {:?}",
            body.exprs[target]
        ));
    }
}
pub(super) fn emit_assign_for_effect(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    op: &AssignOp,
    value: ExprId,
) -> bool {
    assign(mw, ctx, body, target, op, value, false)
}
fn emit_primitive_array_compound_assign(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    op: &AssignOp,
    value: ExprId,
    result: bool,
) -> Option<bool> {
    let mut unwrapped = target;
    while let Expr::Parens(inner) = body.exprs[unwrapped] {
        unwrapped = inner;
    }
    let Expr::ArrayAccess { array, index } = body.exprs[unwrapped] else {
        return None;
    };
    if matches!(op, AssignOp::Plain)
        || super::contains_switch(body, unwrapped)
        || super::contains_switch(body, value)
    {
        return None;
    }
    let ty = super::arrays::array_element_type(ctx, body, array);
    let rhs = expr_ty(ctx, body, value);
    if !ty.is_primitive() || ty.is_string() || rhs.is_string() {
        return None;
    }
    let shift = matches!(op, AssignOp::Shl | AssignOp::Shr | AssignOp::Ushr);
    let promoted = if shift {
        numeric_promotion(&ty, &Ty::Int)
    } else {
        numeric_promotion(&ty, &rhs)
    }
    .unwrap_or_else(|| ty.clone());
    gen_expr(mw, ctx, body, array);
    gen_expr(mw, ctx, body, index);
    coerce(mw, &expr_ty(ctx, body, index), &Ty::Int);
    mw.visit_insn(opcodes::DUP2);
    mw.visit_insn(super::arrays::array_load_opcode(&ty));
    coerce(mw, &ty, &promoted);
    gen_expr(mw, ctx, body, value);
    coerce(mw, &rhs, if shift { &Ty::Int } else { &promoted });
    super::ops::emit_assign_op(mw, op, &promoted);
    coerce(mw, &promoted, &ty);
    if result {
        mw.visit_insn(if ty.size() == 2 {
            opcodes::DUP2_X2
        } else {
            opcodes::DUP_X2
        });
    }
    mw.visit_insn(super::arrays::array_store_opcode(&ty));
    Some(true)
}

fn assign(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    op: &AssignOp,
    value: ExprId,
    result: bool,
) -> bool {
    if let Some(done) = emit_primitive_array_compound_assign(mw, ctx, body, target, op, value, result) {
        return done;
    }
    let Some(place) = prepare(mw, ctx, body, target) else {
        return false;
    };
    let ty = place.ty().clone();
    let rhs = expr_ty(ctx, body, value);
    if matches!(op, AssignOp::Add) && (ty.is_string() || rhs.is_string()) {
        mw.visit_type_insn(opcodes::NEW, "java/lang/StringBuilder");
        mw.visit_insn(opcodes::DUP);
        mw.visit_method_insn(
            opcodes::INVOKESPECIAL,
            "java/lang/StringBuilder",
            "<init>",
            "()V",
            false,
        );
        place.load(mw, ctx);
        mw.visit_method_insn(
            opcodes::INVOKEVIRTUAL,
            "java/lang/StringBuilder",
            "append",
            &super::ops::string_builder_append_descriptor(&ty),
            false,
        );
        gen_expr(mw, ctx, body, value);
        mw.visit_method_insn(
            opcodes::INVOKEVIRTUAL,
            "java/lang/StringBuilder",
            "append",
            &super::ops::string_builder_append_descriptor(&rhs),
            false,
        );
        mw.visit_method_insn(
            opcodes::INVOKEVIRTUAL,
            "java/lang/StringBuilder",
            "toString",
            "()Ljava/lang/String;",
            false,
        );
    } else if matches!(op, AssignOp::Plain) {
        super::gen_expr_as(mw, ctx, body, value, &ty);
    } else {
        let shift = matches!(op, AssignOp::Shl | AssignOp::Shr | AssignOp::Ushr);
        let promoted = if shift {
            numeric_promotion(&ty, &Ty::Int)
        } else {
            numeric_promotion(&ty, &rhs)
        }
        .unwrap_or_else(|| ty.clone());
        place.load(mw, ctx);
        coerce(mw, &ty, &promoted);
        gen_expr(mw, ctx, body, value);
        coerce(mw, &rhs, if shift { &Ty::Int } else { &promoted });
        super::ops::emit_assign_op(mw, op, &promoted);
        coerce(mw, &promoted, &ty);
    }
    match &place {
        Place::Local(target_slot, _) => {
            mw.visit_var_insn(store_opcode(&ty), *target_slot);
            if result {
                mw.visit_var_insn(load_opcode(&ty), *target_slot);
            }
        }
        _ => {
            let slot = ctx.alloc_temp(&ty);
            mw.visit_var_insn(store_opcode(&ty), slot);
            place.store(mw, ctx, slot);
            if result {
                mw.visit_var_insn(load_opcode(&ty), slot);
            }
            if !ty.is_primitive() && ty != Ty::Void {
                mw.visit_insn(opcodes::ACONST_NULL);
                mw.visit_var_insn(opcodes::ASTORE, slot);
            }
        }
    }
    place.release_temps(mw);
    true
}

pub(super) fn emit_pre_inc_dec(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    amount: i16,
) {
    if !increment(mw, ctx, body, target, amount, true, false) {
        ctx.writer.visit_error(format!(
            "unresolved increment target: {:?}",
            body.exprs[target]
        ));
    }
}
pub(super) fn emit_post_inc_dec(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    amount: i16,
) {
    if !increment(mw, ctx, body, target, amount, true, true) {
        ctx.writer.visit_error(format!(
            "unresolved increment target: {:?}",
            body.exprs[target]
        ));
    }
}
pub(super) fn emit_inc_dec_for_effect(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    amount: i16,
) -> bool {
    increment(mw, ctx, body, target, amount, false, false)
}
fn increment(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    amount: i16,
    result: bool,
    post: bool,
) -> bool {
    let Some(place) = prepare(mw, ctx, body, target) else {
        return false;
    };
    let ty = place.ty().clone();
    let primitive = unboxing_type(&ty).unwrap_or_else(|| ty.clone());
    let promoted = numeric_promotion(&primitive, &Ty::Int).unwrap_or(Ty::Int);
    place.load(mw, ctx);
    let old = ctx.alloc_temp(&ty);
    mw.visit_var_insn(store_opcode(&ty), old);
    mw.visit_var_insn(load_opcode(&ty), old);
    coerce(mw, &ty, &promoted);
    super::literals::emit_int(mw, amount as i64);
    coerce(mw, &Ty::Int, &promoted);
    super::ops::emit_assign_op(mw, &AssignOp::Add, &promoted);
    // Narrow before boxing (e.g. Byte++) rather than boxing the promoted int.
    coerce(mw, &promoted, &primitive);
    coerce(mw, &primitive, &ty);
    let new = ctx.alloc_temp(&ty);
    mw.visit_var_insn(store_opcode(&ty), new);
    place.store(mw, ctx, new);
    if result {
        mw.visit_var_insn(load_opcode(&ty), if post { old } else { new });
    }
    if !ty.is_primitive() && ty != Ty::Void {
        mw.visit_insn(opcodes::ACONST_NULL);
        mw.visit_var_insn(opcodes::ASTORE, old);
        mw.visit_insn(opcodes::ACONST_NULL);
        mw.visit_var_insn(opcodes::ASTORE, new);
    }
    place.release_temps(mw);
    true
}
