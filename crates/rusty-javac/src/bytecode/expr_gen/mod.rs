mod arrays;
mod assign;
pub(crate) mod branch;
mod calls;
mod convert;
mod literals;
mod ops;
mod patterns;
pub(crate) mod switch;
mod types;
pub(crate) mod values;

use crate::bytecode::codegen::CodegenCtx;
use crate::classfile::{Label, MethodWriter};
use crate::hir::*;
use crate::ty::Ty;
use rust_asm::opcodes;

pub(crate) use arrays::array_load_opcode;
pub(crate) use convert::{cast, coerce, pop_ty, push_default_value};
pub(crate) use types::expr_ty;

pub(crate) fn contains_switch(body: &Body, expr: ExprId) -> bool {
    let mut work = vec![expr];
    while let Some(expr) = work.pop() {
        match &body.exprs[expr] {
            Expr::Switch { .. } => return true,
            Expr::Binary { left, right, .. }
            | Expr::Assign {
                target: left,
                value: right,
                ..
            }
            | Expr::ArrayAccess {
                array: left,
                index: right,
            } => work.extend([*left, *right]),
            Expr::Ternary {
                condition,
                then_expr,
                else_expr,
            } => work.extend([*condition, *then_expr, *else_expr]),
            Expr::MethodCall { target, args, .. } => {
                work.extend(target);
                work.extend(args);
            }
            Expr::NewObject { args, anonymous, .. } => {
                work.extend(args);
                if let Some(info) = anonymous { work.extend(info.enclosing_instance); work.extend(info.super_enclosing_instance); }
            }
            Expr::ConstructorCall { args, .. } => work.extend(args),
            Expr::NewArray {
                dimensions,
                initializer,
                ..
            } => {
                work.extend(dimensions.iter().flatten());
                if let Some(initializer) = initializer {
                    work.extend(&initializer.elements);
                }
            }
            Expr::FieldAccess { target: inner, .. }
            | Expr::Parens(inner)
            | Expr::PostInc(inner)
            | Expr::PostDec(inner)
            | Expr::Unary { operand: inner, .. }
            | Expr::Cast { expr: inner, .. }
            | Expr::Instanceof { expr: inner, .. } => work.push(*inner),
            _ => {}
        }
    }
    false
}

pub(crate) fn constant_expr(
    ctx: &CodegenCtx,
    body: &Body,
    expr_id: ExprId,
) -> Option<crate::hir::constant::ConstantValue> {
    crate::hir::constant::evaluate(body, expr_id, &mut |owner, name| {
        if owner.is_none() && ctx.get_local(ustr::Ustr::from(name)).is_some() {
            return ctx.local_constants.get(&ustr::Ustr::from(name)).cloned();
        }
        match owner {
            Some(owner) => ctx.catalog.constant_value(owner, name),
            None => ctx.catalog.constant_in_scope(ctx.class_name.as_str(), name),
        }
    })
}

pub(crate) fn gen_expr_as(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, expr_id: ExprId, expected: &Ty) {
    let actual = expr_ty(ctx, body, expr_id);
    if !actual.erasure().is_primitive() && !expected.erasure().is_primitive() {
        let mut operand = expr_id;
        while let Expr::Parens(inner) = body.exprs[operand] { operand = inner; }
        if (*expected == Ty::object()
            || ctx.catalog.type_accessible_from(&expected.erasure(), ctx.class_name.as_str()))
            && matches!(body.exprs[operand], Expr::MethodCall { .. })
            && !body.signature_polymorphic_results.contains_key(&operand)
        {
            // A generic result must be cast at most to its assignment target's
            // accessible erasure, not to a narrower instantiated type variable.
            let previous = ctx.target_call_result.replace((body as *const Body as usize, operand, expected.clone()));
            gen_expr(mw, ctx, body, expr_id);
            ctx.target_call_result = previous;
            return;
        }
        if (!ctx.catalog.type_accessible_from(&actual.erasure(), ctx.class_name.as_str())
            || !ctx.catalog.is_reference_assignable(&actual.erasure(), &expected.erasure()))
            && ctx.catalog.type_accessible_from(&expected.erasure(), ctx.class_name.as_str())
            && let Expr::Ternary { condition, then_expr, else_expr } = body.exprs[operand]
        {
            emit_ternary_as(mw, ctx, body, condition, then_expr, else_expr, expected);
            return;
        }
    }
    gen_expr(mw, ctx, body, expr_id);
    coerce(mw, &actual, expected);
}

