use crate::bytecode::codegen::CodegenCtx;
use crate::bytecode::expr_gen::{expr_ty, gen_expr};
use crate::classfile::{Label, MethodWriter};
use crate::hir::{Body, Expr, ExprId, Stmt, StmtId, SwitchCase};
use crate::ty::Ty;
use rust_asm::opcodes;
use ustr::Ustr;

pub(super) fn emit_switch_expr(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    selector: ExprId,
    cases: &[SwitchCase],
    result_ty: &Ty,
) {
    let slot = ctx.alloc_temp(result_ty);
    emit_switch(
        mw,
        ctx,
        body,
        selector,
        cases,
        SwitchUse::Expression(result_ty.clone(), slot),
    );
    mw.visit_var_insn(crate::bytecode::local_var::load_opcode(result_ty), slot);
}

pub(crate) fn emit_switch_stmt(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    selector: ExprId,
    cases: &[SwitchCase],
) {
    emit_switch(mw, ctx, body, selector, cases, SwitchUse::Statement);
}

enum SwitchUse {
    Expression(Ty, u16),
    Condition(Label, Label),
    Statement,
}

pub(super) fn emit_switch_condition(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    selector: ExprId,
    cases: &[SwitchCase],
    yes: Label,
    no: Label,
) {
    emit_switch(
        mw,
        ctx,
        body,
        selector,
        cases,
        SwitchUse::Condition(yes, no),
    );
}

fn emit_switch(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    selector: ExprId,
    cases: &[SwitchCase],
    switch_use: SwitchUse,
) {
    let saved_locals = ctx.locals.clone();
    let saved_types = ctx.local_types.clone();
    let saved_constants = ctx.local_constants.clone();
    let selector_ty = expr_ty(ctx, body, selector);
    let enum_selector = !is_integral_switch_ty(&selector_ty)
        && (has_enum_case_labels(body, cases)
            || ctx
                .catalog
                .is_subtype(&selector_ty.internal_name(), "java/lang/Enum"));
    if cases.iter().any(|case| matches!(case, SwitchCase::Case { is_pattern: true, .. })) {
        emit_type_switch(mw, ctx, body, selector, cases, switch_use);
    } else if classic_enum_owner(ctx, body, &selector_ty, cases)
        .is_some_and(|owner| emit_enum_switch(mw, ctx, body, selector, cases, &owner, &switch_use)) {
        // Enum dispatch emitted above; restore the enclosing scopes below.
    } else if is_string_ty(&selector_ty)
        || (!selector_ty.is_primitive() && !is_integral_switch_ty(&selector_ty) && !enum_selector)
    {
        emit_text_switch(
            mw,
            ctx,
            body,
            selector,
            cases,
            switch_use,
            TextSwitchKind::String,
        );
    } else if !is_integral_switch_ty(&selector_ty)
        && (has_enum_case_labels(body, cases)
            || ctx
                .catalog
                .is_subtype(&selector_ty.internal_name(), "java/lang/Enum"))
    {
        emit_text_switch(
            mw,
            ctx,
            body,
            selector,
            cases,
            switch_use,
            if ctx.catalog.class_access_flags(&selector_ty.internal_name()) & crate::classfile::ACC_ENUM != 0 { TextSwitchKind::EnumName } else { TextSwitchKind::EnumIdentity },
        );
    } else {
        emit_int_switch(mw, ctx, body, selector, cases, switch_use);
    }
    ctx.locals = saved_locals;
    ctx.local_types = saved_types;
    ctx.local_constants = saved_constants;
}

fn classic_enum_owner(ctx: &CodegenCtx, body: &Body, ty: &Ty, cases: &[SwitchCase]) -> Option<String> {
    if !ctx.catalog.is_subtype(&ty.erasure().internal_name(), "java/lang/Enum")
        || cases.iter().any(|case| matches!(case, SwitchCase::Case { pattern, .. } if enum_case_key(body, *pattern).is_none())) {
        return None;
    }
    let method = ctx.catalog.resolve_static_method(&ty.erasure().internal_name(), "values", &[])?;
    let Ty::Array(element) = method.return_ty.erasure() else { return None; };
    let owner = element.internal_name();
    (ctx.catalog.class_access_flags(&owner) & crate::classfile::ACC_ENUM != 0).then_some(owner)
}

