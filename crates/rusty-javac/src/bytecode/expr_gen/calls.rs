use crate::bytecode::codegen::CodegenCtx;
use crate::bytecode::expr_gen::{arrays, coerce, expr_ty, gen_expr, literals, values};
use crate::call_resolver::{FieldRef, MethodRef};
use crate::classfile::MethodWriter;
use crate::hir::{Body, ExprId};
use crate::ty::Ty;
use rust_asm::opcodes;
use ustr::Ustr;

enum ReceiverStyle {
    Implicit,
    ExplicitThis,
}

pub(super) fn emit_field_access(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    field: Ustr,
) -> bool {
    if field.as_str() == "length" && matches!(expr_ty(ctx, body, target).erasure(), Ty::Array(_)) {
        gen_expr(mw, ctx, body, target);
        mw.visit_insn(opcodes::ARRAYLENGTH);
        return true;
    }

    if values::static_class_name(body, target).is_none()
        && let Some(reference) = ctx
            .catalog
            .resolve_field_from(&expr_ty(ctx, body, target), field.as_str(), ctx.class_name.as_str())
    {
        let constant = ctx
            .catalog
            .constant_value(&reference.owner, &reference.name);
        let is_static = reference.access_flags & crate::classfile::ACC_STATIC != 0;
        if is_static || constant.is_some() {
            gen_expr(mw, ctx, body, target);
            if !is_static {
                // An instance constant still throws NPE for a null receiver.
                ctx.emit_call_line(mw);
        mw.visit_method_insn(
                    opcodes::INVOKEVIRTUAL,
                    "java/lang/Object",
                    "getClass",
                    "()Ljava/lang/Class;",
                    false,
                );
            }
            mw.visit_insn(opcodes::POP);
            if let Some(value) = constant {
                super::emit_constant(mw, &value);
            } else {
                ctx.emit_get_field_on(
                    mw,
                    true,
                    &reference.owner,
                    &reference.name,
                    &reference.descriptor,
                    Some(&expr_ty(ctx, body, target)),
                );
            }
            return true;
        }
    }

    if let Some(field_ref) = static_field_ref(ctx, body, target, field) {
        ctx.emit_get_field_on(
            mw,
            true,
            &field_ref.owner,
            &field_ref.name,
            &field_ref.descriptor,
            Some(&expr_ty(ctx, body, target)),
        );
        return true;
    }

    if values::is_current_instance(body, target)
        && let Some(ty) = ctx.field_ty(field)
    {
        mw.visit_var_insn(opcodes::ALOAD, 0);
        mw.visit_field_insn(
            opcodes::GETFIELD,
            ctx.class_name.as_str(),
            field.as_str(),
            &ty.descriptor(),
        );
        return true;
    }

    if matches!(expr_ty(ctx, body, target).erasure(), Ty::Class(owner) if owner == ctx.class_name)
        && let Some(ty) = ctx.field_ty(field)
        && !ctx.field_is_static(field)
    {
        gen_expr(mw, ctx, body, target);
        mw.visit_field_insn(
            opcodes::GETFIELD,
            ctx.class_name.as_str(),
            field.as_str(),
            &ty.descriptor(),
        );
        return true;
    }

    if let Some(reference) = ctx
        .catalog
        .resolve_field_from(&expr_ty(ctx, body, target), field.as_str(), ctx.class_name.as_str())
    {
        gen_expr(mw, ctx, body, target);
        coerce(
            mw,
            &expr_ty(ctx, body, target),
            &Ty::class(&reference.owner),
        );
        ctx.emit_get_field_on(
            mw,
            false,
            &reference.owner,
            &reference.name,
            &reference.descriptor,
            Some(&values::receiver_ty(ctx, body, target)),
        );
        if let Some(raw) = crate::ty::descriptor::descriptor_to_ty(&reference.descriptor)
            && raw.erasure() != reference.ty.erasure()
        {
            crate::bytecode::expr_gen::cast(mw, &raw, &reference.ty);
        }
        return true;
    }
    false
}

pub(super) fn emit_method_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    call: ExprId,
    target: Option<ExprId>,
    method: Ustr,
    args: &[ExprId],
) -> bool {
    let previous_line = ctx.active_call_line;
    ctx.active_call_line = body.expr_lines.get(&call).copied();
    let previous = ctx.active_call;
    ctx.active_call = Some((body as *const Body as usize, call));
    let emitted = emit_method_call_inner(mw, ctx, body, call, target, method, args);
    ctx.active_call = previous;
    ctx.active_call_line = previous_line;
    emitted
}