pub fn gen_expr(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, expr_id: ExprId) {
    if let Some(value) = constant_expr(ctx, body, expr_id) {
        emit_constant(mw, &value);
        return;
    }
    match &body.exprs[expr_id] {
        Expr::IntLiteral(value) => literals::emit_int(mw, *value),
        Expr::LongLiteral(value) => literals::emit_long(mw, *value),
        Expr::FloatLiteral(value) => literals::emit_float(mw, *value),
        Expr::DoubleLiteral(value) => literals::emit_double(mw, *value),
        Expr::BoolLiteral(value) => literals::emit_bool(mw, *value),
        Expr::NullLiteral => mw.visit_insn(opcodes::ACONST_NULL),
        Expr::StringLiteral(value) => mw.visit_ldc_insn_string(value),
        Expr::StringLiteralUnits(units) => mw.visit_ldc_insn_string_units(units),
        Expr::CharLiteral(value) => literals::emit_int(mw, *value as i64),
        Expr::This | Expr::Super => mw.visit_var_insn(opcodes::ALOAD, 0),
        Expr::EnclosingThis(ty) => values::emit_enclosing_this(mw, ctx, ty),
        Expr::QualifiedThis(ty) => values::emit_qualified_this(mw, ctx, ty),
        Expr::QualifiedSuper { owner, .. } => values::emit_qualified_this(mw, ctx, owner),
        Expr::Ident(name) => values::emit_name(mw, ctx, *name),
        Expr::ClassName(_) => push_default_value(mw, &Ty::object()),
        Expr::ConstructorCall {
            owner,
            args,
            enclosing_instance,
        } => {
            let before_super = ctx.before_super;
            ctx.before_super = true;
            let arg_types = args
                .iter()
                .map(|arg| crate::hir::infer::invocation_argument_ty(ctx, body, *arg))
                .collect::<Vec<_>>();
            let constructor = ctx
                .catalog
                .resolve_constructor_for_type(owner, &arg_types);
            let params = constructor
                .as_ref()
                .map(|m| m.params.clone())
                .unwrap_or_else(|| arg_types.clone());
            mw.visit_var_insn(opcodes::ALOAD, 0);
            let hidden = ctx.catalog.local_class(&owner.internal_name());
            let mut descriptor = String::from("(");
            if let Some(info) = &hidden
                && let Some(outer) = &info.enclosing_this_ty
            {
                if let Some(receiver) = enclosing_instance {
                    gen_expr(mw, ctx, body, *receiver);
                    mw.visit_method_insn(
                        opcodes::INVOKESTATIC,
                        "java/util/Objects",
                        "requireNonNull",
                        "(Ljava/lang/Object;)Ljava/lang/Object;",
                        false,
                    );
                    cast(mw, &Ty::object(), outer);
                } else {
                    values::emit_constructor_enclosing_this(mw, ctx, outer);
                }
                descriptor.push_str(&outer.descriptor());
            }
            if let Some(constructor) = constructor {
                let constructor =
                    instantiate_constructor(ctx, body, expr_id, constructor, owner, &arg_types);
                calls::emit_call_args(mw, ctx, body, args, &constructor);
            } else {
                for (arg, expected) in args.iter().zip(&params) {
                    gen_expr(mw, ctx, body, *arg);
                    coerce(mw, &expr_ty(ctx, body, *arg), expected);
                }
            }
            descriptor.push_str(&params.iter().map(Ty::descriptor).collect::<String>());
            if let Some(info) = &hidden {
                for cap in &info.captured_locals {
                    if let Some(slot) = ctx.get_local(cap.name) {
                        mw.visit_var_insn(crate::bytecode::local_var::load_opcode(&cap.ty), slot);
                    } else {
                        values::emit_name(mw, ctx, cap.source_name.unwrap_or(cap.name));
                    }
                    descriptor.push_str(&cap.ty.descriptor());
                }
            }
            descriptor.push_str(")V");
            ctx.emit_constructor_invoke(mw, &owner.internal_name(), &descriptor);
            ctx.before_super = before_super;
        }
        Expr::ClassLiteral(ty) => {
            let wrapper = match ty {
                Ty::Void => Some("Void"),
                Ty::Boolean => Some("Boolean"),
                Ty::Byte => Some("Byte"),
                Ty::Char => Some("Character"),
                Ty::Short => Some("Short"),
                Ty::Int => Some("Integer"),
                Ty::Long => Some("Long"),
                Ty::Float => Some("Float"),
                Ty::Double => Some("Double"),
                _ => None,
            };
            if let Some(wrapper) = wrapper {
                mw.visit_field_insn(
                    opcodes::GETSTATIC,
                    &format!("java/lang/{wrapper}"),
                    "TYPE",
                    "Ljava/lang/Class;",
                );
            } else {
                mw.visit_ldc_insn_type(&ty.internal_name());
            }
        }
        Expr::FieldAccess { target, field } => {
            if !calls::emit_field_access(mw, ctx, body, *target, *field) {
                ctx.writer.visit_error(format!(
                    "unresolved field during bytecode generation: {field}"
                ));
                discard_expr(mw, ctx, body, *target);
                push_default_value(mw, &expr_ty(ctx, body, expr_id));
            }
        }
        Expr::MethodCall {
            target,
            method,
            args,
        } => {
            if !calls::emit_method_call(mw, ctx, body, expr_id, *target, *method, args) {
                ctx.writer.visit_error(format!(
                    "unresolved method during bytecode generation: {method}"
                ));
                if let Some(target) = target {
                    discard_expr(mw, ctx, body, *target);
                }
                for arg in args {
                    discard_expr(mw, ctx, body, *arg);
                }
                push_default_value(mw, &expr_ty(ctx, body, expr_id));
            }
        }
        Expr::Binary { op, left, right } => {
            ops::emit_binary(mw, ctx, body, op.clone(), *left, *right);
        }
        Expr::Switch {
            selector,
            cases,
            ty,
        } => switch::emit_switch_expr(mw, ctx, body, *selector, cases, ty),
        Expr::Ternary {
            condition,
            then_expr,
            else_expr,
        } => emit_ternary(mw, ctx, body, expr_id, *condition, *then_expr, *else_expr),
        Expr::Unary { op, operand } => ops::emit_unary(mw, ctx, body, op, *operand),
        Expr::NewObject { class, args, anonymous } =>
            emit_new_object(mw, ctx, body, expr_id, class, args, anonymous),
        Expr::Parens(inner) => gen_expr(mw, ctx, body, *inner),
        Expr::Cast { ty, expr } => {
            emit_cast_expr(mw, ctx, body, *expr, ty);
        }
        Expr::NewArray {
            element_type,
            dimensions,
            initializer,
        } => arrays::emit_new_array(
            mw,
            ctx,
            body,
            element_type,
            dimensions,
            initializer.as_ref(),
        ),
        Expr::ArrayAccess { array, index } => {
            arrays::emit_array_access(mw, ctx, body, *array, *index)
        }
        Expr::Assign { target, op, value } => {
            assign::emit_assign(mw, ctx, body, *target, op, *value)
        }
        Expr::PostInc(target) => assign::emit_post_inc_dec(mw, ctx, body, *target, 1),
        Expr::PostDec(target) => assign::emit_post_inc_dec(mw, ctx, body, *target, -1),
        Expr::Instanceof { expr, ty, binding, record } => {
            if record.is_some() { patterns::emit_value(mw, ctx, body, expr_id); return; }
            if let Some(name) = binding {
                emit_instanceof_binding(mw, ctx, body, *expr, ty, *name);
                return;
            }
            gen_expr(mw, ctx, body, *expr);
            mw.visit_type_insn(opcodes::INSTANCEOF, &ty.internal_name());
        }
        Expr::Lambda { .. } => crate::bytecode::lambda::emit_invokedynamic(mw, ctx, body, expr_id),
        _ => push_default_value(mw, &expr_ty(ctx, body, expr_id)),
    }
}

