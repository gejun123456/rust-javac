//! Sealed hierarchy information shared by source lowering and switch coverage.
use crate::hir::*;
use crate::ty::Ty;
use std::collections::HashMap;
use std::sync::Arc;
use ustr::Ustr;

pub(crate) fn infer_permitted_subclasses(types: &mut [TypeDecl]) {
    fn collect(decl: &TypeDecl, children: &mut HashMap<Ustr, Vec<Ty>>) {
        if decl.anonymous.as_ref().is_none_or(|info| info.is_member) {
            for parent in decl.super_class.iter().chain(&decl.interfaces) {
                children
                    .entry(Ustr::from(&parent.internal_name()))
                    .or_default()
                    .push(Ty::Class(decl.name));
            }
        }
        for inner in &decl.inner_types {
            collect(inner, children);
        }
    }
    fn complete(decl: &mut TypeDecl, children: &HashMap<Ustr, Vec<Ty>>) {
        if let Some(permitted) = &mut decl.permitted_subclasses
            && permitted.is_empty()
        {
            permitted.extend(children.get(&decl.name).into_iter().flatten().cloned());
        }
        for inner in &mut decl.inner_types {
            complete(Arc::make_mut(inner), children);
        }
    }
    let mut children = HashMap::new();
    for decl in types.iter() {
        collect(decl, &mut children);
    }
    for decl in types {
        complete(decl, &children);
    }
}
