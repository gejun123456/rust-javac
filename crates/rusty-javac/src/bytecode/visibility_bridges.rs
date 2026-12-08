use crate::call_resolver::ClassCatalog;
use crate::classfile::{
    ACC_ABSTRACT, ACC_BRIDGE, ACC_FINAL, ACC_PUBLIC, ACC_STATIC, ACC_SYNTHETIC, ClassFileWriter,
};
use crate::hir::{TypeDecl, TypeDeclKind};
use crate::ty::descriptor::method_descriptor_to_sig;
use rust_asm::opcodes;
use std::collections::HashSet;

// Reflection checks the declaring class of a Method. A public subclass of a
// non-public class therefore needs forwarding bridges for inherited public
// methods, even when their erased descriptors do not change (JDK-6342411).
pub(super) fn emit(
    writer: &mut ClassFileWriter,
    decl: &TypeDecl,
    catalog: &ClassCatalog,
    existing: &mut HashSet<(String, String)>,
) {
    if decl.kind == TypeDeclKind::Interface || decl.access_flags & ACC_PUBLIC == 0 {
        return;
    }
    let Some(parent) = &decl.super_class else {
        return;
    };
    let parent = parent.internal_name();
    if catalog.class_access_flags(&parent) & ACC_PUBLIC != 0 {
        return;
    }
    for method in &decl.methods {
        existing.insert((method.name.to_string(), method.signature.descriptor()));
    }
    for ancestor in catalog.lookup_order(&parent) {
        if catalog.is_interface(ancestor.as_str()) {
            continue;
        }
        for method in catalog.declared_methods(ancestor.as_str()) {
            if method.name == "<init>" || method.name == "<clinit>" {
                continue;
            }
            if !existing.insert((method.name.clone(), method.descriptor.clone())) {
                continue;
            }
            if method.access_flags & ACC_PUBLIC == 0
                || method.access_flags & (ACC_ABSTRACT | ACC_STATIC | ACC_SYNTHETIC | ACC_FINAL)
                    != 0
                || catalog.class_access_flags(&method.owner) & ACC_PUBLIC != 0
            {
                continue;
            }
            let Some(signature) = method_descriptor_to_sig(&method.name, &method.descriptor) else {
                continue;
            };
            let mut mw = writer.visit_method(
                ACC_PUBLIC | ACC_BRIDGE | ACC_SYNTHETIC,
                &method.name,
                &method.descriptor,
            );
            for thrown in catalog.method_throws(&method.owner, &method.name, &method.descriptor) {
                mw.visit_exception(&thrown.erasure().internal_name());
            }
            mw.visit_code();
            mw.visit_var_insn(opcodes::ALOAD, 0);
            let mut slot = 1u16;
            for parameter in &signature.params {
                mw.visit_var_insn(super::local_var::load_opcode(parameter), slot);
                slot += parameter.size() as u16;
            }
            mw.visit_method_insn(
                opcodes::INVOKESPECIAL,
                &parent,
                &method.name,
                &method.descriptor,
                false,
            );
            mw.visit_insn(super::local_var::return_opcode(&signature.return_type));
            mw.visit_maxs(0, 0);
            mw.visit_end(writer);
        }
    }
}