fn emit_method_call_inner(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    call: ExprId, target: Option<ExprId>, method: Ustr, args: &[ExprId]) -> bool {
    if emit_signature_polymorphic_call(mw, ctx, body, call, None).is_some() { return true; }
    if (body.explicit_type_arguments.contains_key(&call)
        || body.expr_types.contains_key(&call)
        || args.iter().any(|arg| {
            if super::contains_switch(body, *arg) { return true; }
            let ty = expr_ty(ctx, body, *arg);
            crate::hir::infer::argument_view(ctx, body, *arg, &ty) != ty
        }))
        && emit_spilled_method_call(mw, ctx, body, call, target, method, args)
    {
        return true;
    }
    if let Some(target) = target {
        if let Some(owner) = values::static_class_name(body, target) {
            return emit_static_method_call(mw, ctx, body, owner, method, args);
        }

        let arg_types = arg_types(ctx, body, args);
        if matches!(expr_ty(ctx, body, target).erasure(), Ty::Class(owner) if owner == ctx.class_name)
        {
            if ctx.method_sig(method).is_some() {
                return emit_current_class_receiver_call(mw, ctx, body, target, method, args);
            }
            return emit_inherited_receiver_call(mw, ctx, body, target, method, args);
        }
        if let Some(method_ref) = ctx.catalog.resolve_instance_method(
            &expr_ty(ctx, body, target),
            method.as_str(),
            &arg_types,
        ) {
            gen_expr(mw, ctx, body, target);
            coerce(
                mw,
                &expr_ty(ctx, body, target),
                &Ty::class(&method_ref.owner),
            );
            emit_call_args(mw, ctx, body, args, &method_ref);
            if emit_qualified_super_invoke(mw, ctx, body, target, &method_ref) {
                emit_instantiated_result(mw, &method_ref, ctx);
                return true;
            }
            if values::is_super(body, target) {
                let owner = expr_ty(ctx, body, target).internal_name();
                ctx.emit_call_line(mw);
        mw.visit_method_insn(
                    opcodes::INVOKESPECIAL,
                    &owner,
                    &method_ref.name,
                    &method_ref.descriptor,
                    ctx.catalog.is_interface(&owner),
                );
                emit_instantiated_result(mw, &method_ref, ctx);
                return true;
            }
            ctx.emit_method_invoke_on(
                mw,
                method_ref.opcode,
                &method_ref.owner,
                &method_ref.name,
                &method_ref.descriptor,
                method_ref.is_interface,
                Some(&values::receiver_ty(ctx, body, target)),
            );
            emit_instantiated_result(mw, &method_ref, ctx);
            return true;
        }

        let recv_ty = expr_ty(ctx, body, target);
        if !ctx.catalog.is_interface(&recv_ty.internal_name())
            && let Some(method_ref) = ctx.catalog.resolve_static_method(
                &recv_ty.internal_name(),
                method.as_str(),
                &arg_types,
            )
            && !method_ref.is_interface
        {
            gen_expr(mw, ctx, body, target);
            mw.visit_insn(opcodes::POP);
            emit_call_args(mw, ctx, body, args, &method_ref);
            ctx.emit_method_invoke_on(
                mw,
                opcodes::INVOKESTATIC,
                &method_ref.owner,
                &method_ref.name,
                &method_ref.descriptor,
                false,
                Some(&expr_ty(ctx, body, target)),
            );
            emit_instantiated_result(mw, &method_ref, ctx);
            return true;
        }

        if values::is_current_instance(body, target) {
            return emit_current_class_call(
                mw,
                ctx,
                body,
                method,
                args,
                ReceiverStyle::ExplicitThis,
            );
        }
    } else if emit_current_class_call(mw, ctx, body, method, args, ReceiverStyle::Implicit)
        || emit_enclosing_static_call(mw, ctx, body, method, args)
        || emit_enclosing_instance_call(mw, ctx, body, method, args)
    {
        return true;
    }

    false
}