#[inline(never)]
fn emit_instanceof_binding(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    expr: ExprId, ty: &Ty, name: ustr::Ustr) {
                // Evaluate in the original scope: the new binding can shadow
                // a field used by the operand itself.
                gen_expr(mw, ctx, body, expr);
                let slot = ctx.alloc_local(name, ty.clone());
                mw.visit_local_variable(name.as_str(), &ty.erasure().descriptor(), slot);
                // The binding is only source-visible on matching paths. Keep
                // its verifier type stable when the boolean result is joined.
                mw.visit_insn(opcodes::ACONST_NULL);
                mw.visit_var_insn(opcodes::ASTORE, slot);
                mw.visit_insn(opcodes::DUP);
                mw.visit_type_insn(opcodes::INSTANCEOF, &ty.internal_name());
                let matched = Label::new(); let done = Label::new();
                mw.visit_jump_insn(opcodes::IFNE, matched);
                mw.visit_insn(opcodes::POP);
                mw.visit_insn(opcodes::ICONST_0);
                mw.visit_jump_insn(opcodes::GOTO, done);
                mw.visit_label(matched);
                mw.visit_type_insn(opcodes::CHECKCAST, &ty.internal_name());
                mw.visit_var_insn(opcodes::ASTORE, slot);
                mw.visit_insn(opcodes::ICONST_1);
                mw.visit_label(done);

}