fn emit_enum_switch(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, selector: ExprId,
    cases: &[SwitchCase], owner: &str, switch_use: &SwitchUse) -> bool {
    let Some(bridges) = ctx.bridges.clone() else { return false; };
    let constants = cases.iter().filter_map(|case| match case {
        SwitchCase::Case { pattern, .. } => enum_case_key(body, *pattern), _ => None,
    }).collect::<Vec<_>>();
    let dispatch = bridges.borrow_mut().enum_dispatch(&ctx.catalog, ctx.class_name.as_str(), owner, &constants);
    let end = Label::new();let labels = case_labels(cases);
    let exhaustive = body.exhaustive_switch_selectors.contains(&selector);
    let missing_default = missing_default_label(cases, switch_use)
        .or_else(|| (exhaustive && default_index(cases).is_none()).then(Label::new));
    let default = default_index(cases).and_then(|index| labels[index]).or(missing_default).unwrap_or(end);
    // Loading the map precedes evaluation of the selector, as in javac.
    if let Some((helper, field)) = &dispatch.cache { mw.visit_field_insn(opcodes::GETSTATIC, helper, field, "[I"); }
    gen_expr(mw, ctx, body, selector);
    mw.visit_method_insn(opcodes::INVOKEVIRTUAL, owner, "ordinal", "()I", false);
    if dispatch.cache.is_some() { mw.visit_insn(opcodes::IALOAD); }
    let mut keys = dispatch.keys.into_iter();
    let mut pairs = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        if matches!(case, SwitchCase::Case { .. })
            && let (Some(key), Some(label)) = (keys.next(), labels[index]) { pairs.push((key, label)); }
    }
    pairs.sort_by_key(|(key, _)| *key);mw.visit_lookup_switch(default, &pairs);
    emit_case_bodies(mw, ctx, body, cases, &labels, end, switch_use, None);
    emit_missing_default(mw, ctx, missing_default, switch_use, exhaustive);mw.visit_label(end);true
}

#[inline(never)]
fn emit_type_switch(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    selector: ExprId,
    cases: &[SwitchCase],
    switch_use: SwitchUse,
) {
    let end_label = Label::new();
    let labels = case_labels(cases);
    let exhaustive = body.exhaustive_switch_selectors.contains(&selector);
    let missing_default = missing_default_label(cases, &switch_use)
        .or_else(|| (exhaustive && default_index(cases).is_none()).then(Label::new));
    let default_target = default_index(cases).and_then(|index| labels[index]).or(missing_default).unwrap_or(end_label);
    let selector_ty = expr_ty(ctx, body, selector);
    let selector_slot = ctx.alloc_temp(&selector_ty);
    gen_expr(mw, ctx, body, selector);
    mw.visit_var_insn(opcodes::ASTORE, selector_slot);
    if let Some(target) = null_index(body, cases).and_then(|index| labels[index]) {
        mw.visit_var_insn(opcodes::ALOAD, selector_slot);
        mw.visit_jump_insn(opcodes::IFNULL, target);
    } else {
        let not_null = Label::new();
        mw.visit_var_insn(opcodes::ALOAD, selector_slot);
        mw.visit_jump_insn(opcodes::IFNONNULL, not_null);
        mw.visit_type_insn(opcodes::NEW, "java/lang/NullPointerException");mw.visit_insn(opcodes::DUP);
        mw.visit_method_insn(opcodes::INVOKESPECIAL, "java/lang/NullPointerException", "<init>", "()V", false);
        mw.visit_insn(opcodes::ATHROW);mw.visit_label(not_null);
    }
    let mut bindings = vec![Vec::new(); cases.len()];
    let accessor_cache = super::patterns::switch_accessor_cache(mw, ctx, body, cases);
    for (index, case) in cases.iter().enumerate() {
        let Some(label) = labels[index] else { continue; };
        let SwitchCase::Case { pattern, .. } = case else { continue; };
        if let Some((test, ty, binding, guard)) = crate::hir::pattern::switch_pattern(body, case) {
            let next_case = Label::new();
            if matches!(body.exprs[test], Expr::Instanceof { record: Some(_), .. }) {
                super::patterns::emit_cached_case(mw, ctx, body, selector_slot, test, next_case, &accessor_cache);
            } else {
            mw.visit_var_insn(opcodes::ALOAD, selector_slot);
            mw.visit_type_insn(opcodes::INSTANCEOF, &ty.erasure().internal_name());
            mw.visit_jump_insn(opcodes::IFEQ, next_case);
            if let Some(name) = binding {
                let slot = ctx.alloc_local(name, ty.clone());
                mw.visit_var_insn(opcodes::ALOAD, selector_slot);
                mw.visit_type_insn(opcodes::CHECKCAST, &ty.erasure().internal_name());
                mw.visit_var_insn(opcodes::ASTORE, slot);
            }
            }
            if let Some(guard) = guard { crate::bytecode::expr_gen::branch::emit_jump_if_false(mw, ctx, body, guard, next_case); }
            bindings[index] = crate::hir::pattern::condition(body, *pattern).0.into_iter()
                .filter_map(|(name, ty)| ctx.locals.get(&name).copied().map(|slot| (name, slot, ty))).collect();
            mw.visit_jump_insn(opcodes::GOTO, label);
            mw.visit_label(next_case);
        } else if !matches!(body.exprs[*pattern], Expr::NullLiteral) {
            if is_integral_switch_ty(&selector_ty) {
                mw.visit_var_insn(opcodes::ALOAD, selector_slot);
                crate::bytecode::expr_gen::coerce(mw, &selector_ty, &Ty::Int);
                gen_expr(mw, ctx, body, *pattern);
                crate::bytecode::expr_gen::coerce(mw, &expr_ty(ctx, body, *pattern), &Ty::Int);
                mw.visit_jump_insn(opcodes::IF_ICMPEQ, label);
            } else {
                let kind = if selector_ty.is_string() { TextSwitchKind::String }
                    else if ctx.catalog.class_access_flags(&selector_ty.internal_name()) & crate::classfile::ACC_ENUM != 0 { TextSwitchKind::EnumName }
                    else { TextSwitchKind::EnumIdentity };
                emit_text_case_test(mw, ctx, body, selector_slot, *pattern, kind, label);
            }
        }
    }
    mw.visit_jump_insn(opcodes::GOTO, default_target);
    emit_case_bodies(mw, ctx, body, cases, &labels, end_label, &switch_use, Some(&bindings));
    emit_missing_default(mw, ctx, missing_default, &switch_use, exhaustive);
    mw.visit_label(end_label);
}