/// JLS 15.12.3: these native declarations are invoked with the caller's
/// erased argument descriptors, never an ordinary Object... argument array.
pub(super) fn emit_signature_polymorphic_call(
    mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, mut call: ExprId, result: Option<&Ty>,
) -> Option<Ty> {
    use crate::hir::Expr;
    use crate::bytecode::local_var::{load_opcode, store_opcode};
    while let Expr::Parens(inner) = body.exprs[call] { call = inner; }
    let Expr::MethodCall { target: Some(target), method, args } = &body.exprs[call] else { return None; };
    if !MethodRef::possible_signature_polymorphic_name(method.as_str()) { return None; }
    let receiver = expr_ty(ctx, body, *target);
    if !matches!(receiver.erasure(), Ty::Class(owner) if matches!(owner.as_str(),
        "java/lang/invoke/MethodHandle" | "java/lang/invoke/VarHandle")) { return None; }
    let actual = args.iter().map(|argument| expr_ty(ctx, body, *argument)).collect::<Vec<_>>();
    let method = ctx.catalog.resolve_signature_polymorphic_method(&receiver, method.as_str(), &actual)?;
    let context = result.or_else(|| body.signature_polymorphic_results.get(&call)).unwrap_or(&method.return_ty);
    let result = method.signature_polymorphic_return(context).erasure();
    let parameters = actual.iter().map(|ty| if *ty == Ty::Null {
        Ty::class("java/lang/Void")
    } else { ty.erasure() }).collect::<Vec<_>>();
    // Spill operands so nested switch expressions and calls have an empty
    // operand stack, while preserving Java's receiver/argument evaluation order.
    gen_expr(mw, ctx, body, *target);
    let receiver_slot = ctx.alloc_temp(&Ty::object());
    mw.visit_var_insn(opcodes::ASTORE, receiver_slot);
    let mut values = Vec::new();
    for (argument, parameter) in args.iter().zip(&parameters) {
        super::gen_expr_as(mw, ctx, body, *argument, parameter);
        let slot = ctx.alloc_temp(parameter);
        mw.visit_var_insn(store_opcode(parameter), slot);
        values.push((slot, parameter));
    }
    mw.visit_var_insn(opcodes::ALOAD, receiver_slot);
    for (slot, ty) in values { mw.visit_var_insn(load_opcode(ty), slot); }
    let descriptor = format!("({}){}", parameters.iter().map(Ty::descriptor).collect::<String>(), result.descriptor());
    let previous_line = ctx.active_call_line;
    ctx.active_call_line = body.expr_lines.get(&call).copied();
    ctx.emit_method_invoke_on(mw, method.opcode, &method.owner, &method.name, &descriptor, method.is_interface, Some(&receiver));
    ctx.active_call_line = previous_line;
    Some(result)
}