#[inline(never)]
fn emit_new_object(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, expr_id: ExprId,
    class: &Ty, args: &[ExprId], anonymous: &Option<AnonymousObject>) {
    let inference_site = body.constructor_invocation_site(expr_id, class);
    let class = &inference_site;
    let owner = anonymous
        .as_ref()
        .map(|info| info.class_name.to_string())
        .unwrap_or_else(|| class.internal_name());
    let arg_types = args
        .iter()
        .map(|arg| crate::hir::infer::invocation_argument_ty(ctx, body, *arg))
        .collect::<Vec<_>>();
    let constructor = ctx.catalog.resolve_constructor_for_type_from(
        class,
        &arg_types,
        ctx.class_name.as_str(),
        anonymous.as_ref().is_some_and(|info| !info.is_local),
    );
    let constructor_params = anonymous
        .as_ref()
        .filter(|info| !info.is_local)
        .map(|info| info.constructor_params.clone())
        .or_else(|| constructor.as_ref().map(|ctor| ctor.params.clone()))
        .unwrap_or_else(|| arg_types.clone());
    if anonymous.is_some() { ctx.writer.record_local_type(&owner); }
    mw.visit_type_insn(opcodes::NEW, &owner);
    mw.visit_insn(opcodes::DUP);
    let mut descriptor = String::from("(");
    if let Some(info) = anonymous.as_ref().filter(|info| !info.enclosing_this_is_capture) {
        emit_anonymous_outer(mw, ctx, body, info, &mut descriptor);
    }
    if let Some(enclosing) = anonymous.as_ref().and_then(|info| info.super_enclosing_instance) {
        let ty = expr_ty(ctx, body, enclosing);
        gen_expr(mw, ctx, body, enclosing);
        mw.visit_method_insn(opcodes::INVOKESTATIC, "java/util/Objects", "requireNonNull",
            "(Ljava/lang/Object;)Ljava/lang/Object;", false);
        cast(mw, &Ty::object(), &ty);
        descriptor.push_str(&ty.descriptor());
    }
    if let Some(constructor) = constructor {
        let constructor =
            instantiate_constructor(ctx, body, expr_id, constructor, class, &arg_types);
        calls::emit_call_args(mw, ctx, body, args, &constructor);
    } else {
        for (arg, expected) in args.iter().zip(&constructor_params) {
            gen_expr_as(mw, ctx, body, *arg, expected);
        }
    }
    descriptor.push_str(
        &constructor_params
            .iter()
            .map(Ty::descriptor)
            .collect::<String>(),
    );
    if let Some(info) = anonymous {
        if info.enclosing_this_is_capture {
            emit_anonymous_outer(mw, ctx, body, info, &mut descriptor);
        }
        for capture in &info.captured_locals {
            values::emit_name(mw, ctx, capture.source_name.unwrap_or(capture.name));
            descriptor.push_str(&capture.ty.descriptor());
        }
    }
    descriptor.push_str(")V");
    ctx.emit_constructor_invoke(mw, &owner, &descriptor);
}

