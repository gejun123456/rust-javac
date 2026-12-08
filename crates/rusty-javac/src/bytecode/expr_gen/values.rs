use crate::bytecode::codegen::CodegenCtx;
use crate::bytecode::expr_gen::convert::push_default_value;
use crate::classfile::MethodWriter;
use crate::hir::{Body, Expr, ExprId};
use crate::ty::Ty;
use rust_asm::opcodes;
use ustr::Ustr;

pub(super) fn emit_class_literal(mw: &mut MethodWriter, ty: &Ty) {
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

pub(crate) fn emit_name(mw: &mut MethodWriter, ctx: &mut CodegenCtx, name: Ustr) {
    if let Some(slot) = ctx.get_local(name) {
        if let Some(ty) = ctx.local_ty(name) {
            mw.visit_var_insn(crate::bytecode::local_var::load_opcode(&ty), slot);
        }
    } else if let Some(field) = ctx
        .catalog
        .resolve_field(&ctx.catalog.symbolic_type(ctx.class_name.as_str()), name.as_str())
    {
        let is_static = field.access_flags & crate::classfile::ACC_STATIC != 0;
        if !is_static {
            mw.visit_var_insn(opcodes::ALOAD, 0);
        }
        emit_get_field_casted(mw, ctx, is_static, &field);
    } else if !ctx.fields.contains_key(&name)
        && let Some(capture) = ctx
            .captured_locals
            .iter()
            .find(|cap| cap.source_name == Some(name))
    {
        if let Some(slot) = ctx.get_local(capture.name) {
            mw.visit_var_insn(crate::bytecode::local_var::load_opcode(&capture.ty), slot);
        } else {
            mw.visit_var_insn(opcodes::ALOAD, 0);
            ctx.emit_get_field(
                mw,
                false,
                ctx.class_name.as_str(),
                capture.name.as_str(),
                &capture.ty.descriptor(),
            );
        }
    } else if let Some(field) = ctx
        .catalog
        .enclosing_field(ctx.class_name.as_str(), name.as_str())
    {
        let is_static = field.access_flags & crate::classfile::ACC_STATIC != 0;
        if !is_static {
            emit_enclosing_field_this(mw, ctx, &field);
        }
        emit_get_field_casted_on(mw, ctx, is_static, &field,
            is_static.then(|| Ty::class(&field.owner)).as_ref());
    } else if let Some(ty) = ctx.field_ty(name) {
        if ctx.field_is_static(name) {
            mw.visit_field_insn(
                opcodes::GETSTATIC,
                ctx.class_name.as_str(),
                name.as_str(),
                &ty.descriptor(),
            );
        } else if let Some(outer_field) = ctx.outer_fields.get(&name)
            && outer_field.access_flags & crate::classfile::ACC_STATIC != 0
        {
            let owner = ctx
                .outer_this
                .as_ref()
                .map(|outer_this| outer_this.ty.internal_name())
                .or_else(|| ctx.enclosing_static_owner.map(|owner| owner.to_string()));
            let Some(owner) = owner else {
                push_default_value(mw, &ty);
                return;
            };
            ctx.emit_get_field(
                mw,
                true,
                &owner,
                outer_field.name.as_str(),
                &outer_field.ty.descriptor(),
            );
        } else if let Some(outer_field) = ctx.outer_fields.get(&name)
            && let Some(outer_this) = &ctx.outer_this
        {
            mw.visit_var_insn(opcodes::ALOAD, 0);
            mw.visit_field_insn(
                opcodes::GETFIELD,
                ctx.class_name.as_str(),
                outer_this.field_name.as_str(),
                &outer_this.ty.descriptor(),
            );
            ctx.emit_get_field(
                mw,
                false,
                &outer_this.ty.internal_name(),
                outer_field.name.as_str(),
                &outer_field.ty.descriptor(),
            );
        } else if let Some(owner) = ctx.enclosing_static_owner
            && let Some(field_ref) = ctx
                .catalog
                .resolve_lexical_static_field(owner.as_str(), name.as_str())
        {
            ctx.emit_get_field(
                mw,
                true,
                &field_ref.owner,
                &field_ref.name,
                &field_ref.descriptor,
            );
        } else {
            mw.visit_var_insn(opcodes::ALOAD, 0);
            mw.visit_field_insn(
                opcodes::GETFIELD,
                ctx.class_name.as_str(),
                name.as_str(),
                &ty.descriptor(),
            );
        }
    } else if let Some(field) = ctx
        .catalog
        .resolve_field(&ctx.catalog.symbolic_type(ctx.class_name.as_str()), name.as_str())
    {
        let is_static = field.access_flags & crate::classfile::ACC_STATIC != 0;
        if !is_static {
            mw.visit_var_insn(opcodes::ALOAD, 0);
        }
        emit_get_field_casted(mw, ctx, is_static, &field);
    } else if let Some(outer_this) = &ctx.outer_this
        && let Some(field) = ctx.catalog.resolve_field(&outer_this.ty, name.as_str())
    {
        if field.access_flags & crate::classfile::ACC_STATIC != 0 {
            emit_get_field_casted(mw, ctx, true, &field);
        } else {
            mw.visit_var_insn(opcodes::ALOAD, 0);
            mw.visit_field_insn(
                opcodes::GETFIELD,
                ctx.class_name.as_str(),
                outer_this.field_name.as_str(),
                &outer_this.ty.descriptor(),
            );
            emit_get_field_casted(mw, ctx, false, &field);
        }
    } else {
        ctx.writer.visit_error(format!(
            "unresolved variable during bytecode generation: {name}"
        ));
        push_default_value(mw, &Ty::Int);
    }
}

pub(crate) fn emit_enclosing_field_this(mw: &mut MethodWriter, ctx: &mut CodegenCtx, field: &crate::call_resolver::FieldRef) {
    let mut receiver = ctx.catalog.enclosing_instance(ctx.class_name.as_str());
    let mut visited = std::collections::HashSet::new();
    while let Some(ty) = receiver {
        let owner = ty.internal_name();
        if !visited.insert(owner.clone()) { break; }
        if ctx.catalog.resolve_field(&ty, &field.name).is_some_and(|member| member.owner == field.owner) {
            emit_qualified_this(mw, ctx, &ty);
            return;
        }
        receiver = ctx.catalog.enclosing_instance(&owner);
    }
    ctx.writer.visit_error(format!("no enclosing instance containing field {}.{}", field.owner, field.name));
}

pub(crate) fn emit_enclosing_this(mw: &mut MethodWriter, ctx: &mut CodegenCtx, ty: &Ty) {
    emit_enclosing_this_impl(mw, ctx, ty, ctx.before_super, false);
}

pub(crate) fn emit_constructor_enclosing_this(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    ty: &Ty,
) {
    emit_enclosing_this_impl(mw, ctx, ty, true, false);
}

pub(crate) fn emit_qualified_this(mw: &mut MethodWriter, ctx: &mut CodegenCtx, ty: &Ty) {
    if ty.internal_name() == ctx.class_name.as_str() {
        mw.visit_var_insn(opcodes::ALOAD, 0);
        return;
    }
    emit_enclosing_this_impl(mw, ctx, ty, false, true);
}

pub(super) fn receiver_ty(ctx: &CodegenCtx, body: &Body, id: ExprId) -> Ty {
    match &body.exprs[id] {
        Expr::This | Expr::Super => ctx.catalog.symbolic_type(ctx.class_name.as_str()),
        Expr::QualifiedSuper { owner, .. } | Expr::QualifiedThis(owner) => owner.clone(),
        Expr::Parens(inner) => receiver_ty(ctx, body, *inner),
        _ => super::expr_ty(ctx, body, id),
    }
}

fn emit_enclosing_this_impl(
    mw: &mut MethodWriter,
    ctx: &mut CodegenCtx,
    ty: &Ty,
    before_super: bool,
    exact: bool,
) {
    let mut owner = ctx.class_name.to_string();
    if (before_super
        || exact
        || !ctx
            .catalog
            .is_reference_assignable(&Ty::Class(ctx.class_name), ty))
        && let Some(slot) = ctx.get_local(Ustr::from("this$0"))
        && let Some(outer) = ctx.local_ty(Ustr::from("this$0"))
    {
        mw.visit_var_insn(opcodes::ALOAD, slot);
        owner = outer.internal_name();
    } else {
        mw.visit_var_insn(opcodes::ALOAD, 0);
    }
    let wanted = ty.internal_name();
    let mut visited = std::collections::HashSet::new();
    while (if exact {
        owner != wanted
    } else {
        !ctx.catalog.is_reference_assignable(&Ty::class(&owner), ty)
    }) && visited.insert(owner.clone())
    {
        let outer = if owner == ctx.class_name.as_str() {
            ctx.outer_this
                .as_ref()
                .map(|o| (o.field_name.to_string(), o.ty.clone()))
        } else {
            ctx.catalog
                .declared_field(&owner, "this$0")
                .map(|f| (f.name, f.ty))
        };
        let Some((field, outer_ty)) = outer else {
            ctx.writer.visit_error(format!(
                "no enclosing instance of {wanted} in {}",
                ctx.class_name
            ));
            return;
        };
        ctx.emit_get_field(mw, false, &owner, &field, &outer_ty.descriptor());
        owner = outer_ty.internal_name();
    }
}

pub(super) fn is_current_instance(body: &Body, expr_id: ExprId) -> bool {
    matches!(body.exprs[expr_id], Expr::This)
}

fn emit_get_field_casted(
    mw: &mut MethodWriter,
    ctx: &CodegenCtx,
    is_static: bool,
    field: &crate::call_resolver::FieldRef,
) {
    emit_get_field_casted_on(mw, ctx, is_static, field, None);
}

fn emit_get_field_casted_on(mw: &mut MethodWriter, ctx: &CodegenCtx, is_static: bool,
    field: &crate::call_resolver::FieldRef, receiver: Option<&Ty>) {
    ctx.emit_get_field_on(mw, is_static, &field.owner, &field.name, &field.descriptor, receiver);
    let erased = field.ty.erasure();
    if field.descriptor != erased.descriptor() && matches!(erased, Ty::Class(_) | Ty::Array(_)) {
        mw.visit_type_insn(opcodes::CHECKCAST, &erased.internal_name());
    }
}

pub(super) fn is_super(body: &Body, expr_id: ExprId) -> bool {
    matches!(body.exprs[expr_id], Expr::Super)
}

pub(super) fn static_class_name(body: &Body, expr_id: ExprId) -> Option<&str> {
    match &body.exprs[expr_id] {
        Expr::ClassName(name) => Some(name.as_str()),
        _ => None,
    }
}
