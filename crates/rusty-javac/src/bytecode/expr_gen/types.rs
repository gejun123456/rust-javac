use crate::bytecode::codegen::CodegenCtx;
use crate::hir::infer::{self, TypeEnvironment};
use crate::hir::*;
use crate::ty::Ty;

pub(crate) fn expr_ty(ctx: &CodegenCtx, body: &Body, expr_id: ExprId) -> Ty {
    infer::expr_ty(ctx, body, expr_id)
}

impl TypeEnvironment for CodegenCtx<'_> {
    fn class_catalog(&self) -> Option<&crate::call_resolver::ClassCatalog> { Some(&self.catalog) }
    fn refine_call(&self, receiver: Option<&Ty>, static_call: bool, name: &str, arguments: &[Ty], originals: &[Ty], result: Ty) -> Ty {
        self.catalog.refine_call_return(self.class_name.as_str(), receiver, static_call, name, arguments, originals, result)
    }
    fn capture_type(&self, ty: Ty, scope: usize, expression: ExprId) -> Ty {
        self.catalog.capture_type(ty, scope, expression)
    }
    fn least_upper_bound(&self, left: &Ty, right: &Ty) -> Ty {
        self.catalog.least_upper_bound(left, right)
    }

    fn local_ty(&self, name: ustr::Ustr) -> Option<Ty> {
        CodegenCtx::local_ty(self, name)
    }

    fn field_ty(&self, name: ustr::Ustr) -> Option<Ty> {
        CodegenCtx::field_ty(self, name).or_else(|| {
            self.catalog
                .resolve_field(&Ty::Class(self.class_name), name.as_str())
                .map(|field| field.ty)
        })
    }

    fn resolve_static_field(&self, owner: &str, name: &str) -> Option<Ty> {
        self.catalog
            .resolve_static_field_from(owner, name, self.class_name.as_str())
            .map(|field| field.ty)
            .or_else(|| {
                if owner != self.class_name.as_str() {
                    return None;
                }
                self.fields
                    .get(&ustr::Ustr::from(name))
                    .filter(|field| field.access_flags & crate::classfile::ACC_STATIC != 0)
                    .map(|field| field.ty.clone())
            })
    }

    fn resolve_instance_method(&self, receiver: &Ty, name: &str, args: &[Ty]) -> Option<Ty> {
        if let Some(method) = self.catalog.resolve_instance_method(receiver, name, args) {
            return Some(method.return_ty);
        }
        if matches!(receiver.erasure(), Ty::Class(owner) if owner == self.class_name) {
            if let Some(sig) = self.method_sig(ustr::Ustr::from(name))
                && sig.access_flags & crate::classfile::ACC_STATIC == 0
            {
                return Some(sig.return_type);
            }
            if let Some(method) =
                self.catalog
                    .resolve_instance_method(&Ty::Class(self.super_name), name, args)
            {
                return Some(method.return_ty);
            }
            if !self.catalog.is_interface(self.class_name.as_str())
                && let Some(sig) = self.method_sig(ustr::Ustr::from(name))
                && sig.access_flags & crate::classfile::ACC_STATIC != 0
            {
                return Some(sig.return_type);
            }
        }
        if !self.catalog.is_interface(&receiver.internal_name())
            && let Some(method) = self
                .catalog
                .resolve_static_method(&receiver.internal_name(), name, args)
                .filter(|m| !m.is_interface)
        {
            return Some(method.return_ty);
        }
        None
    }

    fn resolve_instance_field(&self, receiver: &Ty, name: &str) -> Option<Ty> {
        self.catalog
            .resolve_field_from(receiver, name, self.class_name.as_str())
            .map(|field| field.ty)
    }

    fn resolve_static_method(&self, owner: &str, name: &str, args: &[Ty]) -> Option<Ty> {
        self.catalog
            .resolve_static_method(owner, name, args)
            .map(|method| method.return_ty)
            .or_else(|| {
                (owner == self.class_name.as_str()).then(|| {
                    self.method_sig(ustr::Ustr::from(name))
                        .filter(|sig| sig.access_flags & crate::classfile::ACC_STATIC != 0)
                        .map(|sig| sig.return_type)
                })?
            })
    }

    fn resolve_current_method(&self, name: ustr::Ustr, _args: &[Ty]) -> Option<Ty> {
        if let Some(method) = self
            .catalog
            .resolve_instance_method(&self.this_ty(), name.as_str(), _args)
            .or_else(|| {
                self.catalog
                    .resolve_static_method(self.class_name.as_str(), name.as_str(), _args)
            })
        {
            return Some(method.return_ty);
        }
        if let Some(method) =
            self.catalog
                .enclosing_method(self.class_name.as_str(), name.as_str(), _args)
        {
            return Some(method.return_ty);
        }
        self.method_sig(name)
            .map(|sig| sig.return_type)
            .or_else(|| {
                self.catalog
                    .resolve_instance_method(&Ty::Class(self.super_name), name.as_str(), _args)
                    .map(|method| method.return_ty)
                    .or_else(|| {
                        self.enclosing_static_owner.and_then(|owner| {
                            self.catalog
                                .resolve_static_method(owner.as_str(), name.as_str(), _args)
                                .map(|method| method.return_ty)
                        })
                    })
                    .or_else(|| {
                        self.outer_this.as_ref().and_then(|outer_this| {
                            self.catalog
                                .resolve_instance_method(&outer_this.ty, name.as_str(), _args)
                                .map(|method| method.return_ty)
                        })
                    })
            })
    }

    fn this_ty(&self) -> Ty {
        self.catalog.symbolic_type(self.class_name.as_str())
    }

    fn super_ty(&self) -> Ty {
        self.catalog.symbolic_super_type(self.class_name.as_str(), self.super_name.as_str())
    }
}