fn emit_spilled_method_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    call: ExprId,
    target: Option<ExprId>,
    method: Ustr,
    args: &[ExprId],
) -> bool {
    use crate::bytecode::local_var::{load_opcode, store_opcode};
    let actual = arg_types(ctx, body, args);
    let reference = match target {
        Some(target) => {
            if let Some(owner) = values::static_class_name(body, target) {
                ctx.catalog
                    .resolve_static_method(owner, method.as_str(), &actual)
            } else {
                let receiver = expr_ty(ctx, body, target);
                ctx.catalog
                    .resolve_instance_method(&receiver, method.as_str(), &actual)
                    .or_else(|| {
                        ctx.catalog.resolve_static_method(
                            &receiver.internal_name(),
                            method.as_str(),
                            &actual,
                        )
                    })
            }
        }
        None => match ctx.catalog.lookup_unqualified_method(
            &ctx.catalog.symbolic_type(ctx.class_name.as_str()), method.as_str(), &actual) {
            Ok(Some(method)) => Some(method),
            Err(()) => return false,
            Ok(None) => ctx.catalog.enclosing_method(ctx.class_name.as_str(), method.as_str(), &actual),
        },
    };
    let Some(reference) = reference else {
        return false;
    };
    let receiver_type = target.map(|target| expr_ty(ctx, body, target))
        .unwrap_or_else(|| ctx.catalog.symbolic_type(ctx.class_name.as_str()));
    let originals = args.iter().zip(&actual).map(|(argument, ty)| crate::hir::infer::argument_view(ctx, body, *argument, ty)).collect::<Vec<_>>();
    let reference = ctx.catalog.reinfer_call(reference, &receiver_type, &actual, &originals);
    let mut reference = if let Some(arguments) = body.explicit_type_arguments.get(&call) {
        let receiver = target
            .map(|target| expr_ty(ctx, body, target))
            .unwrap_or_else(|| ctx.catalog.symbolic_type(ctx.class_name.as_str()));
        match ctx
            .catalog
            .with_explicit_type_arguments(reference, &receiver, arguments)
        {
            Ok((reference, _)) => reference,
            Err(_) => return false,
        }
    } else {
        reference
    };
    if !body.explicit_type_arguments.contains_key(&call)
        && let Some(target) = body.expr_types.get(&call).or_else(|| {
            ctx.target_call_result
                .as_ref()
                .filter(|(b, id, _)| Some((*b, *id)) == ctx.active_call)
                .map(|(_, _, ty)| ty)
        })
        && let Some((params, result)) = ctx.catalog.method_for_target_with_scope(
            &reference, &receiver_type, &actual, target, None, &body.declared_type_variables,
        )
    {
        reference.return_ty = result;
        if reference.is_varargs
            && let (Some(dst), Some(src)) = (reference.params.last_mut(), params.last())
        {
            *dst = src.clone();
        }
    }
    if let Some(inferred) = body.inferred_invocations.get(&call)
        && inferred.owner == reference.owner && inferred.name == reference.name
        && inferred.descriptor == reference.descriptor {
        reference.params = inferred.params.clone();
        reference.return_ty = inferred.return_ty.clone();
    }
    let is_static = reference.opcode == opcodes::INVOKESTATIC;
    let needs_spill = target.is_some_and(|target| super::contains_switch(body, target))
        || args.iter().any(|arg| super::contains_switch(body, *arg));
    if !needs_spill {
        if !is_static {
            if let Some(target) = target {
                gen_expr(mw, ctx, body, target);
                coerce(mw, &expr_ty(ctx, body, target), &Ty::class(&reference.owner));
            } else {
                values::emit_enclosing_this(mw, ctx, &Ty::class(&reference.owner));
            }
        } else if let Some(target) =
            target.filter(|target| values::static_class_name(body, *target).is_none())
        {
            gen_expr(mw, ctx, body, target);
            mw.visit_insn(opcodes::POP);
        }
        emit_call_args(mw, ctx, body, args, &reference);
        if target.is_some_and(|target| emit_qualified_super_invoke(mw, ctx, body, target, &reference)) {
            // Receiver and arguments were evaluated directly above.
        } else if let Some(target) = target.filter(|target| values::is_super(body, *target)) {
            let owner = expr_ty(ctx, body, target).internal_name();
            ctx.emit_call_line(mw);
            mw.visit_method_insn(
                opcodes::INVOKESPECIAL,
                &owner,
                &reference.name,
                &reference.descriptor,
                ctx.catalog.is_interface(&owner),
            );
        } else {
            ctx.emit_method_invoke_on(
                mw,
                reference.opcode,
                &reference.owner,
                &reference.name,
                &reference.descriptor,
                reference.is_interface,
                target.map(|target| if is_static { expr_ty(ctx, body, target) } else { values::receiver_ty(ctx, body, target) }).as_ref(),
            );
        }
        emit_instantiated_result(mw, &reference, ctx);
        return true;
    }
    let receiver = if !is_static {
        if let Some(target) = target {
            gen_expr(mw, ctx, body, target);
        } else {
            values::emit_enclosing_this(mw, ctx, &Ty::class(&reference.owner));
        }
        let slot = ctx.alloc_temp(&Ty::object());
        mw.visit_var_insn(opcodes::ASTORE, slot);
        Some(slot)
    } else {
        if let Some(target) =
            target.filter(|target| values::static_class_name(body, *target).is_none())
        {
            gen_expr(mw, ctx, body, target);
            mw.visit_insn(opcodes::POP);
        }
        None
    };
    let expanded = reference.expands_varargs(&ctx.catalog, &actual);
    let fixed_count = reference.params.len().saturating_sub(1);
    let mut values = Vec::new();
    let mut array = None;
    let expected = reference.argument_types(&ctx.catalog, &actual);
    for (index, (arg, expected)) in args.iter().zip(&expected).enumerate() {
        if expanded && index == fixed_count {
            let array_ty = reference.params.last().unwrap().erasure();
            let Ty::Array(element) = &array_ty else {
                unreachable!();
            };
            literals::emit_int(mw, (args.len() - fixed_count) as i64);
            if element.is_primitive() {
                mw.visit_new_array(arrays::primitive_array_type_code(element));
            } else {
                mw.visit_type_insn(opcodes::ANEWARRAY, &element.internal_name());
            }
            let slot = ctx.alloc_temp(&array_ty);
            mw.visit_var_insn(opcodes::ASTORE, slot);
            array = Some((slot, (**element).clone()));
        }
        super::gen_expr_as(mw, ctx, body, *arg, expected);
        let ty = expected.erasure();
        let slot = ctx.alloc_temp(&ty);
        mw.visit_var_insn(store_opcode(&ty), slot);
        if let Some((array, element)) = &array {
            mw.visit_var_insn(opcodes::ALOAD, *array);
            literals::emit_int(mw, (index - fixed_count) as i64);
            mw.visit_var_insn(load_opcode(&ty), slot);
            mw.visit_insn(arrays::array_store_opcode(element));
        } else {
            values.push((slot, ty));
        }
    }
    if expanded && array.is_none() {
        // No variable arguments: allocate the empty array after fixed arguments.
        let Ty::Array(element) = reference.params.last().unwrap().erasure() else {
            unreachable!();
        };
        literals::emit_int(mw, 0);
        if element.is_primitive() {
            mw.visit_new_array(arrays::primitive_array_type_code(&element));
        } else {
            mw.visit_type_insn(opcodes::ANEWARRAY, &element.internal_name());
        }
        let slot = ctx.alloc_temp(&Ty::object());
        mw.visit_var_insn(opcodes::ASTORE, slot);
        array = Some((slot, *element));
    }
    if let Some(receiver) = receiver {
        mw.visit_var_insn(opcodes::ALOAD, receiver);
        coerce(
            mw,
            &target
                .map(|target| expr_ty(ctx, body, target))
                .unwrap_or_else(|| Ty::class(&reference.owner)),
            &Ty::class(&reference.owner),
        );
    }
    for (slot, ty) in values {
        mw.visit_var_insn(load_opcode(&ty), slot);
    }
    if let Some((slot, _)) = array {
        mw.visit_var_insn(opcodes::ALOAD, slot);
    }
    if target.is_some_and(|target| emit_qualified_super_invoke(mw, ctx, body, target, &reference)) {
        // Receiver and arguments have already been restored above.
    } else if let Some(target) = target.filter(|target| values::is_super(body, *target)) {
        let owner = expr_ty(ctx, body, target).internal_name();
        ctx.emit_call_line(mw);
        mw.visit_method_insn(
            opcodes::INVOKESPECIAL,
            &owner,
            &reference.name,
            &reference.descriptor,
            ctx.catalog.is_interface(&owner),
        );
    } else {
        ctx.emit_method_invoke_on(
            mw,
            reference.opcode,
            &reference.owner,
            &reference.name,
            &reference.descriptor,
            reference.is_interface,
            target.map(|target| if is_static { expr_ty(ctx, body, target) } else { values::receiver_ty(ctx, body, target) }).as_ref(),
        );
    }
    emit_instantiated_result(mw, &reference, ctx);
    true
}