fn emit_int_switch(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    selector: ExprId,
    cases: &[SwitchCase],
    switch_use: SwitchUse,
) {
    let end_label = Label::new();
    let labels = case_labels(cases);
    let exhaustive = body.exhaustive_switch_selectors.contains(&selector);
    let missing_default = missing_default_label(cases, &switch_use)
        .or_else(|| (exhaustive && default_index(cases).is_none()).then(Label::new));
    let default_target = default_index(cases)
        .and_then(|index| labels[index])
        .or(missing_default)
        .unwrap_or(end_label);

    let case_count = cases
        .iter()
        .filter(|case| matches!(case, SwitchCase::Case { pattern, .. } if !matches!(body.exprs[*pattern], Expr::NullLiteral)))
        .count();
    let mut lookup_pairs = int_lookup_pairs(body, cases, &labels);
    let raw_selector_ty = expr_ty(ctx, body, selector);
    let selector_reference =
        null_index(body, cases)
            .and_then(|index| labels[index])
            .map(|target| {
                let slot = ctx.alloc_temp(&raw_selector_ty);
                gen_expr(mw, ctx, body, selector);
                mw.visit_var_insn(opcodes::ASTORE, slot);
                mw.visit_var_insn(opcodes::ALOAD, slot);
                mw.visit_jump_insn(opcodes::IFNULL, target);
                slot
            });

    if case_count == 0 && selector_reference.is_some() {
        mw.visit_jump_insn(opcodes::GOTO, default_target);
    } else if lookup_pairs.len() == case_count {
        if let Some(slot) = selector_reference {
            mw.visit_var_insn(opcodes::ALOAD, slot);
        } else {
            gen_expr(mw, ctx, body, selector);
        }
        crate::bytecode::expr_gen::coerce(mw, &raw_selector_ty, &Ty::Int);
        lookup_pairs.sort_by_key(|(key, _)| *key);
        mw.visit_lookup_switch(default_target, &lookup_pairs);
    } else {
        let selector_slot = ctx.alloc_temp(&Ty::Int);
        if let Some(slot) = selector_reference {
            mw.visit_var_insn(opcodes::ALOAD, slot);
        } else {
            gen_expr(mw, ctx, body, selector);
        }
        crate::bytecode::expr_gen::coerce(mw, &raw_selector_ty, &Ty::Int);
        mw.visit_var_insn(opcodes::ISTORE, selector_slot);
        for (index, case) in cases.iter().enumerate() {
            let SwitchCase::Case { pattern, .. } = case else {
                continue;
            };
            if matches!(body.exprs[*pattern], Expr::NullLiteral) {
                continue;
            }
            let Some(label) = labels[index] else {
                continue;
            };
            mw.visit_var_insn(opcodes::ILOAD, selector_slot);
            gen_expr(mw, ctx, body, *pattern);
            crate::bytecode::expr_gen::coerce(mw, &expr_ty(ctx, body, *pattern), &Ty::Int);
            mw.visit_jump_insn(opcodes::IF_ICMPEQ, label);
        }
        mw.visit_jump_insn(opcodes::GOTO, default_target);
    }
    emit_case_bodies(mw, ctx, body, cases, &labels, end_label, &switch_use, None);
    emit_missing_default(mw, ctx, missing_default, &switch_use, exhaustive);
    mw.visit_label(end_label);
}

