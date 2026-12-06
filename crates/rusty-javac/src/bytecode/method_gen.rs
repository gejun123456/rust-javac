use crate::bytecode::codegen::CodegenCtx;
use crate::bytecode::expr_gen::push_default_value;
use crate::bytecode::local_var::return_opcode;
use crate::classfile::MethodWriter;
use crate::hir::*;
use crate::ty::Ty;

pub fn gen_method_body(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, block: &Block) {
    crate::bytecode::stmt_gen::emit_block(mw, ctx, body, block);
    if !crate::bytecode::stmt_gen::block_returns_or_throws(ctx, body, block) {
        emit_default_return(mw, &ctx.return_ty, ctx.method_end_line);
    }
}

fn emit_default_return(mw: &mut MethodWriter, ty: &Ty, end_line: Option<u16>) {
    if *ty == Ty::Void
        && let Some(line) = end_line
    {
        let label = crate::classfile::Label::new();
        mw.visit_label(label);
        mw.visit_line_number(line, label);
    }
    push_default_value(mw, ty);
    mw.visit_insn(return_opcode(ty));
}