fn emit_current_class_receiver_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    method: Ustr,
    args: &[ExprId],
) -> bool {
    let types = arg_types(ctx, body, args);
    if let Some(reference) =
        ctx.catalog
            .resolve_instance_method(&expr_ty(ctx, body, target), method.as_str(), &types)
    {
        gen_expr(mw, ctx, body, target);
        emit_call_args(mw, ctx, body, args, &reference);
        ctx.emit_method_invoke(
            mw,
            reference.opcode,
            &reference.owner,
            &reference.name,
            &reference.descriptor,
            reference.is_interface,
        );
        emit_instantiated_result(mw, &reference, ctx);
        return true;
    }
    if !ctx.catalog.is_interface(ctx.class_name.as_str())
        && let Some(reference) =
            ctx.catalog
                .resolve_static_method(ctx.class_name.as_str(), method.as_str(), &types)
        && !reference.is_interface
    {
        gen_expr(mw, ctx, body, target);
        mw.visit_insn(opcodes::POP);
        emit_call_args(mw, ctx, body, args, &reference);
        ctx.emit_method_invoke(
            mw,
            opcodes::INVOKESTATIC,
            &reference.owner,
            &reference.name,
            &reference.descriptor,
            false,
        );
        emit_instantiated_result(mw, &reference, ctx);
        return true;
    }
    let Some(sig) = ctx.method_sig(method) else {
        return false;
    };
    if sig.access_flags & crate::classfile::ACC_STATIC != 0 {
        gen_expr(mw, ctx, body, target);
        mw.visit_insn(opcodes::POP);
        for (arg, param_ty) in args.iter().zip(&sig.params) {
            emit_coerced_arg(mw, ctx, body, *arg, param_ty);
        }
        ctx.emit_method_invoke(
            mw,
            opcodes::INVOKESTATIC,
            ctx.class_name.as_str(),
            method.as_str(),
            &sig.descriptor(),
            ctx.catalog.is_interface(ctx.class_name.as_str()),
        );
        return true;
    }

    gen_expr(mw, ctx, body, target);
    for (arg, param_ty) in args.iter().zip(&sig.params) {
        emit_coerced_arg(mw, ctx, body, *arg, param_ty);
    }
    ctx.emit_method_invoke(
        mw,
        opcodes::INVOKEVIRTUAL,
        ctx.class_name.as_str(),
        method.as_str(),
        &sig.descriptor(),
        false,
    );
    true
}

