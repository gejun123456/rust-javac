use super::{gen_expr, push_default_value};
use crate::bytecode::{codegen::CodegenCtx, local_var::{load_opcode, store_opcode}};
use crate::classfile::{Label, MethodWriter};
use crate::hir::{Body, Expr, ExprId, SwitchCase};
use crate::ty::Ty;
use rust_asm::opcodes;
use std::collections::HashMap;

pub(super) type AccessorCache = HashMap<ExprId, (u16, bool)>;

// TransPatterns.processCases factors consecutive record guards into nested
// switches. Only their common, nonnullable test prefixes share accessor calls.
pub(super) fn switch_accessor_cache(mw: &mut MethodWriter, ctx: &mut CodegenCtx,
    body: &Body, cases: &[SwitchCase]) -> AccessorCache {
    struct Step { key: String, pattern: ExprId, value_ty: Ty, test_ty: Ty, nullable: bool }
    struct Plan { root: Ty, steps: Vec<Step> }
    fn flatten(body: &Body, owner: &Ty, record: &crate::hir::RecordPattern,
        prefix: &str, steps: &mut Vec<Step>) {
        let mut nested = Vec::new();
        for component in &record.components {
            let key = format!("{prefix}/{}::{}:{}:{:?}", owner.erasure(), component.name, component.descriptor, component.ty);
            let Expr::Instanceof { ty, record, .. } = &body.exprs[component.pattern] else { unreachable!() };
            steps.push(Step { key: key.clone(), pattern: component.pattern, value_ty: component.ty.clone(),
                test_ty: ty.clone(), nullable: component.allow_null });
            if let Some(record) = record { nested.push((key, ty, record)); }
        }
        for (key, ty, record) in nested { flatten(body, ty, record, &key, steps); }
    }
    let plans: Vec<_> = cases.iter().map(|case| {
        let (test, ty, _, _) = crate::hir::pattern::switch_pattern(body, case)?;
        let Expr::Instanceof { record: Some(record), .. } = &body.exprs[test] else { return None; };
        let mut steps = Vec::new();
        flatten(body, ty, record, "", &mut steps);
        Some(Plan { root: ty.clone(), steps })
    }).collect();
    fn group(mw: &mut MethodWriter, ctx: &mut CodegenCtx, plans: &[Option<Plan>],
        offset: usize, cache: &mut AccessorCache) {
        fn candidate(plan: &Option<Plan>, offset: usize) -> Option<(String, &String)> { plan.as_ref().and_then(|plan| {
            let step = plan.steps.get(offset)?;
            if step.nullable { return None; }
            let primary = if offset == 0 { &plan.root } else { &plan.steps[offset - 1].test_ty };
            Some((primary.erasure().internal_name(), &step.key))
        }) }
        let mut start = 0;
        while start < plans.len() {
            let mut end = start + 1;
            if let Some(key) = candidate(&plans[start], offset) {
                while end < plans.len() && candidate(&plans[end], offset).is_some_and(|other| other == key) { end += 1; }
            }
            if end - start > 1 {
                let ty = &plans[start].as_ref().unwrap().steps[offset].value_ty;
                let slot = ctx.alloc_temp(ty);
                // A failed shared type prefix skips the getter in every case
                // of this group. Initialize its temp for bytecode frame merges.
                push_default_value(mw, ty);
                mw.visit_var_insn(store_opcode(ty), slot);
                for (index, plan) in plans[start..end].iter().enumerate() {
                    cache.insert(plan.as_ref().unwrap().steps[offset].pattern, (slot, index != 0));
                }
                group(mw, ctx, &plans[start..end], offset + 1, cache);
            }
            start = end;
        }
    }
    let mut cache = HashMap::new();
    group(mw, ctx, &plans, 0, &mut cache);
    cache
}

#[inline(never)]
pub(super) fn emit_value(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, pattern: ExprId) {
    let Expr::Instanceof { expr, .. } = body.exprs[pattern] else { unreachable!() };
    // Evaluate before introducing the bindings: a binding may shadow a field
    // used by the operand itself.
    gen_expr(mw, ctx, body, expr);
    let source = ctx.alloc_temp(&Ty::object());
    mw.visit_var_insn(opcodes::ASTORE, source);
    let failed = Label::new(); let done = Label::new();
    emit_case(mw, ctx, body, source, pattern, failed);
    mw.visit_insn(opcodes::ICONST_1);
    mw.visit_jump_insn(opcodes::GOTO, done);
    mw.visit_label(failed);
    mw.visit_insn(opcodes::ICONST_0);
    mw.visit_label(done);
}

#[inline(never)]
pub(super) fn emit_case(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    source: u16, pattern: ExprId, failed: Label) {
    emit_cached_case(mw, ctx, body, source, pattern, failed, &HashMap::new());
}

