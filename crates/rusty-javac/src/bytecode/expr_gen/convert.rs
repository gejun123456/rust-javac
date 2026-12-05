use crate::classfile::MethodWriter;
use crate::ty::Ty;
use crate::ty::check::{boxing_type, unboxing_type};
use rust_asm::opcodes;

pub(crate) fn coerce(mw: &mut MethodWriter, from: &Ty, to: &Ty) {
    if from == to {
        return;
    }

    if emit_numeric_conversion(mw, from, to) {
        return;
    }

    if emit_boxing_conversion(mw, from, to) {
        return;
    }

    if to.erasure().is_primitive()
        && let Some(unboxed) = emit_unboxing_conversion(mw, from)
    {
        emit_numeric_conversion(mw, &unboxed, to);
        return;
    }

    if matches!(
        from,
        Ty::TypeVar(..) | Ty::Wildcard(Some(_)) | Ty::Intersection(_)
    ) {
        if to.erasure().is_primitive() {
            if let Some(boxed) = boxing_type(&to.erasure())
                && let Some(name) = checkcast_target(&boxed)
            {
                mw.visit_type_insn(opcodes::CHECKCAST, &name);
                if let Some(unboxed) = emit_unboxing_conversion(mw, &boxed) {
                    emit_numeric_conversion(mw, &unboxed, to);
                }
            }
            return;
        }
        if to.erasure() != Ty::object()
            && let Some(name) = checkcast_target(to)
        {
            mw.visit_type_insn(opcodes::CHECKCAST, &name);
        }
    }
}

pub(crate) fn cast(mw: &mut MethodWriter, from: &Ty, to: &Ty) {
    if from == to {
        return;
    }

    if emit_numeric_conversion(mw, from, to) {
        return;
    }

    if emit_boxing_conversion(mw, from, to) {
        return;
    }

    if to.erasure().is_primitive() {
        if let Some(unboxed) = emit_unboxing_conversion(mw, from) {
            emit_numeric_conversion(mw, &unboxed, to);
        } else if let Some(boxed) = boxing_type(&to.erasure()) {
            if let Some(name) = checkcast_target(&boxed) {
                mw.visit_type_insn(opcodes::CHECKCAST, &name);
                emit_unboxing_conversion(mw, &boxed);
            }
        }
        return;
    }

    if let Some(name) = checkcast_target(to) {
        mw.visit_type_insn(opcodes::CHECKCAST, &name);
    }
}

fn emit_numeric_conversion(mw: &mut MethodWriter, from: &Ty, to: &Ty) -> bool {
    if matches!(to.erasure(), Ty::Byte | Ty::Short | Ty::Char)
        && matches!(from.erasure(), Ty::Long | Ty::Float | Ty::Double)
    {
        emit_numeric_conversion(mw, from, &Ty::Int);
        emit_numeric_conversion(mw, &Ty::Int, to);
        return true;
    }
    match (from.erasure(), to.erasure()) {
        (Ty::Byte | Ty::Short | Ty::Char | Ty::Int, Ty::Int) => true,
        (Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean, Ty::Long) => {
            mw.visit_insn(opcodes::I2L);
            true
        }
        (Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean, Ty::Float) => {
            mw.visit_insn(opcodes::I2F);
            true
        }
        (Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean, Ty::Double) => {
            mw.visit_insn(opcodes::I2D);
            true
        }
        (Ty::Long, Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean) => {
            mw.visit_insn(opcodes::L2I);
            true
        }
        (Ty::Long, Ty::Float) => {
            mw.visit_insn(opcodes::L2F);
            true
        }
        (Ty::Long, Ty::Double) => {
            mw.visit_insn(opcodes::L2D);
            true
        }
        (Ty::Float, Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean) => {
            mw.visit_insn(opcodes::F2I);
            true
        }
        (Ty::Float, Ty::Long) => {
            mw.visit_insn(opcodes::F2L);
            true
        }
        (Ty::Float, Ty::Double) => {
            mw.visit_insn(opcodes::F2D);
            true
        }
        (Ty::Double, Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean) => {
            mw.visit_insn(opcodes::D2I);
            true
        }
        (Ty::Double, Ty::Long) => {
            mw.visit_insn(opcodes::D2L);
            true
        }
        (Ty::Double, Ty::Float) => {
            mw.visit_insn(opcodes::D2F);
            true
        }
        (Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean, Ty::Byte) => {
            mw.visit_insn(opcodes::I2B);
            true
        }
        (Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean, Ty::Char) => {
            mw.visit_insn(opcodes::I2C);
            true
        }
        (Ty::Int | Ty::Byte | Ty::Short | Ty::Char | Ty::Boolean, Ty::Short) => {
            mw.visit_insn(opcodes::I2S);
            true
        }
        _ => false,
    }
}