fn emit_inherited_receiver_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    target: ExprId,
    method: Ustr,
    args: &[ExprId],
) -> bool {
    let arg_types = arg_types(ctx, body, args);
    if let Some(method_ref) =
        ctx.catalog
            .resolve_instance_method(&ctx.catalog.symbolic_type(ctx.class_name.as_str()), method.as_str(), &arg_types)
    {
        gen_expr(mw, ctx, body, target);
        emit_call_args(mw, ctx, body, args, &method_ref);
        ctx.emit_method_invoke_on(
            mw,
            method_ref.opcode,
            &method_ref.owner,
            &method_ref.name,
            &method_ref.descriptor,
            method_ref.is_interface,
            Some(&values::receiver_ty(ctx, body, target)),
        );
        emit_instantiated_result(mw, &method_ref, ctx);
        return true;
    }
    if !ctx.catalog.is_interface(ctx.class_name.as_str())
        && let Some(method_ref) =
            ctx.catalog
                .resolve_static_method(ctx.class_name.as_str(), method.as_str(), &arg_types)
        && !method_ref.is_interface
    {
        gen_expr(mw, ctx, body, target);
        mw.visit_insn(opcodes::POP);
        emit_call_args(mw, ctx, body, args, &method_ref);
        ctx.emit_method_invoke(
            mw,
            opcodes::INVOKESTATIC,
            &method_ref.owner,
            &method_ref.name,
            &method_ref.descriptor,
            false,
        );
        emit_instantiated_result(mw, &method_ref, ctx);
        return true;
    }
    false
}

fn emit_qualified_super_invoke(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    target: ExprId, method: &MethodRef) -> bool {
    let crate::hir::Expr::QualifiedSuper { owner, super_ty } = &body.exprs[target] else { return false; };
    let host = owner.internal_name();
    let parent = super_ty.internal_name();
    if host == ctx.class_name.as_str() {
        ctx.emit_call_line(mw);
        mw.visit_method_insn(opcodes::INVOKESPECIAL, &parent, &method.name, &method.descriptor, false);
    } else if let Some(bridges) = &ctx.bridges
        && let Some((name, desc)) = bridges.borrow_mut().request_lexical_access(&host, &parent,
            &method.name, &method.descriptor, 2, false) {
        ctx.emit_call_line(mw);
        mw.visit_method_insn(opcodes::INVOKESTATIC, &host, &name, &desc, false);
    } else { ctx.writer.visit_error(format!("no enclosing super access in {host}")); }
    true
}

fn emit_enclosing_static_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    method: Ustr,
    args: &[ExprId],
) -> bool {
    let Some(owner) = ctx.enclosing_static_owner else {
        return false;
    };
    let arg_types = arg_types(ctx, body, args);
    let Some(method_ref) =
        ctx.catalog
            .resolve_static_method(owner.as_str(), method.as_str(), &arg_types)
    else {
        return false;
    };

    emit_call_args(mw, ctx, body, args, &method_ref);
    ctx.emit_method_invoke(
        mw,
        opcodes::INVOKESTATIC,
        &method_ref.owner,
        &method_ref.name,
        &method_ref.descriptor,
        method_ref.is_interface,
    );
    emit_instantiated_result(mw, &method_ref, ctx);
    true
}

fn emit_enclosing_instance_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    method: Ustr,
    args: &[ExprId],
) -> bool {
    let arg_types = arg_types(ctx, body, args);
    let Some(method_ref) =
        ctx.catalog
            .enclosing_method(ctx.class_name.as_str(), method.as_str(), &arg_types)
    else {
        return false;
    };
    if method_ref.access_flags & crate::classfile::ACC_STATIC == 0 {
        values::emit_enclosing_this(mw, ctx, &Ty::class(&method_ref.owner));
    }
    emit_call_args(mw, ctx, body, args, &method_ref);
    ctx.emit_method_invoke(
        mw,
        method_ref.opcode,
        &method_ref.owner,
        &method_ref.name,
        &method_ref.descriptor,
        method_ref.is_interface,
    );
    emit_instantiated_result(mw, &method_ref, ctx);
    true
}

pub(super) fn static_field_ref(
    ctx: &CodegenCtx,
    body: &Body,
    target: ExprId,
    field: Ustr,
) -> Option<FieldRef> {
    let owner = values::static_class_name(body, target)?;
    if owner == ctx.class_name.as_str()
        && ctx.field_is_static(field)
        && let Some(ty) = ctx.field_ty(field)
    {
        return Some(FieldRef {
            owner: owner.to_string(),
            name: field.to_string(),
            descriptor: ty.descriptor(),
            ty,
            access_flags: crate::classfile::ACC_STATIC,
        });
    }
    ctx.catalog.resolve_static_field_from(owner, field.as_str(), ctx.class_name.as_str())
}

