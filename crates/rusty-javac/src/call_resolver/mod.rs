mod catalog;
mod platform;

use crate::ty::Ty;
pub use catalog::{ClassCatalog, ClassMetadataProvider, InnerClassMetadata, LoadedClassMetadata, RecordComponentMetadata};
pub(crate) use catalog::{
    BinaryNameIndex,
    ConstructorInference, ConstructorPolyArgument, SourceHeaderBatch, SourceMemberBatch,
    SourceTypeSigBatch,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldRef {
    pub owner: String,
    pub name: String,
    pub descriptor: String,
    pub ty: Ty,
    pub access_flags: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodRef {
    pub owner: String,
    pub name: String,
    pub descriptor: String,
    pub return_ty: Ty,
    pub params: Vec<Ty>,
    pub opcode: u8,
    pub is_interface: bool,
    pub is_varargs: bool,
    pub access_flags: u16,
}

impl MethodRef {
    /// Negative prefilter only. Keep the declaration/owner checks below:
    /// ordinary methods can share these names. Enumerated from JDK 21's
    /// MethodHandle (8) and VarHandle (31) native Object... declarations.
    pub(crate) fn possible_signature_polymorphic_name(name: &str) -> bool {
        matches!(name,
            "invoke" | "invokeExact" | "invokeBasic" | "linkToVirtual" | "linkToStatic"
            | "linkToSpecial" | "linkToInterface" | "linkToNative"
            | "get" | "set" | "getVolatile" | "setVolatile" | "getOpaque" | "setOpaque"
            | "getAcquire" | "setRelease" | "compareAndSet"
            | "compareAndExchange" | "compareAndExchangeAcquire" | "compareAndExchangeRelease"
            | "weakCompareAndSetPlain" | "weakCompareAndSet" | "weakCompareAndSetAcquire" | "weakCompareAndSetRelease"
            | "getAndSet" | "getAndSetAcquire" | "getAndSetRelease"
            | "getAndAdd" | "getAndAddAcquire" | "getAndAddRelease"
            | "getAndBitwiseOr" | "getAndBitwiseOrAcquire" | "getAndBitwiseOrRelease"
            | "getAndBitwiseAnd" | "getAndBitwiseAndAcquire" | "getAndBitwiseAndRelease"
            | "getAndBitwiseXor" | "getAndBitwiseXorAcquire" | "getAndBitwiseXorRelease")
    }

    pub(crate) fn is_signature_polymorphic(&self) -> bool {
        matches!(self.owner.as_str(), "java/lang/invoke/MethodHandle" | "java/lang/invoke/VarHandle")
            && self.access_flags & crate::classfile::ACC_NATIVE != 0
            && self.is_varargs
            && matches!(self.params.as_slice(), [Ty::Array(element)] if **element == Ty::object())
    }

    pub(crate) fn signature_polymorphic_return(&self, context: &Ty) -> Ty {
        if self.return_ty == Ty::object() { context.clone() } else { self.return_ty.clone() }
    }

    pub(crate) fn expands_varargs(&self, catalog: &ClassCatalog, actual: &[Ty]) -> bool {
        self.is_varargs
            && self
                .params
                .last()
                .is_some_and(|param| matches!(param, Ty::Array(_)))
            && actual.len() >= self.params.len() - 1
            && !(actual.len() == self.params.len()
                && catalog
                    .is_reference_assignable(actual.last().unwrap(), &catalog.varargs_array_from_invariant_prefix(self, actual)))
    }

    pub(crate) fn argument_types(&self, catalog: &ClassCatalog, actual: &[Ty]) -> Vec<Ty> {
        let Some(last) = self.params.len().checked_sub(1) else {
            return self.params.clone();
        };
        if self.expands_varargs(catalog, actual)
            && let Ty::Array(element) = &self.params[last]
        {
            self.params[..last]
                .iter()
                .cloned()
                .chain(std::iter::repeat_n(
                    (**element).clone(),
                    actual.len() - last,
                ))
                .collect()
        } else {
            self.params.clone()
        }
    }
}

impl ClassCatalog {
    pub(crate) fn resolve_signature_polymorphic_method(&self, receiver: &Ty, name: &str, args: &[Ty]) -> Option<MethodRef> {
        if !MethodRef::possible_signature_polymorphic_name(name) { return None; }
        if !matches!(receiver.erasure(), Ty::Class(owner) if matches!(owner.as_str(),
            "java/lang/invoke/MethodHandle" | "java/lang/invoke/VarHandle")) { return None; }
        self.resolve_instance_method(receiver, name, args).filter(MethodRef::is_signature_polymorphic)
    }
}

pub fn resolve_class_name(simple_name: &str) -> Option<&'static str> {
    platform::class_name(simple_name)
}

pub fn resolve_internal_class_name(internal_name: &str) -> Option<&'static str> {
    platform::internal_class_name(internal_name)
}

pub fn resolve_import(path: &str, is_wildcard: bool) -> Option<&'static str> {
    let internal_name = path.replace('.', "/");
    if is_wildcard {
        return known_package(internal_name.as_str()).then_some("");
    }
    resolve_internal_class_name(internal_name.as_str())
}

pub fn known_package(package: &str) -> bool {
    platform::package_name(package)
}

pub fn resolve_static_field(owner: &str, name: &str) -> Option<FieldRef> {
    ClassCatalog::platform().resolve_static_field(owner, name)
}

pub fn resolve_instance_method(receiver: &Ty, name: &str, args: &[Ty]) -> Option<MethodRef> {
    ClassCatalog::platform().resolve_instance_method(receiver, name, args)
}