#[derive(Clone, Copy)]
enum TextSwitchKind {
    String,
    EnumName,
    EnumIdentity,
}

fn emit_text_switch(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    selector: ExprId,
    cases: &[SwitchCase],
    switch_use: SwitchUse,
    kind: TextSwitchKind,
) {
    let end_label = Label::new();
    let labels = case_labels(cases);
    let exhaustive = body.exhaustive_switch_selectors.contains(&selector);
    let missing_default = missing_default_label(cases, &switch_use)
        .or_else(|| (exhaustive && default_index(cases).is_none()).then(Label::new));
    let default_target = default_index(cases)
        .and_then(|index| labels[index])
        .or(missing_default)
        .unwrap_or(end_label);
    let selector_ty = expr_ty(ctx, body, selector).erasure();
    let selector_slot = ctx.alloc_temp(&selector_ty);

    gen_expr(mw, ctx, body, selector);
    mw.visit_var_insn(
        crate::bytecode::local_var::store_opcode(&selector_ty),
        selector_slot,
    );
    if let Some(target) = null_index(body, cases).and_then(|index| labels[index]) {
        mw.visit_var_insn(opcodes::ALOAD, selector_slot);
        mw.visit_jump_insn(opcodes::IFNULL, target);
    } else {
        // A switch on String/Enum throws NullPointerException when the selector is
        // null, even when there are no non-default case labels (JLS 14.11).
        let not_null = Label::new();
        mw.visit_var_insn(
            crate::bytecode::local_var::load_opcode(&selector_ty),
            selector_slot,
        );
        mw.visit_jump_insn(opcodes::IFNONNULL, not_null);
        mw.visit_type_insn(opcodes::NEW, "java/lang/NullPointerException");
        mw.visit_insn(opcodes::DUP);
        mw.visit_method_insn(
            opcodes::INVOKESPECIAL,
            "java/lang/NullPointerException",
            "<init>",
            "()V",
            false,
        );
        mw.visit_insn(opcodes::ATHROW);
        mw.visit_label(not_null);
    }
    for (index, case) in cases.iter().enumerate() {
        let Some(label) = labels[index] else {
            continue;
        };
        let SwitchCase::Case { pattern, .. } = case else {
            continue;
        };
        if matches!(body.exprs[*pattern], Expr::NullLiteral) {
            continue;
        }
        emit_text_case_test(mw, ctx, body, selector_slot, *pattern, kind, label);
    }
    mw.visit_jump_insn(opcodes::GOTO, default_target);

    emit_case_bodies(mw, ctx, body, cases, &labels, end_label, &switch_use, None);
    emit_missing_default(mw, ctx, missing_default, &switch_use, exhaustive);
    mw.visit_label(end_label);
}