fn emit_static_method_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    owner: &str,
    method: Ustr,
    args: &[ExprId],
) -> bool {
    let arg_types = arg_types(ctx, body, args);
    let method_ref = ctx
        .catalog
        .resolve_static_method(owner, method.as_str(), &arg_types)
        .or_else(|| {
            if owner != ctx.class_name.as_str() {
                return None;
            }
            ctx.method_sig(method)
                .filter(|sig| sig.access_flags & crate::classfile::ACC_STATIC != 0)
                .map(|sig| {
                    let access_flags = sig.access_flags;
                    MethodRef {
                        owner: owner.to_string(),
                        name: method.to_string(),
                        descriptor: sig.descriptor(),
                        return_ty: sig.return_type,
                        params: sig.params,
                        opcode: opcodes::INVOKESTATIC,
                        is_interface: false,
                        is_varargs: access_flags & crate::classfile::ACC_VARARGS != 0,
                        access_flags,
                    }
                })
        });
    let Some(method_ref) = method_ref else {
        return false;
    };

    emit_call_args(mw, ctx, body, args, &method_ref);
    ctx.emit_method_invoke_on(
        mw,
        opcodes::INVOKESTATIC,
        &method_ref.owner,
        &method_ref.name,
        &method_ref.descriptor,
        method_ref.is_interface,
        Some(&Ty::class(owner)),
    );
    emit_instantiated_result(mw, &method_ref, ctx);
    true
}

fn emit_current_class_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    method: Ustr,
    args: &[ExprId],
    receiver_style: ReceiverStyle,
) -> bool {
    let types = arg_types(ctx, body, args);
    let owner = ctx.catalog.symbolic_type(ctx.class_name.as_str());
    let reference = if matches!(receiver_style, ReceiverStyle::Implicit) {
        match ctx.catalog.lookup_unqualified_method(&owner, method.as_str(), &types) {
            Ok(method) => method,
            Err(()) => return false,
        }
    } else { ctx.catalog.resolve_instance_method(&owner, method.as_str(), &types) };
    if let Some(reference) = reference {
        let is_static = reference.access_flags & crate::classfile::ACC_STATIC != 0;
        if !is_static {
            mw.visit_var_insn(opcodes::ALOAD, 0);
        }
        emit_call_args(mw, ctx, body, args, &reference);
        ctx.emit_method_invoke(
            mw,
            if is_static {
                opcodes::INVOKESTATIC
            } else {
                reference.opcode
            },
            &reference.owner,
            &reference.name,
            &reference.descriptor,
            reference.is_interface,
        );
        emit_instantiated_result(mw, &reference, ctx);
        return true;
    }
    let Some(sig) = ctx.method_sig(method) else {
        return emit_inherited_current_call(mw, ctx, body, method, args);
    };

    let is_static = sig.access_flags & crate::classfile::ACC_STATIC != 0;
    if !is_static {
        mw.visit_var_insn(opcodes::ALOAD, 0);
    } else if matches!(receiver_style, ReceiverStyle::ExplicitThis) {
        return false;
    }

    for (arg, param_ty) in args.iter().zip(&sig.params) {
        emit_coerced_arg(mw, ctx, body, *arg, param_ty);
    }

    ctx.emit_method_invoke(
        mw,
        if is_static {
            opcodes::INVOKESTATIC
        } else {
            opcodes::INVOKEVIRTUAL
        },
        ctx.class_name.as_str(),
        method.as_str(),
        &sig.descriptor(),
        false,
    );
    true
}

fn emit_inherited_current_call(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    method: Ustr,
    args: &[ExprId],
) -> bool {
    let arg_types = arg_types(ctx, body, args);
    let Some(method_ref) = ctx.catalog.resolve_instance_method(
        &Ty::Class(ctx.class_name),
        method.as_str(),
        &arg_types,
    ) else {
        return false;
    };

    mw.visit_var_insn(opcodes::ALOAD, 0);
    emit_call_args(mw, ctx, body, args, &method_ref);
    ctx.emit_call_line(mw);
        mw.visit_method_insn(
        method_ref.opcode,
        &method_ref.owner,
        &method_ref.name,
        &method_ref.descriptor,
        method_ref.is_interface,
    );
    emit_instantiated_result(mw, &method_ref, ctx);
    true
}

fn arg_types(ctx: &CodegenCtx, body: &Body, args: &[ExprId]) -> Vec<Ty> {
    args.iter().map(|arg| crate::hir::infer::invocation_argument_ty(ctx, body, *arg)).collect()
}