fn emit_anonymous_outer(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    info: &AnonymousObject, descriptor: &mut String) {
    if !info.captures_enclosing_this { return; }
    let outer_ty = info.enclosing_this_ty.clone().unwrap_or(Ty::Class(ctx.class_name));
    if let Some(expr) = info.enclosing_instance {
        gen_expr(mw, ctx, body, expr);
        mw.visit_method_insn(opcodes::INVOKESTATIC, "java/util/Objects", "requireNonNull",
            "(Ljava/lang/Object;)Ljava/lang/Object;", false);
        cast(mw, &Ty::object(), &outer_ty);
    } else {
        values::emit_enclosing_this(mw, ctx, &outer_ty);
    }
    descriptor.push_str(&outer_ty.descriptor());
}

#[inline(never)]
fn emit_cast_expr(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, expr: ExprId, to: &Ty) {
    if let Some(actual) = calls::emit_signature_polymorphic_call(mw, ctx, body, expr, Some(to)) {
        cast(mw, &actual, to);
        return;
    }
    let mut operand = expr;
    while let Expr::Parens(inner) = body.exprs[operand] { operand = inner; }
    let reference_call = !to.erasure().is_primitive() && !expr_ty(ctx, body, operand).erasure().is_primitive()
        && matches!(body.exprs[operand], Expr::MethodCall { .. });
    let previous = ctx.erased_call_result;
    if reference_call { ctx.erased_call_result = Some((body as *const Body as usize, operand)); }
    gen_expr(mw, ctx, body, expr);
    ctx.erased_call_result = previous;
    if reference_call {
        mw.visit_type_insn(opcodes::CHECKCAST, &to.erasure().internal_name());
    } else { cast(mw, &expr_ty(ctx, body, expr), to); }
}

fn instantiate_constructor(
    ctx: &CodegenCtx,
    body: &Body,
    expr: ExprId,
    constructor: crate::call_resolver::MethodRef,
    owner: &Ty,
    arguments: &[Ty],
) -> crate::call_resolver::MethodRef {
    let expand = constructor.expands_varargs(&ctx.catalog, arguments);
    if let Some(explicit) = body.explicit_type_arguments.get(&expr)
        && let Ok((mut method, _)) =
            ctx.catalog
                .with_explicit_type_arguments(constructor.clone(), owner, explicit)
    {
        method.is_varargs = expand;
        return method;
    }
    let mut method = ctx.catalog.instantiate(constructor, Some(owner), arguments);
    // Erased array parameters in a generated forwarding constructor must stay
    // fixed arity, even when the source receiver specializes T[] to String[].
    method.is_varargs = expand;
    method
}