fn emit_text_case_test(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    selector_slot: u16,
    pattern: ExprId,
    kind: TextSwitchKind,
    label: Label,
) {
    mw.visit_var_insn(opcodes::ALOAD, selector_slot);
    if matches!(kind, TextSwitchKind::EnumIdentity) {
        gen_expr(mw, ctx, body, pattern);
        mw.visit_jump_insn(opcodes::IF_ACMPEQ, label);
        return;
    }
    match kind {
        TextSwitchKind::EnumName => {
            mw.visit_method_insn(
                opcodes::INVOKEVIRTUAL,
                "java/lang/Enum",
                "name",
                "()Ljava/lang/String;",
                false,
            );
            let Some(key) = enum_case_key(body, pattern) else {
                mw.visit_insn(opcodes::POP);
                return;
            };
            mw.visit_ldc_insn_string(&key);
        }
        TextSwitchKind::String => { gen_expr(mw, ctx, body, pattern); }
        TextSwitchKind::EnumIdentity => unreachable!(),
    }
    mw.visit_method_insn(
        opcodes::INVOKEVIRTUAL,
        "java/lang/String",
        "equals",
        "(Ljava/lang/Object;)Z",
        false,
    );
    mw.visit_jump_insn(opcodes::IFNE, label);
}

fn emit_case_bodies(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    cases: &[SwitchCase],
    labels: &[Option<Label>],
    end_label: Label,
    switch_use: &SwitchUse,
    bindings: Option<&[Vec<(Ustr, u16, Ty)>]>,
) {
    let pattern_names = bindings.into_iter().flatten().flatten().map(|(name, _, _)| *name).collect::<std::collections::HashSet<_>>();
    let pattern_slots = bindings.into_iter().flatten().flatten().map(|(_, slot, _)| *slot).collect::<std::collections::HashSet<_>>();
    let break_target = ctx.control_target(end_label);
    ctx.break_labels.push(break_target);
    if let SwitchUse::Expression(ty, slot) = switch_use {
        ctx.yield_targets
            .push(crate::bytecode::codegen::YieldTarget {
                control: break_target,
                ty: ty.clone(),
                slot: *slot,
                branches: None,
            });
    }
    if let SwitchUse::Condition(yes, no) = switch_use {
        ctx.yield_targets
            .push(crate::bytecode::codegen::YieldTarget {
                control: break_target,
                ty: Ty::Boolean,
                slot: 0,
                branches: Some((*yes, *no)),
            });
    }
    for (index, case) in cases.iter().enumerate() {
        if let Some(bindings) = bindings {
            for name in &pattern_names {
                if ctx.locals.get(name).is_some_and(|slot| pattern_slots.contains(slot)) {
                    ctx.locals.remove(name); ctx.local_types.remove(name); ctx.local_constants.remove(name);
                }
            }
            for (name, slot, ty) in &bindings[index] { ctx.locals.insert(*name, *slot); ctx.local_types.insert(*name, ty.clone()); }
        }
        if let Some(label) = labels[index] {
            mw.visit_label(label);
        }
        emit_case_body(mw, ctx, body, case, end_label, switch_use);
    }
    // A normally completing final colon group exits the statement; it must
    // not fall into an exhaustive switch's synthetic missing-match handler.
    if matches!(switch_use, SwitchUse::Statement) {
        mw.visit_jump_insn(opcodes::GOTO, end_label);
    }
    ctx.break_labels.pop();
    if !matches!(switch_use, SwitchUse::Statement) {
        ctx.yield_targets.pop();
    }
}

fn emit_case_body(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    body: &Body,
    case: &SwitchCase,
    end_label: Label,
    switch_use: &SwitchUse,
) {
    let mut exits = false;
    for stmt in case_stmts(case) {
        if exits {
            if let Stmt::LocalVar(var) = &body.stmts[*stmt] {
                // Later colon cases share the lexical scope even when this
                // declaration's initializer is unreachable on the current path.
                let slot = ctx.alloc_local(var.name, var.ty.clone());
                mw.visit_local_variable(var.name.as_str(), &var.ty.erasure().descriptor(), slot);
            }
            continue;
        }
        crate::bytecode::stmt_gen::gen_stmt(mw, ctx, body, *stmt);
        if crate::bytecode::stmt_gen::stmt_definitely_exits(ctx, body, *stmt) {
            exits = true;
        }
    }
    if matches!(switch_use, SwitchUse::Statement)
        && case_is_arrow(case)
        && !exits
        && !case_definitely_exits(body, case)
    {
        mw.visit_jump_insn(opcodes::GOTO, end_label);
    }
}

fn missing_default_label(cases: &[SwitchCase], switch_use: &SwitchUse) -> Option<Label> {
    if !matches!(switch_use, SwitchUse::Statement) && default_index(cases).is_none() {
        Some(Label::new())
    } else {
        None
    }
}

