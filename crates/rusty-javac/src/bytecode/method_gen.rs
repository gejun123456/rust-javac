use crate::bytecode::codegen::CodegenCtx;
use crate::bytecode::expr_gen::push_default_value;
use crate::bytecode::local_var::return_opcode;
use crate::classfile::MethodWriter;
use crate::hir::*;
use crate::ty::Ty;

pub fn gen_method_body(mw: &mut MethodWriter, ctx: &mut CodegenCtx, body: &Body, block: &Block) {
    crate::bytecode::stmt_gen::emit_block(mw, ctx, body, block);
    if !crate::bytecode::stmt_gen::block_returns_or_throws(ctx, body, block) {
        emit_default_return(mw, &ctx.return_ty);
    }
}

fn emit_default_return(mw: &mut MethodWriter, ty: &Ty) {
    push_default_value(mw, ty);
    mw.visit_insn(return_opcode(ty));
}