pub(super) fn emit_call_args(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    args: &[ExprId],
    method_ref: &MethodRef,
) {
    if method_ref.is_varargs
        && let Some(fixed_count) = method_ref.params.len().checked_sub(1)
        && args.len() >= fixed_count
        && should_expand_varargs(ctx, body, args, method_ref)
        && let Ty::Array(mut element_ty) = method_ref.params[fixed_count].erasure()
    {
        if let Some((_, call_id)) = ctx.active_call
            && !body.explicit_type_arguments.contains_key(&call_id)
            && let Some(target_ty) = ctx
                .target_call_result
                .as_ref()
                .filter(|(b, id, _)| Some((*b, *id)) == ctx.active_call)
                .map(|(_, _, ty)| ty)
                .or_else(|| body.expr_types.get(&call_id))
        {
            let receiver_ty = match &body.exprs[call_id] {
                crate::hir::Expr::MethodCall { target: Some(target), .. } => {
                    values::static_class_name(body, *target)
                        .map(Ty::class)
                        .unwrap_or_else(|| expr_ty(ctx, body, *target))
                }
                _ => ctx.catalog.symbolic_type(ctx.class_name.as_str()),
            };
            let actual = arg_types(ctx, body, args);
            if let Some((params, _)) = ctx.catalog.method_for_target_with_scope(
                method_ref,
                &receiver_ty,
                &actual,
                target_ty,
                None,
                &body.declared_type_variables,
            ) && let Some(Ty::Array(inferred_elem)) = params.get(fixed_count).map(Ty::erasure)
            {
                element_ty = inferred_elem;
            }
        }
        for (arg, param_ty) in args[..fixed_count]
            .iter()
            .zip(&method_ref.params[..fixed_count])
        {
            emit_coerced_arg(mw, ctx, body, *arg, param_ty);
        }
        emit_varargs_array(mw, ctx, body, &args[fixed_count..], &element_ty);
        return;
    }

    for (index, arg) in args.iter().copied().enumerate() {
        if let Some(param_ty) = method_ref.params.get(index) {
            super::gen_expr_as(mw, ctx, body, arg, param_ty);
        } else { gen_expr(mw, ctx, body, arg); }
    }
}

fn emit_coerced_arg(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    arg: ExprId,
    param_ty: &Ty,
) {
    super::gen_expr_as(mw, ctx, body, arg, param_ty);
}

fn should_expand_varargs(
    ctx: &CodegenCtx,
    body: &Body,
    args: &[ExprId],
    method_ref: &MethodRef,
) -> bool {
    if args.len() != method_ref.params.len() {
        return true;
    }
    let Some(last_arg) = args.last().copied() else {
        return true;
    };
    !ctx.catalog.is_reference_assignable(
        &expr_ty(ctx, body, last_arg),
        method_ref.params.last().unwrap(),
    )
}

fn emit_varargs_array(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    args: &[ExprId],
    element_ty: &Ty,
) {
    literals::emit_int(mw, args.len() as i64);
    if element_ty.is_primitive() {
        mw.visit_new_array(arrays::primitive_array_type_code(element_ty));
    } else {
        mw.visit_type_insn(opcodes::ANEWARRAY, &element_ty.internal_name());
    }

    for (index, arg) in args.iter().copied().enumerate() {
        mw.visit_insn(opcodes::DUP);
        literals::emit_int(mw, index as i64);
        super::gen_expr_as(mw, ctx, body, arg, element_ty);
        mw.visit_insn(arrays::array_store_opcode(element_ty));
    }
}

fn emit_instantiated_result(
    mw: &mut MethodWriter,
    method: &MethodRef,
    ctx: &CodegenCtx,
) {
    if ctx.erased_call_result.is_some() && ctx.active_call == ctx.erased_call_result { return; }
    let Some(signature) =
        crate::ty::descriptor::method_descriptor_to_sig(&method.name, &method.descriptor)
    else {
        return;
    };
    let target_ty = ctx
        .target_call_result
        .as_ref()
        .filter(|(body, id, _)| Some((*body, *id)) == ctx.active_call)
        .map(|(_, _, ty)| ty)
        .unwrap_or(&method.return_ty);
    let sig_erasure = signature.return_type.erasure();
    let target_erasure = target_ty.erasure();
    if sig_erasure != target_erasure
        && *target_ty != Ty::Void
        && !ctx.catalog.is_reference_assignable(&sig_erasure, &target_erasure)
    {
        crate::bytecode::expr_gen::cast(mw, &signature.return_type, target_ty);
    }
}