fn emit_boxing_conversion(mw: &mut MethodWriter, from: &Ty, to: &Ty) -> bool {
    let mut source = from.erasure();
    let Some(mut wrapper) = boxing_type(&source) else {
        return false;
    };
    if !matches!(
        to.erasure(),
        Ty::Class(_) | Ty::TypeVar(..) | Ty::Wildcard(_)
    ) {
        return false;
    }

    // Assignment contexts additionally allow an integral constant to narrow
    // before boxing to Byte, Short, or Character. Validation checks its range.
    if let Some(target) = unboxing_type(&to.erasure()) {
        if target != source {
            emit_numeric_conversion(mw, &source, &target);
            source = target;
            wrapper = boxing_type(&source).unwrap();
        }
    }

    let Ty::Class(owner) = wrapper else {
        return false;
    };
    mw.visit_method_insn(
        opcodes::INVOKESTATIC,
        owner.as_str(),
        "valueOf",
        &format!("({})L{};", source.descriptor(), owner.as_str()),
        false,
    );
    true
}

fn emit_unboxing_conversion(mw: &mut MethodWriter, from: &Ty) -> Option<Ty> {
    let unboxed = unboxing_type(&from.erasure())?;
    let (owner, method, descriptor) = match &unboxed {
        Ty::Boolean => ("java/lang/Boolean", "booleanValue", "()Z"),
        Ty::Byte => ("java/lang/Byte", "byteValue", "()B"),
        Ty::Char => ("java/lang/Character", "charValue", "()C"),
        Ty::Short => ("java/lang/Short", "shortValue", "()S"),
        Ty::Int => ("java/lang/Integer", "intValue", "()I"),
        Ty::Long => ("java/lang/Long", "longValue", "()J"),
        Ty::Float => ("java/lang/Float", "floatValue", "()F"),
        Ty::Double => ("java/lang/Double", "doubleValue", "()D"),
        _ => return None,
    };
    mw.visit_method_insn(opcodes::INVOKEVIRTUAL, owner, method, descriptor, false);
    Some(unboxed)
}

fn checkcast_target(ty: &Ty) -> Option<String> {
    match ty.erasure() {
        Ty::Class(name) => Some(name.to_string()),
        Ty::Array(_) => Some(ty.erasure().descriptor()),
        _ => None,
    }
}

pub(crate) fn pop_ty(mw: &mut MethodWriter, ty: &Ty) {
    if matches!(ty, Ty::Void) {
        return;
    }

    mw.visit_insn(if ty.size() == 2 {
        opcodes::POP2
    } else {
        opcodes::POP
    });
}

pub(crate) fn push_default_value(mw: &mut MethodWriter, ty: &Ty) {
    match ty {
        Ty::Void => {}
        Ty::Long => mw.visit_insn(opcodes::LCONST_0),
        Ty::Float => mw.visit_insn(opcodes::FCONST_0),
        Ty::Double => mw.visit_insn(opcodes::DCONST_0),
        Ty::Class(_) | Ty::Array(_) | Ty::TypeVar(..) | Ty::Wildcard(_) | Ty::Intersection(_) => {
            mw.visit_insn(opcodes::ACONST_NULL);
        }
        _ => mw.visit_insn(opcodes::ICONST_0),
    }
}