pub(crate) fn emit_constant(mw: &mut MethodWriter, value: &crate::hir::constant::ConstantValue) {
    use crate::hir::constant::ConstantValue::*;
    match value {
        Int(v) => literals::emit_int(mw, *v as i64),
        Long(v) => literals::emit_long(mw, *v),
        Float(v) => literals::emit_float(mw, *v),
        Double(v) => literals::emit_double(mw, *v),
        Boolean(v) => literals::emit_bool(mw, *v),
        Char(v) => literals::emit_int(mw, *v as i64),
        String(v) => mw.visit_ldc_insn_string(v),
        StringUnits(v) => mw.visit_ldc_insn_string_units(v),
    }
}

pub(crate) fn discard_expr(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    expr_id: ExprId,
) {
    gen_expr(mw, ctx, body, expr_id);
    pop_ty(mw, &expr_ty(ctx, body, expr_id));
}

pub(crate) fn gen_expr_for_effect(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    expr_id: ExprId,
) {
    if let Some(actual) = calls::emit_signature_polymorphic_call(mw, ctx, body, expr_id, Some(&Ty::Void)) {
        pop_ty(mw, &actual);
        return;
    }
    match &body.exprs[expr_id] {
        Expr::MethodCall { .. } => {
            let previous = ctx.erased_call_result;
            ctx.erased_call_result = Some((body as *const Body as usize, expr_id));
            discard_expr(mw, ctx, body, expr_id);
            ctx.erased_call_result = previous;
        }
        Expr::Assign { target, op, value }
            if assign::emit_assign_for_effect(mw, ctx, body, *target, op, *value) => {}
        Expr::PostInc(target)
        | Expr::Unary {
            op: UnaryOp::PreInc,
            operand: target,
        } if assign::emit_inc_dec_for_effect(mw, ctx, body, *target, 1) => {}
        Expr::PostDec(target)
        | Expr::Unary {
            op: UnaryOp::PreDec,
            operand: target,
        } if assign::emit_inc_dec_for_effect(mw, ctx, body, *target, -1) => {}
        _ => discard_expr(mw, ctx, body, expr_id),
    }
}

pub(crate) fn is_string(ty: &Ty) -> bool {
    ty.is_string()
}

fn emit_ternary(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    expr_id: ExprId,
    condition: ExprId,
    then_expr: ExprId,
    else_expr: ExprId,
) {
    let result_ty = expr_ty(ctx, body, expr_id);
    emit_ternary_as(mw, ctx, body, condition, then_expr, else_expr, &result_ty);
}

fn emit_ternary_as(
    mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    condition: ExprId, then_expr: ExprId, else_expr: ExprId, result_ty: &Ty,
) {
    let else_label = crate::classfile::Label::new();
    let end_label = crate::classfile::Label::new();

    if let Some(crate::hir::constant::ConstantValue::Boolean(value)) =
        constant_expr(ctx, body, condition)
    {
        let selected = if value { then_expr } else { else_expr };
        emit_expr_line(mw, ctx, body, selected);
        gen_expr_as(mw, ctx, body, selected, result_ty);
        return;
    }

    branch::emit_jump_if_false(mw, ctx, body, condition, else_label);
    emit_expr_line(mw, ctx, body, then_expr);
    gen_expr_as(mw, ctx, body, then_expr, result_ty);
    mw.visit_jump_insn(opcodes::GOTO, end_label);
    mw.visit_label(else_label);
    emit_expr_line(mw, ctx, body, else_expr);
    gen_expr_as(mw, ctx, body, else_expr, result_ty);
    mw.visit_label(end_label);
}

fn emit_expr_line(mw: &mut MethodWriter, ctx: &CodegenCtx, body: &Body, expr: ExprId) {
    // Match the historical JDK 8 debug profile, just as bound-reference null
    // checks do. Modern javac added individual conditional-arm positions.
    if ctx.writer.major_version() <= 52 { return; }
    if let Some(line) = body.expr_lines.get(&expr).copied() {
        let label = Label::new();
        mw.visit_label(label);
        mw.visit_line_number(line, label);
    }
}