fn emit_missing_default(
    mw: &mut MethodWriter,
    ctx: &CodegenCtx,
    missing_default: Option<Label>,
    switch_use: &SwitchUse,
    exhaustive: bool,
) {
    if let Some(label) = missing_default.filter(|_| exhaustive || !matches!(switch_use, SwitchUse::Statement)) {
        mw.visit_label(label);
        // An exhaustive enum switch can still miss a constant after separate
        // recompilation. Its implicit default completes abruptly (JLS 15.28).
        let modern = ctx.writer.major_version() >= 65;
        let exception = if modern { "java/lang/MatchException" } else { "java/lang/IncompatibleClassChangeError" };
        mw.visit_type_insn(opcodes::NEW, exception);
        mw.visit_insn(opcodes::DUP);
        let descriptor = if modern {
            mw.visit_insn(opcodes::ACONST_NULL);
            mw.visit_insn(opcodes::ACONST_NULL);
            "(Ljava/lang/String;Ljava/lang/Throwable;)V"
        } else { "()V" };
        mw.visit_method_insn(opcodes::INVOKESPECIAL, exception, "<init>", descriptor, false);
        mw.visit_insn(opcodes::ATHROW);
    }
}

fn case_labels(cases: &[SwitchCase]) -> Vec<Option<Label>> {
    cases.iter().map(|_| Some(Label::new())).collect()
}

fn int_lookup_pairs(
    body: &Body,
    cases: &[SwitchCase],
    labels: &[Option<Label>],
) -> Vec<(i32, Label)> {
    cases
        .iter()
        .enumerate()
        .filter_map(|(index, case)| match case {
            SwitchCase::Case { pattern, .. } => {
                let label = labels[index]?;
                int_case_key(body, *pattern).map(|key| (key, label))
            }
            SwitchCase::Default { .. } => None,
        })
        .collect()
}

fn int_case_key(body: &Body, pattern: ExprId) -> Option<i32> {
    match &body.exprs[pattern] {
        Expr::IntLiteral(value) => i32::try_from(*value).ok(),
        Expr::CharLiteral(value) => Some(*value as i32),
        Expr::Parens(inner) | Expr::Cast { expr: inner, .. } => int_case_key(body, *inner),
        Expr::Unary {
            op: crate::hir::UnaryOp::Neg,
            operand,
        } => int_case_key(body, *operand).and_then(|v| v.checked_neg()),
        _ => None,
    }
}

fn enum_case_key(body: &Body, pattern: ExprId) -> Option<String> {
    match &body.exprs[pattern] {
        Expr::Ident(name) => Some(name.to_string()),
        Expr::FieldAccess { field, .. } => Some(field.to_string()),
        _ => None,
    }
}

fn has_enum_case_labels(body: &Body, cases: &[SwitchCase]) -> bool {
    cases.iter().any(|case| {
        matches!(
            case,
            SwitchCase::Case { pattern, .. } if enum_case_key(body, *pattern).is_some()
        )
    })
}

fn default_index(cases: &[SwitchCase]) -> Option<usize> {
    cases
        .iter()
        .position(|case| matches!(case, SwitchCase::Default { .. }))
}

fn null_index(body: &Body, cases: &[SwitchCase]) -> Option<usize> {
    cases.iter().position(|case| matches!(case, SwitchCase::Case { pattern, .. } if matches!(body.exprs[*pattern], Expr::NullLiteral)))
}

fn case_stmts(case: &SwitchCase) -> &[StmtId] {
    match case {
        SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. } => body,
    }
}

fn case_is_arrow(case: &SwitchCase) -> bool {
    match case {
        SwitchCase::Case { is_arrow, .. } | SwitchCase::Default { is_arrow, .. } => *is_arrow,
    }
}

fn case_definitely_exits(body: &Body, case: &SwitchCase) -> bool {
    case_stmts(case)
        .last()
        .map(|stmt| {
            matches!(
                body.stmts[*stmt],
                Stmt::Return(_) | Stmt::Throw(_) | Stmt::Yield(_) | Stmt::Break(_)
            )
        })
        .unwrap_or(false)
}

fn is_string_ty(ty: &Ty) -> bool {
    ty.is_string()
}

fn is_integral_switch_ty(ty: &Ty) -> bool {
    let unboxed = crate::ty::check::unboxing_type(&ty.erasure()).unwrap_or_else(|| ty.erasure());
    unboxed.is_integral()
}