pub(super) fn emit_cached_case(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body,
    source: u16, pattern: ExprId, failed: Label, cache: &AccessorCache) {
    for (name, ty) in crate::hir::pattern::condition(body, pattern).0 {
        let slot = ctx.alloc_local(name, ty.clone());
        mw.visit_local_variable(name.as_str(), &ty.erasure().descriptor(), slot);
        push_default_value(mw, &ty);
        mw.visit_var_insn(store_opcode(&ty), slot);
    }
    let handler = Label::new(); let done = Label::new();
    emit_match(mw, ctx, body, source, pattern, false, failed, handler, cache);
    mw.visit_jump_insn(opcodes::GOTO, done);
    mw.visit_label(handler);
    let throwable = ctx.alloc_temp(&Ty::class("java/lang/Throwable"));
    mw.visit_var_insn(opcodes::ASTORE, throwable);
    mw.visit_type_insn(opcodes::NEW, "java/lang/MatchException");
    mw.visit_insn(opcodes::DUP);
    mw.visit_var_insn(opcodes::ALOAD, throwable);
    mw.visit_method_insn(opcodes::INVOKEVIRTUAL, "java/lang/Throwable", "toString", "()Ljava/lang/String;", false);
    mw.visit_var_insn(opcodes::ALOAD, throwable);
    mw.visit_method_insn(opcodes::INVOKESPECIAL, "java/lang/MatchException", "<init>", "(Ljava/lang/String;Ljava/lang/Throwable;)V", false);
    mw.visit_insn(opcodes::ATHROW);
    mw.visit_label(done);
}

#[inline(never)]
fn emit_match(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, source: u16,
    pattern: ExprId, allow_null: bool, failed: Label, handler: Label, cache: &AccessorCache) {
    let Expr::Instanceof { ty, binding, record, .. } = &body.exprs[pattern] else { unreachable!() };
    if !ty.is_primitive() && !allow_null {
        mw.visit_var_insn(opcodes::ALOAD, source);
        mw.visit_type_insn(opcodes::INSTANCEOF, &ty.erasure().internal_name());
        mw.visit_jump_insn(opcodes::IFEQ, failed);
    }
    if let Some(name) = binding {
        mw.visit_var_insn(load_opcode(ty), source);
        if !ty.is_primitive() { mw.visit_type_insn(opcodes::CHECKCAST, &ty.erasure().internal_name()); }
        mw.visit_var_insn(store_opcode(ty), ctx.get_local(*name).unwrap());
    }
    if let Some(record) = record {
        mw.visit_var_insn(opcodes::ALOAD, source);
        mw.visit_type_insn(opcodes::CHECKCAST, &ty.erasure().internal_name());
        let receiver = ctx.alloc_temp(ty);
        mw.visit_var_insn(opcodes::ASTORE, receiver);
        emit_components(mw, ctx, body, receiver, ty, record, failed, handler, cache);
    }
}

#[inline(never)]
fn emit_components(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, receiver: u16,
    owner: &Ty, record: &crate::hir::RecordPattern, failed: Label, handler: Label, cache: &AccessorCache) {
    let mut nested = Vec::new();
    for component in &record.components {
        let cached = cache.get(&component.pattern).copied();
        let slot = cached.map(|(slot, _)| slot).unwrap_or_else(|| ctx.alloc_temp(&component.ty));
        if !cached.is_some_and(|(_, reuse)| reuse) {
            let start = Label::new(); let end = Label::new();
            mw.visit_var_insn(opcodes::ALOAD, receiver);
            mw.visit_label(start);
            mw.visit_method_insn(opcodes::INVOKEVIRTUAL, &owner.erasure().internal_name(), component.name.as_str(), &format!("(){}", component.descriptor), false);
            mw.visit_label(end);
            mw.visit_try_catch_block(start, end, handler, Some("java/lang/Throwable"));
            // The generic accessor cast is deliberately outside its exception
            // handler: a polluted generic value throws ClassCastException.
            if !component.ty.is_primitive() { mw.visit_type_insn(opcodes::CHECKCAST, &component.ty.erasure().internal_name()); }
            mw.visit_var_insn(store_opcode(&component.ty), slot);
        }
        if let Expr::Instanceof { ty, record: Some(child), .. } = &body.exprs[component.pattern] {
            mw.visit_var_insn(opcodes::ALOAD, slot);
            mw.visit_type_insn(opcodes::INSTANCEOF, &ty.erasure().internal_name());
            mw.visit_jump_insn(opcodes::IFEQ, failed);
            mw.visit_var_insn(opcodes::ALOAD, slot);
            mw.visit_type_insn(opcodes::CHECKCAST, &ty.erasure().internal_name());
            let typed = ctx.alloc_temp(ty);
            mw.visit_var_insn(opcodes::ASTORE, typed);
            nested.push((typed, ty, child));
        } else {
            emit_match(mw, ctx, body, slot, component.pattern, component.allow_null, failed, handler, cache);
        }
    }
    // javac tests all components at this level before descending into nested
    // record patterns. Accessor side effects therefore have a defined order.
    for (slot, ty, child) in nested { emit_components(mw, ctx, body, slot, ty, child, failed, handler, cache); }
}
