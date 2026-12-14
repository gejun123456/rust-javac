use crate::call_resolver::platform;
use crate::call_resolver::{FieldRef, MethodRef};
use crate::hir::constant::ConstantValue;
use crate::ty::check::{boxing_type, is_assignable, unboxing_type};
use crate::ty::descriptor::{descriptor_to_ty, method_descriptor_to_sig};
use crate::ty::{MethodSig, Ty};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, RwLock};
use ustr::{Ustr, UstrMap, UstrSet};

mod constructors;
pub(crate) use constructors::{ConstructorPolyArgument, ConstructorInference};

const ACC_PRIVATE: u16 = 0x0002;
const ACC_STATIC: u16 = 0x0008;
const ACC_BRIDGE: u16 = 0x0040;
const ACC_VARARGS: u16 = 0x0080;
const ACC_SYNTHETIC: u16 = 0x1000;
const OBJECT_CLASS: &str = "java/lang/Object";

#[derive(Clone, Copy)]
enum CaptureSite {
    Expression(usize, crate::hir::ExprId),
    InvocationUpper(crate::ty::TypeVariableId),
}
impl CaptureSite {
    fn name(self) -> Ustr {
        Ustr::from(&match self {
            Self::Expression(scope, expression) => format!("{scope:x}:{expression:?}"),
            Self::InvocationUpper(id) => format!("invocation-upper:{}", id.identity_order()),
        })
    }
}

#[derive(Default)]
struct DeferredApplicabilityMemo {
    depth: usize,
    results: HashMap<(usize, Option<Ustr>, crate::ty::types::DeferredInvocation, Ty, Option<Vec<crate::ty::TypeVariableId>>), Option<Ty>>,
}

thread_local! {
    static DEFERRED_APPLICABILITY: std::cell::RefCell<DeferredApplicabilityMemo> = Default::default();
}

struct DeferredApplicabilityQuery;
impl DeferredApplicabilityQuery {
    fn enter() -> Self {
        DEFERRED_APPLICABILITY.with(|state| {
            let mut state = state.borrow_mut();
            if state.depth == 0 { state.results.clear(); }
            state.depth += 1;
        });
        Self
    }
}
impl Drop for DeferredApplicabilityQuery {
    fn drop(&mut self) {
        DEFERRED_APPLICABILITY.with(|state| {
            let mut state = state.borrow_mut();
            state.depth -= 1;
            if state.depth == 0 { state.results.clear(); }
        });
    }
}

#[derive(Debug, Clone)]
pub struct InnerClassMetadata {
    pub name: String,
    pub outer_name: Option<String>,
    pub inner_name: Option<String>,
    pub access_flags: u16,
}

#[derive(Debug, Clone)]
pub struct RecordComponentMetadata {
    pub name: String,
    pub ty: Ty,
    pub descriptor: String,
}

#[derive(Debug, Clone)]
pub struct LoadedClassMetadata {
    pub generic_parents: Vec<Ty>,
    pub generic_parent_enclosing_types: Vec<(String, Vec<Ty>)>,
    pub access_flags: u16,
    pub internal_name: String,
    pub is_interface: bool,
    pub super_class: Option<String>,
    pub interfaces: Vec<String>,
    pub type_parameters: Vec<Ustr>,
    pub class_type_parameters: Vec<crate::ty::TypeParam>,
    pub fields: Vec<(String, String, Ty, u16)>,
    pub constants: Vec<(String, ConstantValue)>,
    pub annotation_retention: Option<String>,
    pub annotation_targets: Option<Vec<String>>,
    pub declaration_annotations: Vec<String>,
    pub preview_feature: bool,
    pub preview_members: Vec<(String, String)>,
    pub repeatable_container: Option<String>,
    pub annotation_defaults: Vec<String>,
    pub inner_classes: Vec<InnerClassMetadata>,
    pub permitted_subclasses: Option<Vec<String>>,
    pub record_components: Option<Vec<RecordComponentMetadata>>,
    pub methods: Vec<(MethodSig, u16, String)>,
    pub method_throws: Vec<(String, String, Vec<Ty>)>,
    pub method_parameters: Vec<(String, String, Vec<(Option<String>, u16)>)>,
}

pub trait ClassMetadataProvider: Send + Sync + std::fmt::Debug {
    fn load_class(&self, internal_name: &str) -> Option<LoadedClassMetadata>;

    fn load_class_result(&self, internal_name: &str) -> Result<Option<LoadedClassMetadata>, String> {
        Ok(self.load_class(internal_name))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClassCatalog {
    inner: Arc<CatalogInner>,
    calling_class: Option<Ustr>,
}

#[derive(Default)]
pub(crate) struct SourceHeaderBatch {
    pub(crate) internal_classes: Vec<String>,
    pub(crate) interfaces: Vec<String>,
    pub(crate) class_flags: Vec<(String, u16)>,
    pub(crate) inner_classes: Vec<InnerClassMetadata>,
    pub(crate) type_parameters: Vec<(String, Vec<Ustr>)>,
}

#[derive(Default)]
pub(crate) struct SourceTypeSigBatch {
    pub(crate) enclosing_instances: Vec<(String, String)>,
    pub(crate) class_type_parameters: Vec<(String, Vec<crate::ty::TypeParam>)>,
    pub(crate) parent_types: Vec<(String, Ty)>,
}

#[derive(Default)]
pub(crate) struct SourceMemberBatch {
    pub(crate) record_components: Vec<(String, Option<Vec<RecordComponentMetadata>>)>,
    pub(crate) fields: Vec<(String, String, String, Ty, u16)>,
    pub(crate) methods: Vec<(
        String,
        MethodSig,
        u16,
        bool,
        String,
        Option<Vec<(Option<Ustr>, u16)>>,
        Vec<Ty>,
    )>,
}

fn is_cacheable_concrete_ty(ty: &Ty) -> bool {
    match ty {
        Ty::Void
        | Ty::Boolean
        | Ty::Byte
        | Ty::Char
        | Ty::Short
        | Ty::Int
        | Ty::Long
        | Ty::Float
        | Ty::Double
        | Ty::Class(_)
        | Ty::Null => true,
        Ty::Array(inner) => is_cacheable_concrete_ty(inner),
        Ty::Applied(_, args) => !args.is_empty() && args.iter().all(is_cacheable_concrete_ty),
        // A functional shape is part of the full resolution key. Reuse
        // repeated applicability queries only when its witnesses are closed.
        Ty::Functional(shape) => shape.param_types.iter().chain(&shape.result_types)
            .flat_map(|types| types.iter()).all(is_cacheable_concrete_ty),
        Ty::MethodReference(_, _, _, _, candidates) => candidates.iter()
            .flat_map(|methods| methods.iter()).all(|method| {
                is_cacheable_concrete_ty(&method.return_ty)
                    && method.params.iter().all(is_cacheable_concrete_ty)
            }),
        _ => false,
    }
}

#[derive(Default)]
struct CatalogThreadCache {
    catalog_ptr: usize,
    epoch: u64,
    loaded: HashSet<&'static str>,
    class_info: HashMap<String, (u16, Option<InnerClassMetadata>)>,
    supertypes: HashMap<Ty, HashMap<String, Option<Ty>>>,
    lookup_order: UstrMap<Arc<[Ustr]>>,
    is_interface: UstrMap<bool>,
    class_type_params: UstrMap<Arc<[crate::ty::TypeParam]>>,
    has_all_class_type_params: UstrMap<bool>,
    method_decls: HashMap<(Ustr, Ustr, Option<Ustr>), Arc<[MethodRef]>>,
    methods_on_owner: HashMap<(Ustr, Ustr), Option<Arc<[MethodRef]>>>,
    declared_methods: UstrMap<Arc<[MethodRef]>>,
    method_type_params: HashMap<(Ustr, Ustr, Ustr), Arc<[crate::ty::TypeParam]>>,
    generic_method_names: UstrMap<bool>,
    resolved_instance: HashMap<(Option<Ustr>, Ty, Ustr, Vec<Ty>), Option<MethodRef>>,
    resolved_static: HashMap<(Option<Ustr>, Ustr, Ustr, Vec<Ty>), Option<MethodRef>>,
}

impl CatalogThreadCache {
    #[inline]
    fn sync(&mut self, ptr: usize, epoch: u64) {
        if self.catalog_ptr != ptr || self.epoch != epoch {
            self.catalog_ptr = ptr;
            self.epoch = epoch;
            self.loaded.clear();
            self.class_info.clear();
            self.supertypes.clear();
            self.lookup_order.clear();
            self.is_interface.clear();
            self.class_type_params.clear();
            self.has_all_class_type_params.clear();
            self.method_decls.clear();
            self.methods_on_owner.clear();
            self.declared_methods.clear();
            self.method_type_params.clear();
            self.generic_method_names.clear();
            self.resolved_instance.clear();
            self.resolved_static.clear();
        }
    }
}

thread_local! {
    static CATALOG_CACHE: std::cell::RefCell<CatalogThreadCache> = Default::default();
}

#[derive(Debug)]
struct TrackedRwLock<T> {
    lock: RwLock<T>,
    epoch: AtomicU64,
}

impl<T: Default> Default for TrackedRwLock<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> TrackedRwLock<T> {
    fn new(value: T) -> Self {
        Self {
            lock: RwLock::new(value),
            epoch: AtomicU64::new(1),
        }
    }

    #[inline]
    fn epoch(&self) -> u64 {
        self.epoch.load(AtomicOrdering::Acquire)
    }

    #[inline]
    fn read(
        &self,
    ) -> Result<std::sync::RwLockReadGuard<'_, T>, std::sync::PoisonError<std::sync::RwLockReadGuard<'_, T>>> {
        self.lock.read()
    }

    #[inline]
    fn write(
        &self,
    ) -> Result<TrackedWriteGuard<'_, T>, std::sync::PoisonError<std::sync::RwLockWriteGuard<'_, T>>> {
        let guard = self.lock.write()?;
        Ok(TrackedWriteGuard {
            _bump: EpochBump(&self.epoch),
            guard,
        })
    }
}

struct EpochBump<'a>(&'a AtomicU64);

impl Drop for EpochBump<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, AtomicOrdering::Release);
    }
}

struct TrackedWriteGuard<'a, T> {
    // Drop order: `_bump` runs before `guard` releases the write lock.
    _bump: EpochBump<'a>,
    guard: std::sync::RwLockWriteGuard<'a, T>,
}

impl<T> std::ops::Deref for TrackedWriteGuard<'_, T> {
    type Target = T;
    #[inline]
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> std::ops::DerefMut for TrackedWriteGuard<'_, T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

#[derive(Debug)]
struct CatalogInner {
    state: TrackedRwLock<CatalogState>,
    provider: RwLock<Option<Arc<dyn ClassMetadataProvider>>>,
    load_stripes: [Mutex<()>; 64],
}

impl Default for CatalogInner {
    fn default() -> Self {
        Self {
            state: TrackedRwLock::new(CatalogState::default()),
            provider: RwLock::new(None),
            load_stripes: std::array::from_fn(|_| Mutex::new(())),
        }
    }
}

#[derive(Debug, Default)]
struct CatalogState {
    // Immutable binary names can be shared; declarations and resolution state
    // below belong exclusively to this compilation.
    binary_names: Arc<BinaryNameIndex>,
    method_type_parameters: HashMap<(String, String, String), Vec<crate::ty::TypeParam>>,
    method_throws: HashMap<(String, String, String), Vec<Ty>>,
    method_parameters: HashMap<(String, String, String), Vec<(Option<Ustr>, u16)>>,
    source_parameter_metadata: HashSet<(String, String, String)>,
    retain_binary_parameter_metadata: bool,
    generic_methods: HashSet<(String, String, String)>,
    generic_method_names: UstrSet,
    enclosing_instances: HashMap<String, Ty>,
    local_classes: HashMap<String, crate::hir::AnonymousObject>,
    class_flags: HashMap<String, u16>,
    permitted_subclasses: HashMap<String, Vec<String>>,
    record_components: HashMap<String, Vec<RecordComponentMetadata>>,
    classes: HashMap<String, Ustr>,
    member_names: HashSet<&'static str>,
    packages: HashSet<String>,
    simple_names: HashMap<String, SimpleName>,
    fields: HashMap<String, HashMap<String, FieldRef>>,
    constants: HashMap<(String, String), ConstantValue>,
    annotation_retention: HashMap<String, String>,
    annotation_targets: HashMap<String, Vec<String>>,
    declaration_annotations: HashMap<String, Vec<String>>,
    preview_members: HashSet<(String, String, String)>,
    repeatable_containers: HashMap<String, String>,
    annotation_defaults: HashSet<(String, String)>,
    inner_classes: HashMap<String, InnerClassMetadata>,
    methods: HashMap<String, HashMap<String, Vec<MethodRef>>>,
    interfaces: HashSet<String>,
    parents: HashMap<String, Vec<Ustr>>,
    parent_types: HashMap<String, Vec<Ty>>,
    parent_enclosing_types: HashMap<String, Vec<(String, Vec<Ty>)>>,
    type_parameters: HashMap<String, Vec<Ustr>>,
    class_type_parameters: HashMap<String, Vec<crate::ty::TypeParam>>,
    lazy_classes: HashSet<String>,
    loaded_classes: HashSet<String>,
    load_errors: HashMap<String, String>,
    cyclic_classes: HashSet<String>,
    source_header_dependencies: HashMap<String, HashSet<String>>,
}

#[derive(Debug, Clone)]
enum SimpleName {
    Unique(Ustr),
    Ambiguous,
}

#[derive(Debug, Default)]
pub(crate) struct BinaryNameIndex {
    classes: HashMap<String, Ustr>,
    member_names: HashSet<&'static str>,
    packages: HashSet<String>,
    simple_names: HashMap<String, SimpleName>,
}

#[cfg(test)]
mod binary_index_tests {
    use super::*;

    #[test]
    fn member_name_filter_preserves_dollars_and_late_source_entries() {
        let names = Arc::new(BinaryNameIndex::new(vec!["p/Outer$A$B".into()]));
        let mut catalog = ClassCatalog::from_binary_index(names);
        assert_eq!(catalog.member_type("p/Outer", "A$B").as_deref(), Some("p/Outer$A$B"));
        assert_eq!(catalog.member_type("p/Outer$A", "B").as_deref(), Some("p/Outer$A$B"));
        assert_eq!(catalog.member_type("p/Outer", "Later"), None);
        catalog.insert_internal_class("p/Outer$Later");
        assert_eq!(catalog.member_type("p/Outer", "Later").as_deref(), Some("p/Outer$Later"));
    }

    #[test]
    fn catalog_writes_invalidate_class_and_supertype_hits_and_misses() {
        use crate::classfile::ACC_PUBLIC;
        let catalog = ClassCatalog::default();
        let child = Ty::class("Child");
        let parent = Ty::class("Parent");
        assert_eq!(catalog.class_access_flags("Child"), 0);
        assert_eq!(catalog.resolve_supertype_application_from(&child, "Parent"), None);
        catalog.set_class_access_flags("Child", ACC_PUBLIC);
        catalog.replace_parent_types("Child", vec![parent.clone()]);
        assert_eq!(catalog.class_access_flags("Child"), ACC_PUBLIC);
        assert_eq!(catalog.resolve_supertype_application_from(&child, "Parent"), Some(parent));
        catalog.replace_parent_types("Child", Vec::new());
        assert_eq!(catalog.resolve_supertype_application_from(&child, "Parent"), None);
    }

    #[test]
    fn shared_names_keep_source_ambiguity_and_flags_request_local() {
        let names = Arc::new(BinaryNameIndex::new(vec!["p/Thing".into(), "java/lang/String".into()]));
        let mut first = ClassCatalog::from_binary_index(names.clone());
        assert!(first.contains_internal_class("p/Thing"));
        assert!(first.contains_package("p"));
        assert_eq!(first.resolve_qualified_name("p.Thing"), Some("p/Thing"));
        assert_eq!(first.resolve_java_lang("String"), Some("java/lang/String"));
        first.insert_internal_class("q/Thing");
        first.mark_interface("p/Thing");
        assert_eq!(first.resolve_simple_name("Thing"), None);
        assert!(first.is_interface("p/Thing"));
        let second = ClassCatalog::from_binary_index(names);
        assert_eq!(second.resolve_simple_name("Thing"), Some("p/Thing"));
        assert!(!second.contains_internal_class("q/Thing"));
        assert!(!second.contains_package("q"));
        assert!(!second.is_interface("p/Thing"));
    }

    #[test]
    fn shadowing_an_indexed_name_does_not_make_it_ambiguous() {
        let names = Arc::new(BinaryNameIndex::new(vec!["p/Thing".into()]));
        let mut catalog = ClassCatalog::from_binary_index(names);
        catalog.insert_internal_class("p/Thing");
        assert_eq!(catalog.resolve_simple_name("Thing"), Some("p/Thing"));
    }
}

impl BinaryNameIndex {
    pub(crate) fn new(names: Vec<String>) -> Self {
        let mut state = CatalogState::default();
        state.classes.reserve(names.len());
        state.simple_names.reserve(names.len());
        for name in names { state.insert_internal_class(&name); }
        Self { classes: state.classes, member_names: state.member_names,
            packages: state.packages, simple_names: state.simple_names }
    }
}

impl CatalogState {
    fn class_name(&self, name: &str) -> Option<&Ustr> {
        self.classes.get(name).or_else(|| self.binary_names.classes.get(name))
    }

    fn has_class(&self, name: &str) -> bool { self.class_name(name).is_some() }

    fn has_package(&self, name: &str) -> bool {
        self.packages.contains(name) || self.binary_names.packages.contains(name)
    }

    fn is_lazy(&self, name: &str) -> bool {
        self.lazy_classes.contains(name) || self.binary_names.classes.contains_key(name)
    }

    fn class_variable_scope(&self, owner: &str) -> HashMap<Ustr, crate::ty::TypeVariableId> {
        let mut owners = Vec::new();
        let mut current = owner.to_owned();
        let mut seen = HashSet::new();
        while seen.insert(current.clone()) {
            owners.push(current.clone());
            let inner = self.inner_classes.get(&current);
            let flags = inner.map(|info| info.access_flags).or_else(|| self.class_flags.get(&current).copied()).unwrap_or(0);
            if flags & ACC_STATIC != 0 || self.interfaces.contains(&current) { break; }
            let outer = self.enclosing_instances.get(&current).map(Ty::internal_name)
                .or_else(|| inner.and_then(|info| info.outer_name.clone()));
            let Some(outer) = outer else { break; }; current = outer;
        }
        let mut scope = HashMap::new();
        for owner in owners.iter().rev() {
            let names = self.class_type_parameters.get(owner).map(|parameters| parameters.iter().map(|parameter| parameter.name).collect::<Vec<_>>())
                .or_else(|| self.type_parameters.get(owner).cloned()).unwrap_or_default();
            for (index, name) in names.into_iter().enumerate() {
                scope.insert(name, crate::ty::TypeVariableId::class(owner, index as u16, name));
            }
        }
        scope
    }

    fn scope_method_signature(&self, owner: &str, signature: &mut MethodSig) {
        let mut scope = self.class_variable_scope(owner);
        if scope.is_empty() && signature.type_params.is_empty() {
            return;
        }
        for parameter in &signature.type_params { scope.remove(&parameter.name); }
        if !scope.is_empty() {
            signature.params = signature.params.iter().map(|ty| crate::ty::generic::with_variable_scope(ty, &scope)).collect();
            signature.return_type = crate::ty::generic::with_variable_scope(&signature.return_type, &scope);
            for parameter in &mut signature.type_params {
                parameter.bounds = parameter.bounds.iter().map(|bound| crate::ty::generic::with_variable_scope(bound, &scope)).collect();
            }
        }
        crate::ty::generic::canonical_method_signature(owner, signature);
    }

    fn scope_method_throws(&self, owner: &str, name: &str, descriptor: &str, throws: Vec<Ty>) -> Vec<Ty> {
        let mut scope = self.class_variable_scope(owner);
        if let Some(parameters) = self.method_type_parameters.get(&(owner.to_owned(), name.to_owned(), descriptor.to_owned())) {
            for parameter in parameters { scope.insert(parameter.name, parameter.id); }
        }
        throws.iter().map(|ty| crate::ty::generic::with_variable_scope(ty, &scope)).collect()
    }
    fn insert_internal_class(&mut self, internal_name: &str) {
        let Some(internal_name) = normalize_internal_name(internal_name) else {
            return;
        };
        self.insert_normalized_internal_class(internal_name);
    }

    fn insert_normalized_internal_class(&mut self, internal_name: String) {
        if self.has_class(&internal_name) {
            return;
        }
        let interned = Ustr::from(&internal_name);
        // An identifier can itself contain '$'. Include every suffix so a
        // negative lookup never hides a legal name such as Outer$A$B.
        for (offset, _) in interned.as_str().match_indices('$') {
            self.member_names.insert(&interned.as_str()[offset + 1..]);
        }
        if let Some((package, simple_name)) = internal_name.rsplit_once('/') {
            if !self.has_package(package) {
                self.packages.insert(package.to_string());
            }
            self.insert_simple_name(simple_name, interned);
        } else {
            self.insert_simple_name(&internal_name, interned);
        }
        self.classes.insert(internal_name, interned);
    }

    fn insert_simple_name(&mut self, simple_name: &str, internal_name: Ustr) {
        if let Some(slot) = self.simple_names.get_mut(simple_name) {
            if !matches!(slot, SimpleName::Unique(existing) if *existing == internal_name) {
                *slot = SimpleName::Ambiguous;
            }
        } else {
            let entry = match self.binary_names.simple_names.get(simple_name) {
                Some(SimpleName::Unique(existing)) if *existing == internal_name => SimpleName::Unique(internal_name),
                Some(_) => SimpleName::Ambiguous,
                None => SimpleName::Unique(internal_name),
            };
            self.simple_names.insert(simple_name.to_string(), entry);
        }
    }

    fn mark_interface(&mut self, internal_name: &str) {
        if let Some(internal_name) = normalize_internal_name(internal_name) {
            self.interfaces.insert(internal_name);
        }
    }

    fn insert_parent(&mut self, owner: &str, parent: &str) {
        let Some(owner) = normalize_internal_name(owner) else {
            return;
        };
        let Some(parent) = normalize_internal_name(parent) else {
            return;
        };
        if owner == parent {
            self.cyclic_classes.insert(owner);
            return;
        }
        let parent_ustr = Ustr::from(&parent);
        let parents = self.parents.entry(owner).or_default();
        if !parents.contains(&parent_ustr) {
            parents.push(parent_ustr);
        }
    }

    fn insert_field(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        ty: Ty,
        access_flags: u16,
    ) {
        let ty = crate::ty::generic::with_variable_scope(&ty, &self.class_variable_scope(owner));
        let owner_s = owner.to_string();
        let name_s = name.to_string();
        self.fields.entry(owner_s.clone()).or_default().insert(
            name_s.clone(),
            FieldRef {
                owner: owner_s,
                name: name_s,
                descriptor: descriptor.to_string(),
                ty,
                access_flags,
            },
        );
    }

    fn insert_method(
        &mut self,
        owner: &str,
        sig: MethodSig,
        access_flags: u16,
        is_interface: bool,
    ) {
        let descriptor = sig.descriptor();
        self.insert_method_with_descriptor(owner, sig, access_flags, is_interface, descriptor);
    }

    fn insert_method_with_descriptor(
        &mut self,
        owner: &str,
        mut sig: MethodSig,
        access_flags: u16,
        is_interface: bool,
        descriptor: String,
    ) {
        self.scope_method_signature(owner, &mut sig);
        if !sig.type_params.is_empty() {
            self.generic_method_names.insert(sig.name);
            let key = (owner.to_owned(), sig.name.to_string(), descriptor.clone());
            self.method_type_parameters
                .insert(key.clone(), sig.type_params.clone());
            self.generic_methods.insert(key);
        }
        let opcode = if access_flags & ACC_STATIC != 0 {
            rust_asm::opcodes::INVOKESTATIC
        } else if is_interface {
            rust_asm::opcodes::INVOKEINTERFACE
        } else {
            rust_asm::opcodes::INVOKEVIRTUAL
        };
        let method = MethodRef {
            owner: owner.to_string(),
            name: sig.name.to_string(),
            descriptor,
            return_ty: sig.return_type,
            params: sig.params,
            opcode,
            is_interface,
            is_varargs: access_flags & ACC_VARARGS != 0,
            access_flags,
        };
        let by_name = self.methods.entry(owner.to_string()).or_default();
        let methods = by_name.entry(method.name.clone()).or_default();
        if let Some(existing) = methods
            .iter_mut()
            .find(|m| m.descriptor == method.descriptor)
        {
            *existing = method;
        } else {
            methods.push(method);
        }
    }

    fn apply_loaded_metadata(&mut self, meta: LoadedClassMetadata) {
        let owner = meta.internal_name;
        self.preview_members.retain(|(declaring, _, _)| *declaring != owner);
        self.preview_members.extend(meta.preview_members.into_iter().map(|(name, descriptor)| (owner.clone(), name, descriptor)));
        // Classfile declarations replace the fallback platform members. A
        // placeholder on BinaryOperator or UnaryOperator must not hide the
        // abstract apply method inherited from the real generic superinterface.
        self.methods.remove(&owner);
        if let Some(components) = meta.record_components { self.record_components.insert(owner.clone(), components); }
        else { self.record_components.remove(&owner); }
        self.class_flags.insert(owner.clone(), meta.access_flags);
        if let Some(permitted) = meta.permitted_subclasses { self.permitted_subclasses.insert(owner.clone(), permitted); }
        else { self.permitted_subclasses.remove(&owner); }
        // Lazy classes have already been indexed for name lookup. In a named
        // module, loading a hidden superclass must not make it source-visible.
        if !self.is_lazy(&owner) {
            self.insert_internal_class(&owner);
        }
        if meta.is_interface {
            self.mark_interface(&owner);
        }
        if let Some(super_name) = &meta.super_class {
            self.insert_parent(&owner, super_name);
        }
        for iface in &meta.interfaces {
            self.mark_interface(iface);
            self.insert_parent(&owner, iface);
        }
        self.parent_enclosing_types.insert(owner.clone(), meta.generic_parent_enclosing_types);
        if !meta.generic_parents.is_empty() {
            self.parent_types
                .insert(owner.clone(), meta.generic_parents);
        } else {
            self.parent_types.insert(
                owner.clone(),
                meta.super_class
                    .iter()
                    .chain(&meta.interfaces)
                    .map(Ty::class)
                    .collect(),
            );
        }
        if !meta.type_parameters.is_empty() {
            self.type_parameters
                .insert(owner.clone(), meta.type_parameters);
        }
        if !meta.class_type_parameters.is_empty() {
            self.class_type_parameters
                .insert(owner.clone(), meta.class_type_parameters);
        }
        for (name, descriptor, ty, access_flags) in meta.fields {
            self.insert_field(&owner, &name, &descriptor, ty, access_flags);
        }
        for (name, value) in meta.constants {
            self.constants.insert((owner.clone(), name), value);
        }
        if let Some(retention) = meta.annotation_retention {
            self.annotation_retention.insert(owner.clone(), retention);
        }
        if let Some(targets) = meta.annotation_targets {
            self.annotation_targets.insert(owner.clone(), targets);
        }
        if !meta.declaration_annotations.is_empty() {
            self.declaration_annotations
                .insert(owner.clone(), meta.declaration_annotations);
        }
        if let Some(container) = meta.repeatable_container {
            self.repeatable_containers.insert(owner.clone(), container);
        }
        for name in meta.annotation_defaults {
            self.annotation_defaults.insert((owner.clone(), name));
        }
        let enclosing = meta.inner_classes.iter()
            .find(|inner| inner.name == owner && inner.access_flags & ACC_STATIC == 0)
            .and_then(|inner| inner.outer_name.as_ref()).map(Ty::class);
        if let Some(outer) = &enclosing {
            self.enclosing_instances.insert(owner.clone(), outer.clone());
            self.local_classes.insert(owner.clone(), crate::hir::AnonymousObject {
                uses_diamond: false,
                class_name: Ustr::from(&owner), constructor_params: vec![],
                captures_enclosing_this: true, enclosing_this_is_capture: false, captured_locals: vec![], is_local: true,
                enclosing_this_ty: Some(outer.clone()), enclosing_instance: None,
                super_enclosing_instance: None,
            });
        }
        for inner in meta.inner_classes {
            self.inner_classes
                .entry(inner.name.clone())
                .or_insert(inner);
        }
        for (mut sig, access_flags, descriptor) in meta.methods {
            // javac omits the enclosing instance from generic constructor
            // signatures, while its JVM descriptor still includes it.
            if sig.name == "<init>" && let Some(outer) = &enclosing
                && let Some(raw) = method_descriptor_to_sig("<init>", &descriptor)
                && raw.params.len() == sig.params.len() + 1
                && raw.params.first() == Some(outer)
            {
                sig.params.insert(0, outer.clone());
            }
            self.insert_method_with_descriptor(
                &owner,
                sig,
                access_flags,
                meta.is_interface,
                descriptor,
            );
        }
        for (name, descriptor, throws) in meta.method_throws {
            if !throws.is_empty() {
                self.method_throws
                    .insert((owner.clone(), name, descriptor), throws);
            }
        }
        for (name, descriptor, parameters) in meta.method_parameters {
            self.method_parameters.insert((owner.clone(), name, descriptor), parameters.into_iter()
                .map(|(name, flags)| (name.as_deref().map(Ustr::from), flags)).collect());
        }
        self.loaded_classes.insert(owner);
    }
}

fn stripe_index(internal_name: &str) -> usize {
    let mut hash: usize = 5381;
    for b in internal_name.bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(b as usize);
    }
    hash & 63
}

impl ClassCatalog {
    /// Keep caller visibility local to this catalog view. Metadata and its
    /// declaration identities remain shared with the unscoped catalog.
    pub(crate) fn for_calling_class(&self, caller: &str) -> Self {
        Self { inner: self.inner.clone(), calling_class: Some(Ustr::from(caller)) }
    }

    fn callable_from_package(&self, method: &MethodRef) -> bool {
        // Constructors retain their existing access/selection rules. Private
        // nests and qualified protected access still use the final checks.
        method.name == "<init>"
            || method.access_flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PRIVATE | crate::classfile::ACC_PROTECTED) != 0
            || self.calling_class.is_none_or(|caller|
                caller.as_str().rsplit_once('/').map(|(package, _)| package)
                    == method.owner.rsplit_once('/').map(|(package, _)| package))
    }

    pub(crate) fn function_type_parameters(
        &self,
        ty: &Ty,
        method: &MethodRef,
    ) -> Vec<crate::ty::TypeParam> {
        if self.raw_instance_invocation(ty, method) { return vec![]; }
        let mut params = self.declared_function_type_parameters(method);
        // No declaration bounds need receiver substitution for a nongeneric method.
        if params.is_empty() { return params; }
        let mut bindings = self.type_bindings_for_member(ty, &method.owner);
        for parameter in &params {
            bindings.remove(&parameter.id);
        }
        for param in &mut params {
            param.bounds = param
                .bounds
                .iter()
                .map(|ty| crate::ty::generic::substitute(ty, &bindings))
                .collect();
        }
        params
    }

    #[inline]
    fn cache_key(&self) -> (usize, u64) {
        (Arc::as_ptr(&self.inner) as usize, self.inner.state.epoch())
    }

    #[inline]
    fn calling_package_key(&self) -> Option<Ustr> {
        self.calling_class.map(|caller| {
            let pkg = caller
                .as_str()
                .rsplit_once('/')
                .map(|(package, _)| package)
                .unwrap_or("");
            Ustr::from(pkg)
        })
    }

    pub(crate) fn has_any_generic_method_named(&self, name: Ustr) -> bool {
        let (ptr, epoch) = self.cache_key();
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.generic_method_names.get(&name).copied()
        }) {
            return hit;
        }
        let has = self
            .inner
            .state
            .read()
            .unwrap()
            .generic_method_names
            .contains(&name);
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.generic_method_names.insert(name, has);
        });
        has
    }

    fn declared_function_type_parameters_arc(&self, method: &MethodRef) -> Arc<[crate::ty::TypeParam]> {
        let (ptr, epoch) = self.cache_key();
        let key = (
            Ustr::from(&method.owner),
            Ustr::from(&method.name),
            Ustr::from(&method.descriptor),
        );
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.method_type_params.get(&key).cloned()
        }) {
            return hit;
        }
        let params: Arc<[crate::ty::TypeParam]> = self
            .inner
            .state
            .read()
            .unwrap()
            .method_type_parameters
            .get(&(method.owner.clone(), method.name.clone(), method.descriptor.clone()))
            .map(|v| Arc::from(v.as_slice()))
            .unwrap_or_else(|| Arc::from(&[][..]));
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.method_type_params.insert(key, Arc::clone(&params));
        });
        params
    }

    fn declared_function_type_parameters(&self, method: &MethodRef) -> Vec<crate::ty::TypeParam> {
        self.declared_function_type_parameters_arc(method).to_vec()
    }

    pub(crate) fn method_type_param_names(&self, method: &MethodRef) -> Vec<crate::ty::TypeVariableId> {
        self.declared_function_type_parameters_arc(method)
            .iter()
            .map(|p| p.id)
            .collect()
    }

    pub(crate) fn declaration_variable_bounds(&self, id: crate::ty::TypeVariableId) -> Option<Vec<Ty>> {
        let state = self.inner.state.read().unwrap();
        match id.key() {
            crate::ty::TypeVariableKey::Class { owner, index } => state.class_type_parameters
                .get(owner.as_str()).and_then(|parameters| parameters.get(index as usize)).map(|parameter| parameter.bounds.clone()),
            crate::ty::TypeVariableKey::Method { owner, name, descriptor, index } => state.method_type_parameters
                .get(&(owner.to_string(), name.to_string(), descriptor.to_string()))
                .and_then(|parameters| parameters.get(index as usize)).map(|parameter| parameter.bounds.clone()),
            _ => None,
        }
    }

    pub(crate) fn declaration_variable_bounds_at(&self, id: crate::ty::TypeVariableId, receiver: &Ty) -> Option<Vec<Ty>> {
        if let crate::ty::TypeVariableKey::Method { owner, name, descriptor, .. } = id.key()
            && let Some(method) = self.methods_on_owner(owner.as_str(), name.as_str())
                .and_then(|methods| methods.into_iter().find(|method| method.descriptor == descriptor.as_str())) {
            if self.raw_instance_invocation(receiver, &method) { return None; }
            return self.function_type_parameters(receiver, &method).into_iter()
                .find(|parameter| parameter.id == id).map(|parameter| parameter.bounds);
        }
        Some(self.declaration_variable_bounds(id).unwrap_or_default())
    }

    pub(crate) fn source_variable_scope(&self, owner: &str) -> HashMap<Ustr, crate::ty::TypeVariableId> {
        self.inner.state.read().unwrap().class_variable_scope(owner)
    }
    pub(crate) fn generic_function(&self, ty: &Ty) -> bool {
        self.functional_method_for_type(ty).is_some_and(|method| {
            self.inner.state.read().unwrap().generic_methods.contains(&(
                method.owner,
                method.name,
                method.descriptor,
            ))
        })
    }

    pub(crate) fn type_accessible_from(&self, ty: &Ty, from: &str) -> bool {
        if let Ty::Intersection(parts) = ty { return parts.iter().all(|part| self.type_accessible_from(part, from)); }
        let owner = match ty.erasure() {
            Ty::Array(element) => return self.type_accessible_from(&element, from),
            Ty::Class(owner) => owner.to_string(),
            _ => return true,
        };
        let flags = self.inner_class(&owner).map(|info| info.access_flags)
            .unwrap_or_else(|| self.class_access_flags(&owner));
        if flags & crate::classfile::ACC_PUBLIC != 0 { return true; }
        if flags & ACC_PRIVATE != 0 { return self.type_nest_host(&owner) == self.type_nest_host(from); }
        if owner.rsplit_once('/').map(|(package, _)| package) == from.rsplit_once('/').map(|(package, _)| package) { return true; }
        if flags & crate::classfile::ACC_PROTECTED != 0
            && let Some(info) = self.inner_class(&owner)
            && let Some(declaration) = info.outer_name
        {
            let mut current = from;
            loop {
                if self.is_subtype(current, &declaration) { return true; }
                let Some((outer, _)) = current.rsplit_once('$') else { break; };
                current = outer;
            }
        }
        false
    }

    pub(crate) fn type_nest_host(&self, owner: &str) -> String {
        let mut owner = owner.to_owned();
        let mut seen = HashSet::new();
        while seen.insert(owner.clone()) {
            let Some(info) = self.inner_class(&owner) else { break; };
            let parent = info.outer_name.or_else(|| owner.rsplit_once('$').map(|(outer, _)| outer.to_owned()));
            let Some(parent) = parent else { break; };
            owner = parent;
        }
        owner
    }
    pub(crate) fn ground_lambda_type(&self, ty: &Ty, explicit: &[Option<Ty>]) -> Ty {
        if explicit.iter().all(Option::is_none) {
            return self.non_wildcard_parameterization(ty);
        }
        match ty {
            Ty::Intersection(parts) => Ty::Intersection(
                parts
                    .iter()
                    .map(|p| self.ground_lambda_type(p, explicit))
                    .collect(),
            ),
            Ty::TypeVar(name, bounds) => Ty::TypeVar(*name, bounds.iter()
                .map(|bound| self.ground_lambda_type(bound, explicit)).collect()),
            Ty::Applied(owner, args) => {
                self.ensure_loaded(owner.as_str());
                let names = self.class_type_parameters(owner.as_str()).iter().map(|parameter| parameter.id).collect::<Vec<_>>();
                let symbolic = Ty::Applied(
                    *owner,
                    names.iter().map(|n| Ty::TypeVar(*n, vec![])).collect(),
                );
                let Some(sam) = self.functional_method_for_type(&symbolic) else {
                    return ty.clone();
                };
                let mut bindings = HashMap::new();
                for (formal, actual) in sam.params.iter().zip(explicit) {
                    if let Some(actual) = actual {
                        crate::ty::generic::bind(formal, actual, &mut bindings);
                    }
                }
                let inferred = Ty::Applied(
                    *owner,
                    names
                        .iter()
                        .zip(args)
                        .map(|(n, arg)| {
                            if let Ty::WildcardSuper(bound) = arg {
                                return bindings
                                    .get(n)
                                    .cloned()
                                    .unwrap_or_else(|| (**bound).clone());
                            }
                            if let Ty::Wildcard(bound) = arg
                                && let Some(actual) = bindings.get(n)
                                && bound
                                    .as_ref()
                                    .is_none_or(|bound| self.is_reference_assignable(actual, bound))
                            {
                                actual.clone()
                            } else {
                                arg.clone()
                            }
                        })
                        .collect(),
                );
                self.non_wildcard_parameterization(&inferred)
            }
            _ => ty.clone(),
        }
    }

    /// JLS 9.9 / Types.removeWildcards. Bounds mentioning any of this class's
    /// formals use the wildcard's own bound, without recursively hydrating it.
    pub(crate) fn non_wildcard_parameterization(&self, ty: &Ty) -> Ty {
        fn contains(ty: &Ty, variables: &HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::TypeVar(name, _) => variables.contains(name),
                Ty::Enclosed(outer, member) => contains(outer, variables) || contains(member, variables),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(|arg| contains(arg, variables)),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => contains(ty, variables),
                _ => false,
            }
        }
        match ty {
            Ty::Intersection(bounds) => Ty::Intersection(bounds.iter().map(|bound| self.non_wildcard_parameterization(bound)).collect()),
            Ty::TypeVar(name, bounds) => Ty::TypeVar(*name, bounds.iter().map(|bound| self.non_wildcard_parameterization(bound)).collect()),
            Ty::Applied(owner, arguments) if arguments.iter().any(|arg| matches!(arg, Ty::Wildcard(_) | Ty::WildcardSuper(_))) => {
                let parameters = self.class_type_parameters(owner.as_str());
                if parameters.len() != arguments.len() { return ty.clone(); }
                let variables = parameters.iter().map(|param| param.id).collect::<HashSet<_>>();
                Ty::Applied(*owner, parameters.iter().zip(arguments).map(|(parameter, argument)| {
                    let dependent = parameter.bounds.iter().any(|bound| contains(bound, &variables));
                    match argument {
                        Ty::Wildcard(None) if dependent => Ty::object(),
                        Ty::Wildcard(Some(bound)) | Ty::WildcardSuper(bound) if dependent => (**bound).clone(),
                        Ty::Wildcard(None) => self.functional_bound_intersection(&parameter.bounds),
                        Ty::Wildcard(Some(upper)) => self.functional_bound_intersection(&parameter.bounds.iter().cloned()
                            .chain(std::iter::once((**upper).clone())).collect::<Vec<_>>()),
                        Ty::WildcardSuper(lower) => (**lower).clone(),
                        other => other.clone(),
                    }
                }).collect())
            }
            _ => ty.clone(),
        }
    }

    fn functional_bound_intersection(&self, bounds: &[Ty]) -> Ty {
        fn inherits_variable(ty: &Ty, variable: crate::ty::TypeVariableId, seen: &mut HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::TypeVar(name, bounds) => *name == variable || (seen.insert(*name)
                    && bounds.iter().any(|bound| inherits_variable(bound, variable, seen))),
                Ty::Intersection(bounds) => bounds.iter().any(|bound| inherits_variable(bound, variable, seen)),
                _ => false,
            }
        }
        let mut work = bounds.iter().rev().cloned().collect::<Vec<_>>();
        let mut result = Vec::new();
        while let Some(bound) = work.pop() {
            if let Ty::Intersection(parts) = bound { work.extend(parts.into_iter().rev()); continue; }
            let subtype = |child: &Ty, parent: &Ty| {
                // An upper bound is not a subtype of its still-unknown variable.
                // In particular glb(Object, R) must retain R for later inference.
                if let Ty::TypeVar(name, _) = parent
                    && !inherits_variable(child, *name, &mut HashSet::new())
                { return false; }
                self.is_reference_assignable(child, parent)
                    && self.generic_arguments_assignable(child, parent, false)
            };
            if result.iter().any(|previous| subtype(previous, &bound)) { continue; }
            let position = result.iter().position(|previous| subtype(&bound, previous)).unwrap_or(result.len());
            result.retain(|previous| !subtype(&bound, previous));
            result.insert(position.min(result.len()), bound);
        }
        result.sort_by_key(|bound| self.is_interface(&bound.internal_name()));
        match result.len() { 0 => Ty::object(), 1 => result.pop().unwrap(), _ => Ty::Intersection(result) }
    }

    pub(crate) fn functional_target_type_error(&self, ty: &Ty) -> Option<String> {
        let ground = self.non_wildcard_parameterization(ty);
        let mut work = vec![&ground];
        while let Some(ty) = work.pop() {
            match ty {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => work.extend(bounds),
                _ => if let Some(error) = self.type_argument_error(ty) { return Some(error); },
            }
        }
        None
    }
    pub fn platform() -> Self {
        let catalog = Self::default();
        {
            let mut state = catalog.inner.state.write().unwrap();
            for class_name in platform::classes() {
                state.insert_internal_class(class_name);
            }
            for interface_name in platform::interfaces() {
                state.mark_interface(interface_name);
            }
            for parent in platform::parents() {
                state.insert_parent(parent.owner, parent.parent);
            }
            for field in platform::fields() {
                if let Some(ty) = descriptor_to_ty(field.descriptor) {
                    state.insert_field(
                        field.owner,
                        field.name,
                        field.descriptor,
                        ty,
                        field.access_flags,
                    );
                }
            }
            for method in platform::methods() {
                if let Some(sig) = method_descriptor_to_sig(method.name, method.descriptor) {
                    state.insert_method(
                        method.owner,
                        sig,
                        method.access_flags,
                        method.is_interface,
                    );
                }
            }
        }
        catalog
    }

    pub fn set_metadata_provider(&self, provider: Arc<dyn ClassMetadataProvider>) {
        *self.inner.provider.write().unwrap() = Some(provider);
    }

    pub(crate) fn from_binary_index(names: Arc<BinaryNameIndex>) -> Self {
        let catalog = Self::default();
        catalog.inner.state.write().unwrap().binary_names = names;
        catalog
    }

    /// Restrict source lookup to exported packages of readable modules, but
    /// retain binary metadata for signature and hierarchy completion.
    pub(crate) fn insert_module_classes_bulk(&self, names: Vec<String>, packages: &HashSet<String>) {
        let mut state = self.inner.state.write().unwrap();
        state.lazy_classes.reserve(names.len());
        for name in names {
            if name.rsplit_once('/').is_some_and(|(package, _)| packages.contains(package)) {
                state.insert_normalized_internal_class(name.clone());
            }
            state.lazy_classes.insert(name);
        }
    }

    pub fn insert_lazy_classes_bulk(&self, names: Vec<String>) {
        let mut state = self.inner.state.write().unwrap();
        let count = names.len();
        state.classes.reserve(count);
        state.lazy_classes.reserve(count);
        state.simple_names.reserve(count);
        for name in names {
            let normalized = if !name.is_empty()
                && !name.contains('.')
                && name.trim() == name
            {
                name
            } else if let Some(n) = normalize_internal_name(&name) {
                n
            } else {
                continue;
            };
            let need_lazy = !state.loaded_classes.contains(&normalized);
            if need_lazy {
                state.insert_normalized_internal_class(normalized.clone());
                state.lazy_classes.insert(normalized);
            } else {
                state.insert_normalized_internal_class(normalized);
            }
        }
    }

    pub fn mark_class_loaded(&self, internal_name: &str) {
        self.mark_classes_loaded([internal_name.to_owned()]);
    }

    pub fn mark_classes_loaded(&self, names: impl IntoIterator<Item = String>) {
        let mut state = self.inner.state.write().unwrap();
        for name in names {
            if let Some(normalized) = normalize_internal_name(&name) {
                state.load_errors.remove(&normalized);
                state.loaded_classes.insert(normalized);
            }
        }
    }

    /// Only failures from metadata actually requested by this compilation.
    pub fn class_loading_errors(&self) -> Vec<String> {
        let state = self.inner.state.read().unwrap();
        let mut errors = state.load_errors.iter().map(|(name, error)|
            format!("cannot access {}: {error}", name.replace('/', "."))).collect::<Vec<_>>();
        errors.sort();
        errors
    }

    fn prepare_metadata_variables(&self, mut metadata: LoadedClassMetadata) -> LoadedClassMetadata {
        let provider = self.inner.provider.read().unwrap().clone();
        let outer_of = |metadata: &LoadedClassMetadata| {
            if metadata.is_interface { return None; }
            metadata.inner_classes.iter().find(|inner| inner.name == metadata.internal_name
                && inner.access_flags & ACC_STATIC == 0).and_then(|inner| inner.outer_name.clone())
        };
        let mut sections = vec![(metadata.internal_name.clone(), metadata.class_type_parameters.clone())];
        let mut next = outer_of(&metadata);
        let mut seen = HashSet::from([metadata.internal_name.clone()]);
        while let Some(owner) = next {
            if !seen.insert(owner.clone()) { break; }
            // Read raw metadata directly: recursive ensure_loaded here would
            // acquire another class-load stripe while holding this owner's.
            let loaded = provider.as_ref().and_then(|provider| provider.load_class_result(&owner).ok().flatten());
            if let Some(outer) = loaded.filter(|outer| outer.internal_name == owner) {
                next = outer_of(&outer);
                sections.push((owner, outer.class_type_parameters));
            } else {
                let state = self.inner.state.read().unwrap();
                let parameters = state.class_type_parameters.get(&owner).cloned().unwrap_or_default();
                let inner = state.inner_classes.get(&owner);
                next = inner.filter(|inner| inner.access_flags & ACC_STATIC == 0).and_then(|inner| inner.outer_name.clone());
                sections.push((owner, parameters));
            }
        }
        let mut scope = HashMap::new();
        let mut bounds = HashMap::new();
        for (owner, parameters) in sections.iter_mut().rev() {
            for (index, parameter) in parameters.iter_mut().enumerate() {
                parameter.id = crate::ty::TypeVariableId::class(owner, index as u16, parameter.name);
                scope.insert(parameter.name, parameter.id);
            }
            for parameter in parameters {
                parameter.bounds = parameter.bounds.iter().map(|bound| crate::ty::generic::with_variable_scope(bound, &scope)).collect();
                bounds.insert(parameter.id, parameter.bounds.clone());
            }
        }
        metadata.class_type_parameters = sections.remove(0).1;
        let scoped = |ty: &Ty| crate::ty::generic::hydrate(&crate::ty::generic::with_variable_scope(ty, &scope), &bounds);
        metadata.generic_parents = metadata.generic_parents.iter().map(scoped).collect();
        for (_, enclosing) in &mut metadata.generic_parent_enclosing_types {
            *enclosing = enclosing.iter().map(scoped).collect();
        }
        for (_, _, ty, _) in &mut metadata.fields { *ty = scoped(ty); }
        if let Some(components) = &mut metadata.record_components {
            for component in components { component.ty = scoped(&component.ty); }
        }
        for (signature, _, descriptor) in &mut metadata.methods {
            let mut method_scope = scope.clone();
            for parameter in &signature.type_params { method_scope.insert(parameter.name, parameter.id); }
            for parameter in &mut signature.type_params {
                parameter.bounds = parameter.bounds.iter().map(|bound| crate::ty::generic::with_variable_scope(bound, &method_scope)).collect();
            }
            let mut method_bounds = bounds.clone();
            for parameter in &signature.type_params { method_bounds.insert(parameter.id, parameter.bounds.clone()); }
            for parameter in &mut signature.type_params {
                parameter.bounds = parameter.bounds.iter().map(|bound| crate::ty::generic::hydrate(bound, &method_bounds)).collect();
            }
            signature.params = signature.params.iter().map(|ty|
                crate::ty::generic::hydrate(&crate::ty::generic::with_variable_scope(ty, &method_scope), &method_bounds)).collect();
            signature.return_type = crate::ty::generic::hydrate(
                &crate::ty::generic::with_variable_scope(&signature.return_type, &method_scope), &method_bounds);
            crate::ty::generic::canonical_method_signature(&metadata.internal_name, signature);
            for parameter in &signature.type_params { method_scope.insert(parameter.name, parameter.id); }
            let mut canonical_bounds = bounds.clone();
            for parameter in &signature.type_params { canonical_bounds.insert(parameter.id, parameter.bounds.clone()); }
            if let Some((_, _, throws)) = metadata.method_throws.iter_mut()
                .find(|(name, desc, _)| name == signature.name.as_str() && desc == descriptor) {
                *throws = throws.iter().map(|ty| crate::ty::generic::hydrate(
                    &crate::ty::generic::with_variable_scope(ty, &method_scope), &canonical_bounds)).collect();
            }
        }
        metadata
    }

    pub(crate) fn missing_hierarchy_class(&self, owner: &str) -> Option<String> {
        for name in self.lookup_order(owner) {
            let state = self.inner.state.read().unwrap();
            if !state.loaded_classes.contains(name.as_str())
                && !state.is_lazy(name.as_str())
                && !platform::classes().any(|known| known == name.as_str())
                && !platform::interfaces().any(|known| known == name.as_str())
            {
                return Some(name.to_string());
            }
        }
        None
    }

    fn ensure_loaded(&self, internal_name: &str) {
        let (ptr, epoch) = self.cache_key();
        // Hit the thread-local set before taking the shared interner lock.
        if CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.loaded.contains(internal_name)
        }) {
            return;
        }
        {
            let state = self.inner.state.read().unwrap();
            if state.loaded_classes.contains(internal_name)
                || !state.is_lazy(internal_name)
            {
                let (ptr2, epoch2) = self.cache_key();
                let u = Ustr::from(internal_name);
                CATALOG_CACHE.with(|c| {
                    let mut c = c.borrow_mut();
                    c.sync(ptr2, epoch2);
                    c.loaded.insert(u.as_str());
                });
                return;
            }
        }
        let provider = { self.inner.provider.read().unwrap().clone() };
        let Some(provider) = provider else {
            return;
        };

        let _stripe = self.inner.load_stripes[stripe_index(internal_name)]
            .lock()
            .unwrap();
        {
            let state = self.inner.state.read().unwrap();
            if state.loaded_classes.contains(internal_name)
                || !state.is_lazy(internal_name)
            {
                return;
            }
        }
        let loaded = provider.load_class_result(internal_name).map(|metadata|
            metadata.map(|metadata| self.prepare_metadata_variables(metadata)));
        let mut state = self.inner.state.write().unwrap();
        if state.loaded_classes.contains(internal_name) {
            return;
        }
        if let Ok(Some(meta)) = loaded {
            if meta.internal_name != internal_name {
                state.loaded_classes.insert(internal_name.to_string());
            }
            state.apply_loaded_metadata(meta);
        } else {
            if let Err(error) = loaded {
                state.load_errors.insert(internal_name.to_owned(), error);
            }
            state.loaded_classes.insert(internal_name.to_string());
        }
    }

    pub fn insert_internal_class(&mut self, internal_name: impl AsRef<str>) {
        self.inner
            .state
            .write()
            .unwrap()
            .insert_internal_class(internal_name.as_ref());
    }

    pub fn clear_declared_members(&self, owner: &str) {
        let mut state = self.inner.state.write().unwrap();
        state.preview_members.retain(|(declaring, _, _)| declaring != owner);
        state.methods.remove(owner);
        state.fields.remove(owner);
    }

    pub(crate) fn replace_declared_members<'a>(
        &self,
        owner: &str,
        fields: impl IntoIterator<Item = (&'a str, String, Ty, u16)>,
        methods: impl IntoIterator<Item = (&'a MethodSig, u16, bool)>,
    ) {
        let mut state = self.inner.state.write().unwrap();
        state.preview_members.retain(|(declaring, _, _)| declaring != owner);
        state.methods.remove(owner);
        state.fields.remove(owner);
        for (name, descriptor, ty, access_flags) in fields {
            state.insert_field(owner, name, &descriptor, ty, access_flags);
        }
        for (sig, access_flags, is_interface) in methods {
            state.insert_method(owner, sig.clone(), access_flags, is_interface);
        }
    }

    pub fn set_class_access_flags(&self, owner: &str, flags: u16) {
        self.inner
            .state
            .write()
            .unwrap()
            .class_flags
            .insert(owner.to_owned(), flags);
    }

    pub fn class_access_flags(&self, owner: &str) -> u16 {
        self.class_info(owner, |flags, _| flags)
    }

    fn class_info<T>(&self, owner: &str, select: impl Fn(u16, &Option<InnerClassMetadata>) -> T) -> T {
        self.ensure_loaded(owner);
        let (ptr, epoch) = self.cache_key();
        CATALOG_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            cache.sync(ptr, epoch);
            if let Some((flags, inner)) = cache.class_info.get(owner) {
                return select(*flags, inner);
            }
            let state = self.inner.state.read().unwrap();
            let flags = state.class_flags.get(owner).copied().unwrap_or(0);
            let inner = state.inner_classes.get(owner).cloned();
            let value = select(flags, &inner);
            cache.class_info.insert(owner.to_owned(), (flags, inner));
            value
        })
    }

    pub(crate) fn declared_methods_arc(&self, owner: &str) -> Arc<[MethodRef]> {
        self.ensure_loaded(owner);
        let (ptr, epoch) = self.cache_key();
        let owner_u = Ustr::from(owner);
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.declared_methods.get(&owner_u).cloned()
        }) {
            return hit;
        }
        let methods: Arc<[MethodRef]> = self
            .inner
            .state
            .read()
            .unwrap()
            .methods
            .get(owner)
            .map(|methods| {
                // Both inherited and visibility bridges visit this list in
                // order. Hash-map iteration varies even between two serial
                // builds. Keep each overload group in declaration order.
                let mut groups: Vec<_> = methods.iter().collect();
                groups.sort_unstable_by(|a, b| a.0.cmp(b.0));
                Arc::from(
                    groups
                        .into_iter()
                        .flat_map(|(_, overloads)| overloads.iter().cloned())
                        .collect::<Vec<_>>(),
                )
            })
            .unwrap_or_else(|| Arc::from(&[][..]));
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.declared_methods.insert(owner_u, Arc::clone(&methods));
        });
        methods
    }

    pub fn declared_methods(&self, owner: &str) -> Vec<MethodRef> {
        self.declared_methods_arc(owner).to_vec()
    }

    pub(crate) fn set_record_components(&self, owner: &str, components: Option<Vec<RecordComponentMetadata>>) {
        let mut state = self.inner.state.write().unwrap();
        if let Some(components) = components { state.record_components.insert(owner.to_owned(), components); }
        else { state.record_components.remove(owner); }
    }

    pub(crate) fn record_components(&self, record: &Ty) -> Option<Vec<RecordComponentMetadata>> {
        let owner = record.internal_name();
        self.ensure_loaded(&owner);
        let mut components = self.inner.state.read().unwrap().record_components.get(&owner)?.clone();
        let bindings = self.type_bindings_for_member(record, &owner);
        for component in &mut components {
            component.ty = if !bindings.is_empty() { crate::ty::generic::substitute(&component.ty, &bindings) }
                else if matches!(record, Ty::Class(_)) && !self.class_type_parameters(&owner).is_empty() { component.ty.erasure() }
                else { component.ty.clone() };
        }
        Some(components)
    }

    pub(crate) fn set_permitted_subclasses(&self, owner: &str, permitted: Option<Vec<String>>) {
        let mut state = self.inner.state.write().unwrap();
        if let Some(permitted) = permitted { state.permitted_subclasses.insert(owner.to_owned(), permitted); }
        else { state.permitted_subclasses.remove(owner); }
    }

    pub(crate) fn permitted_subclasses(&self, owner: &str) -> Option<Vec<String>> {
        self.ensure_loaded(owner);
        self.inner.state.read().unwrap().permitted_subclasses.get(owner).cloned()
    }

    pub(crate) fn enum_constant_names(&self, owner: &str) -> Vec<String> {
        self.ensure_loaded(owner);
        self.inner.state.read().unwrap().fields.get(owner).into_iter().flat_map(|fields| fields.values())
            .filter(|field| field.access_flags & crate::classfile::ACC_ENUM != 0)
            .map(|field| field.name.clone()).collect()
    }

    pub(crate) fn declared_method_access_flags(&self, owner: &str, name: &str, descriptor: &str) -> u16 {
        self.ensure_loaded(owner);
        self.inner.state.read().unwrap().methods.get(owner)
            .and_then(|methods| methods.get(name))
            .and_then(|overloads| overloads.iter().find(|method| method.descriptor == descriptor))
            .map_or(0, |method| method.access_flags)
    }

    pub fn mark_interface(&mut self, internal_name: impl AsRef<str>) {
        self.inner
            .state
            .write()
            .unwrap()
            .mark_interface(internal_name.as_ref());
    }

    pub fn insert_parent(&mut self, owner: impl AsRef<str>, parent: impl AsRef<str>) {
        self.inner
            .state
            .write()
            .unwrap()
            .insert_parent(owner.as_ref(), parent.as_ref());
    }

    pub fn replace_parent_enclosing_types(&self, owner: &str, signature: Option<&str>) {
        let enclosing = signature
            .and_then(crate::ty::generic::class_parent_enclosing_types)
            .unwrap_or_default();
        self.inner
            .state
            .write()
            .unwrap()
            .parent_enclosing_types
            .insert(owner.to_owned(), enclosing);
    }

    pub fn replace_parent_types(&self, owner: &str, parents: Vec<Ty>) {
        let mut state = self.inner.state.write().unwrap();
        let scope = state.class_variable_scope(owner);
        let parents = parents.iter().map(|parent| crate::ty::generic::with_variable_scope(parent, &scope)).collect::<Vec<_>>();
        state.parents.insert(
            owner.to_owned(),
            parents
                .iter()
                .map(|p| Ustr::from(&p.internal_name()))
                .collect(),
        );
        state.parent_types.insert(owner.to_owned(), parents);
    }

    pub fn insert_parent_type(&mut self, owner: impl AsRef<str>, parent: Ty) {
        let mut state = self.inner.state.write().unwrap();
        let owner_s = owner.as_ref();
        state.insert_parent(owner_s, &parent.internal_name());
        if let Some(normalized) = normalize_internal_name(owner_s) {
            let entry = state.parent_types.entry(normalized).or_default();
            if !entry.contains(&parent) {
                entry.push(parent);
            }
        }
    }

    pub(crate) fn apply_source_header_batch(&mut self, batch: SourceHeaderBatch) {
        let mut state = self.inner.state.write().unwrap();
        for name in batch.internal_classes {
            state.insert_internal_class(&name);
            if let Some(norm) = normalize_internal_name(&name) {
                state.load_errors.remove(&norm);
                state.loaded_classes.insert(norm);
            }
        }
        for iface in batch.interfaces {
            state.mark_interface(&iface);
        }
        for (owner, flags) in batch.class_flags {
            if let Some(norm) = normalize_internal_name(&owner) {
                state.class_flags.insert(norm, flags);
            }
        }
        for inner in batch.inner_classes {
            state.inner_classes.insert(inner.name.clone(), inner);
        }
        for (owner, params) in batch.type_parameters {
            state.type_parameters.insert(owner, params);
        }
    }

    pub(crate) fn insert_parents_bulk(&mut self, entries: Vec<(String, String)>) -> bool {
        if entries.is_empty() {
            return false;
        }
        let mut state = self.inner.state.write().unwrap();
        let mut changed = false;
        for (owner_s, parent_s) in entries {
            let Some(owner) = normalize_internal_name(&owner_s) else {
                continue;
            };
            let Some(parent) = normalize_internal_name(&parent_s) else {
                continue;
            };
            if owner == parent {
                state.cyclic_classes.insert(owner);
                continue;
            }
            let parent_u = Ustr::from(&parent);
            let parents = state.parents.entry(owner).or_default();
            if !parents.contains(&parent_u) {
                parents.push(parent_u);
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn apply_source_type_sig_batch(&mut self, batch: SourceTypeSigBatch) {
        let mut state = self.inner.state.write().unwrap();
        // Apply outer class type parameters & enclosing instances in declaration order
        // so symbolic_type(outer) sees outer's type parameters and enclosing instance.
        let mut enclosing_by_inner: HashMap<String, String> =
            batch.enclosing_instances.into_iter().collect();
        for (owner, mut parameters) in batch.class_type_parameters {
            if let Some(outer) = enclosing_by_inner.remove(&owner) {
                let params = state
                    .class_type_parameters
                    .get(&outer)
                    .cloned()
                    .unwrap_or_default();
                let member = if params.is_empty() {
                    Ty::class(&outer)
                } else {
                    let bounds = params.iter().map(|p| (p.id, p.bounds.clone())).collect();
                    Ty::Applied(
                        Ustr::from(&outer),
                        params
                            .into_iter()
                            .map(|p| {
                                crate::ty::generic::hydrate(
                                    &Ty::TypeVar(p.id, p.bounds),
                                    &bounds,
                                )
                            })
                            .collect(),
                    )
                };
                let outer_sym = match state.enclosing_instances.get(&outer).cloned() {
                    Some(grand_outer) => Ty::enclosed(grand_outer, member),
                    None => member,
                };
                if let Some(norm) = normalize_internal_name(&owner) {
                    state.enclosing_instances.insert(norm, outer_sym);
                }
            }
            if parameters.is_empty() {
                state.type_parameters.insert(owner.clone(), Vec::new());
                state.class_type_parameters.insert(owner, Vec::new());
            } else {
                let mut scope = state.class_variable_scope(&owner);
                for (index, parameter) in parameters.iter_mut().enumerate() {
                    parameter.id =
                        crate::ty::TypeVariableId::class(&owner, index as u16, parameter.name);
                    scope.insert(parameter.name, parameter.id);
                }
                for parameter in &mut parameters {
                    parameter.bounds = parameter
                        .bounds
                        .iter()
                        .map(|bound| crate::ty::generic::with_variable_scope(bound, &scope))
                        .collect();
                }
                state.type_parameters.insert(
                    owner.clone(),
                    parameters.iter().map(|p| p.name).collect(),
                );
                state.class_type_parameters.insert(owner, parameters);
            }
        }
        for (owner_s, parent) in batch.parent_types {
            let parent_name = parent.internal_name();
            state.insert_parent(&owner_s, &parent_name);
            if let Some(normalized) = normalize_internal_name(&owner_s) {
                let entry = state.parent_types.entry(normalized).or_default();
                if !entry.contains(&parent) {
                    entry.push(parent);
                }
            }
        }
    }

    pub(crate) fn insert_source_method_full(
        &mut self,
        owner: &str,
        sig: MethodSig,
        access_flags: u16,
        is_interface: bool,
        descriptor: String,
        parameters: Vec<(Option<Ustr>, u16)>,
        throws: Vec<Ty>,
    ) {
        let mut state = self.inner.state.write().unwrap();
        let name_str = sig.name.to_string();
        let key = (owner.to_owned(), name_str.clone(), descriptor.clone());
        state.source_parameter_metadata.insert(key.clone());
        state.method_parameters.insert(key.clone(), parameters);
        state.insert_method_with_descriptor(owner, sig, access_flags, is_interface, descriptor.clone());
        if !throws.is_empty() {
            let throws = state.scope_method_throws(owner, &name_str, &descriptor, throws);
            state.method_throws.insert(key, throws);
        }
    }

    pub(crate) fn apply_source_member_batches(&mut self, batches: Vec<SourceMemberBatch>) {
        let mut state = self.inner.state.write().unwrap();
        for batch in batches {
            for (owner, components) in batch.record_components {
                if let Some(norm) = normalize_internal_name(&owner) {
                    if let Some(components) = components {
                        state.record_components.insert(norm, components);
                    } else {
                        state.record_components.remove(&norm);
                    }
                }
            }
            for (owner, name, descriptor, ty, flags) in batch.fields {
                state.insert_field(&owner, &name, &descriptor, ty, flags);
            }
            for (owner, sig, flags, is_interface, descriptor, parameters, throws) in batch.methods {
                let name_str = sig.name.to_string();
                if let Some(parameters) = parameters {
                    let key = (owner.clone(), name_str.clone(), descriptor.clone());
                    state.source_parameter_metadata.insert(key.clone());
                    state.method_parameters.insert(key, parameters);
                }
                state.insert_method_with_descriptor(
                    &owner,
                    sig,
                    flags,
                    is_interface,
                    descriptor.clone(),
                );
                if !throws.is_empty() {
                    let throws = state.scope_method_throws(&owner, &name_str, &descriptor, throws);
                    state
                        .method_throws
                        .insert((owner, name_str, descriptor), throws);
                }
            }
        }
    }

    pub fn insert_field(
        &mut self,
        owner: impl AsRef<str>,
        name: impl AsRef<str>,
        descriptor: impl AsRef<str>,
        ty: Ty,
        access_flags: u16,
    ) {
        self.inner.state.write().unwrap().insert_field(
            owner.as_ref(),
            name.as_ref(),
            descriptor.as_ref(),
            ty,
            access_flags,
        );
    }

    pub fn insert_method_parameters(&self, owner: &str, name: &str, descriptor: &str,
        parameters: Vec<(Option<Ustr>, u16)>) {
        let mut state = self.inner.state.write().unwrap();
        let key = (owner.to_owned(), name.to_owned(), descriptor.to_owned());
        state.source_parameter_metadata.insert(key.clone());
        state.method_parameters.insert(key, parameters);
    }

    pub(crate) fn retain_binary_parameter_metadata(&self, retain: bool) {
        self.inner.state.write().unwrap().retain_binary_parameter_metadata = retain;
    }

    pub(crate) fn method_parameter_metadata(&self, method: &MethodRef) -> Vec<(Option<Ustr>, u16)> {
        self.ensure_loaded(&method.owner);
        let state = self.inner.state.read().unwrap();
        let key = (method.owner.clone(), method.name.clone(), method.descriptor.clone());
        // javac reads binary parameter names/flags only with -parameters;
        // source declaration flags remain available independently.
        let metadata = |key: &(String, String, String)| {
            (state.retain_binary_parameter_metadata || state.source_parameter_metadata.contains(key))
                .then(|| state.method_parameters.get(key)).flatten()
        };
        if let Some(parameters) = metadata(&key) {
            if parameters.len() == method.params.len() { return parameters.clone(); }
            if method.name == "<init>" {
                let visible = parameters.iter().filter(|(_, flags)| flags & 0x9000 == 0).copied().collect::<Vec<_>>();
                if visible.len() == method.params.len() { return visible; }
            }
        }
        // Source constructor headers are registered before enclosing-instance
        // and captured-local JVM parameters are attached to their descriptors.
        if method.name == "<init>" {
            let visible_descriptor = format!("({})V", method.params.iter().map(Ty::descriptor).collect::<String>());
            if let Some(parameters) = metadata(&(method.owner.clone(), method.name.clone(), visible_descriptor)) {
                return parameters.clone();
            }
        }
        Vec::new()
    }

    pub fn insert_method_throws(&self, owner: &str, name: &str, descriptor: &str, throws: Vec<Ty>) {
        if throws.is_empty() {
            return;
        }
        let mut state = self.inner.state.write().unwrap();
        let throws = state.scope_method_throws(owner, name, descriptor, throws);
        state.method_throws.insert((owner.to_owned(), name.to_owned(), descriptor.to_owned()), throws);
    }

    pub fn method_throws(&self, owner: &str, name: &str, descriptor: &str) -> Vec<Ty> {
        self.ensure_loaded(owner);
        self.inner
            .state
            .read()
            .unwrap()
            .method_throws
            .get(&(owner.to_owned(), name.to_owned(), descriptor.to_owned()))
            .cloned()
            .unwrap_or_default()
    }

    pub fn instantiated_method_throws(
        &self,
        method: &MethodRef,
        receiver: Option<&Ty>,
        args: &[Ty],
    ) -> Vec<Ty> {
        let raw_throws = self.method_throws(&method.owner, &method.name, &method.descriptor);
        if raw_throws.is_empty() {
            return raw_throws;
        }
        if receiver.is_some_and(|receiver| self.raw_instance_invocation(receiver, method)) {
            // The erased member keeps checked declaration throws, rather than
            // fresh inference variables chosen from arguments or the target.
            let mut bounds = self.all_class_type_parameters(&method.owner).into_iter()
                .map(|parameter| (parameter.id, parameter.bounds)).collect::<HashMap<_, _>>();
            let method_parameters = self.inner.state.read().unwrap().method_type_parameters
                .get(&(method.owner.clone(), method.name.clone(), method.descriptor.clone()))
                .cloned().unwrap_or_default();
            for parameter in method_parameters { bounds.insert(parameter.id, parameter.bounds); }
            return raw_throws.iter().map(|thrown| crate::ty::generic::hydrate(thrown, &bounds).erasure()).collect();
        }
        let mut bindings = HashMap::new();
        if let Some(recv) = receiver {
            match recv {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => {
                    for bound in bounds {
                        for (k, v) in self.type_bindings_for_member(bound, &method.owner) {
                            bindings.entry(k).or_insert(v);
                        }
                    }
                }
                _ => {
                    bindings = self.type_bindings_for_member(recv, &method.owner);
                }
            }
        }
        let uninstantiated = self
            .methods_on_owner(&method.owner, &method.name)
            .unwrap_or_default()
            .into_iter()
            .find(|m| m.descriptor == method.descriptor);
        let method_tp_names: HashSet<crate::ty::TypeVariableId> = {
            let state = self.inner.state.read().unwrap();
            state
                .method_type_parameters
                .get(&(
                    method.owner.clone(),
                    method.name.clone(),
                    method.descriptor.clone(),
                ))
                .map(|tps| tps.iter().map(|tp| tp.id).collect())
                .unwrap_or_default()
        };
        // A method declaration shadows equally named receiver variables.
        for name in &method_tp_names { bindings.remove(name); }
        if let Some(raw_method) = uninstantiated {
            for (expected, actual) in raw_method.argument_types(self, args).iter().zip(args) {
                self.bind_type_args(expected, actual, &mut bindings);
            }
            // Assignment context can constrain a zero-argument thrower's result.
            // Avoid circular witnesses when only a variable's bounds changed.
            if args.is_empty()
                && matches!(raw_method.return_ty, Ty::TypeVar(..))
                && !matches!((&raw_method.return_ty, &method.return_ty),
                    (Ty::TypeVar(raw, _), Ty::TypeVar(actual, _)) if raw == actual)
            {
                self.bind_type_args(&raw_method.return_ty, &method.return_ty, &mut bindings);
            }
        }
        fn substitute_bounds(ty: &Ty, bindings: &HashMap<crate::ty::TypeVariableId, Ty>, active: &mut HashSet<crate::ty::TypeVariableId>) -> Ty {
            let substituted = crate::ty::generic::substitute(ty, bindings);
            if let Ty::TypeVar(name, bounds) = &substituted
                && active.insert(*name)
            {
                let result = Ty::TypeVar(*name, bounds.iter()
                    .map(|bound| substitute_bounds(bound, bindings, active)).collect());
                active.remove(name);
                result
            } else {
                substituted
            }
        }
        fn defaultable(catalog: &ClassCatalog, ty: &Ty, variables: &HashSet<crate::ty::TypeVariableId>, active: &mut HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::Class(owner) => matches!(owner.as_str(),
                    "java/lang/Object" | "java/lang/Exception" | "java/lang/Throwable")
                    || catalog.is_reference_assignable(&Ty::class("java/lang/Throwable"), ty),
                Ty::TypeVar(name, bounds) if variables.contains(name) && active.insert(*name) => {
                    let result = bounds.iter().all(|bound| defaultable(catalog, bound, variables, active));
                    active.remove(name);
                    result
                }
                _ => false,
            }
        }
        raw_throws
            .into_iter()
            .filter_map(|t| {
                let sub = substitute_bounds(&t, &bindings, &mut HashSet::new());
                if let Ty::TypeVar(name, _) = &sub
                    && method_tp_names.contains(name)
                    && !bindings.contains_key(name)
                    && defaultable(self, &sub, &method_tp_names, &mut HashSet::new())
                    && self.is_reference_assignable(&Ty::class("java/lang/RuntimeException"), &sub)
                {
                    return None;
                }
                Some(sub)
            })
            .collect()
    }

    fn overriding_type_bindings(
        &self,
        method: &MethodRef,
        receiver: &Ty,
        overriding_parameters: &[crate::ty::TypeParam],
    ) -> HashMap<crate::ty::TypeVariableId, Ty> {
        let mut bindings = self.type_bindings_for_member(receiver, &method.owner);
        let inherited_parameters = self.function_type_parameters(receiver, method);
        for parameter in &inherited_parameters {
            bindings.remove(&parameter.id);
        }
        if inherited_parameters.len() == overriding_parameters.len() {
            bindings.extend(inherited_parameters.iter().zip(overriding_parameters).map(
                |(inherited, overriding)| {
                    (
                        inherited.id,
                        Ty::TypeVar(overriding.id, overriding.bounds.clone()),
                    )
                },
            ));
        }
        bindings
    }

    pub(crate) fn overriding_method_return(
        &self,
        method: &MethodRef,
        receiver: &Ty,
        overriding_parameters: &[crate::ty::TypeParam],
    ) -> Ty {
        if !self.class_type_parameters(&method.owner).is_empty() {
            let owner = receiver.internal_name();
            let args = match receiver {
                Ty::Applied(_, args) => args.as_slice(),
                _ => &[],
            };
            let raw = if owner == method.owner {
                args.is_empty()
            } else {
                matches!(
                    self.resolve_supertype_application(&owner, args, &method.owner),
                    Some(Ty::Class(_))
                )
            };
            if raw {
                return method.return_ty.erasure();
            }
        }
        crate::ty::generic::substitute(
            &method.return_ty,
            &self.overriding_type_bindings(method, receiver, overriding_parameters),
        )
    }

    pub(crate) fn overriding_method_throws(
        &self,
        method: &MethodRef,
        receiver: &Ty,
        overriding_parameters: &[crate::ty::TypeParam],
    ) -> Vec<Ty> {
        let bindings = self.overriding_type_bindings(method, receiver, overriding_parameters);
        // Declaration compatibility preserves exception variables. Invocation
        // inference may instead default an unconstrained variable to RuntimeException.
        self.method_throws(&method.owner, &method.name, &method.descriptor)
            .iter()
            .map(|ty| crate::ty::generic::substitute(ty, &bindings))
            .collect()
    }

    pub fn insert_method(
        &mut self,
        owner: impl AsRef<str>,
        sig: MethodSig,
        access_flags: u16,
        is_interface: bool,
    ) {
        self.inner.state.write().unwrap().insert_method(
            owner.as_ref(),
            sig,
            access_flags,
            is_interface,
        );
    }

    pub fn insert_type_parameters(&mut self, owner: &str, parameters: Vec<Ustr>) {
        self.inner
            .state
            .write()
            .unwrap()
            .type_parameters
            .insert(owner.to_owned(), parameters);
    }

    pub fn insert_class_type_parameters(&self, owner: &str, mut parameters: Vec<crate::ty::TypeParam>) {
        let mut state = self.inner.state.write().unwrap();
        let mut scope = state.class_variable_scope(owner);
        for (index, parameter) in parameters.iter_mut().enumerate() {
            parameter.id = crate::ty::TypeVariableId::class(owner, index as u16, parameter.name);
            scope.insert(parameter.name, parameter.id);
        }
        for parameter in &mut parameters {
            parameter.bounds = parameter.bounds.iter().map(|bound| crate::ty::generic::with_variable_scope(bound, &scope)).collect();
        }
        state.type_parameters.insert(
            owner.to_owned(),
            parameters.iter().map(|p| p.name).collect(),
        );
        state
            .class_type_parameters
            .insert(owner.to_owned(), parameters);
    }

    pub(crate) fn class_type_parameters_arc(&self, owner: &str) -> Arc<[crate::ty::TypeParam]> {
        self.ensure_loaded(owner);
        let (ptr, epoch) = self.cache_key();
        let owner_u = Ustr::from(owner);
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.class_type_params.get(&owner_u).cloned()
        }) {
            return hit;
        }
        let params: Arc<[crate::ty::TypeParam]> = {
            let state = self.inner.state.read().unwrap();
            state
                .class_type_parameters
                .get(owner)
                .map(|v| Arc::from(v.as_slice()))
                .unwrap_or_else(|| {
                    Arc::from(
                        state
                            .type_parameters
                            .get(owner)
                            .into_iter()
                            .flatten()
                            .enumerate()
                            .map(|(index, name)| crate::ty::TypeParam {
                                name: *name,
                                id: crate::ty::TypeVariableId::class(owner, index as u16, *name),
                                bounds: vec![],
                            })
                            .collect::<Vec<_>>(),
                    )
                })
        };
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.class_type_params.insert(owner_u, Arc::clone(&params));
        });
        params
    }

    pub(crate) fn class_type_parameters(&self, owner: &str) -> Vec<crate::ty::TypeParam> {
        self.class_type_parameters_arc(owner).to_vec()
    }

    pub(crate) fn type_enclosing_instance(&self, owner: &str) -> Option<Ty> {
        let state = self.inner.state.read().unwrap();
        let flags = state.inner_classes.get(owner).map(|info| info.access_flags)
            .or_else(|| state.class_flags.get(owner).copied()).unwrap_or(0);
        if flags & ACC_STATIC != 0 || state.interfaces.contains(owner) { return None; }
        state.enclosing_instances.get(owner).cloned()
    }

    // Declaration parameters include every nonstatic enclosing section. The
    // arity of a member's own argument section remains class_type_parameters.
    pub(crate) fn all_class_type_parameters(&self, owner: &str) -> Vec<crate::ty::TypeParam> {
        // Most declarations have no enclosing instance; avoid building a scope chain.
        if self.type_enclosing_instance(owner).is_none() {
            return self.class_type_parameters(owner);
        }
        let mut chain = vec![owner.to_owned()];
        let mut seen = HashSet::from([owner.to_owned()]);
        while let Some(outer) = self.type_enclosing_instance(chain.last().unwrap()) {
            let owner = outer.internal_name();
            if !seen.insert(owner.clone()) { break; }
            chain.push(owner);
        }
        chain.iter().rev().flat_map(|owner| self.class_type_parameters(owner)).collect()
    }

    pub(crate) fn type_argument_error(&self, ty: &Ty) -> Option<String> {
        let mut work = vec![(ty, HashMap::<crate::ty::TypeVariableId, Ty>::new())];
        while let Some((ty, enclosing_bindings)) = work.pop() {
            match ty {
                Ty::Enclosed(outer, member) => {
                    let captured_outer = self.capture_type((**outer).clone(), usize::MAX,
                        crate::hir::ExprId::from_raw(la_arena::RawIdx::from_u32(0)));
                    let bindings = self.type_bindings_for_member(&captured_outer, &outer.internal_name());
                    work.push((outer, HashMap::new()));work.push((member, bindings));
                }
                Ty::Applied(owner, args) => {
                    let mut parameters = self.class_type_parameters(owner.as_str());
                    let own_names = parameters.iter().map(|p| p.id).collect::<HashSet<_>>();
                    let enclosing = enclosing_bindings.iter().filter(|(name, _)| !own_names.contains(name))
                        .map(|(name, value)| (*name, value.clone())).collect::<HashMap<_, _>>();
                    for parameter in &mut parameters {
                        parameter.bounds = parameter.bounds.iter().map(|bound| crate::ty::generic::substitute(bound, &enclosing)).collect();
                    }
                    if args.len() != parameters.len() {
                        return Some(format!(
                            "wrong number of type arguments for {}: expected {}, found {}",
                            owner,
                            parameters.len(),
                            args.len()
                        ));
                    }
                    let bindings = parameters
                        .iter()
                        .map(|p| p.id)
                        .zip(args.iter().cloned())
                        .collect();
                    let captured = self.capture_type(ty.clone(), usize::MAX,
                        crate::hir::ExprId::from_raw(la_arena::RawIdx::from_u32(0)));
                    let captured_args = match &captured { Ty::Applied(_, args) => args.as_slice(), _ => args.as_slice() };
                    let captured_bindings = parameters.iter().map(|parameter| parameter.id)
                        .zip(captured_args.iter().cloned()).collect::<HashMap<_, _>>();
                    for (parameter, argument) in parameters.iter().zip(args) {
                        if argument.is_primitive() || *argument == Ty::Void {
                            return Some(format!(
                                "type argument must be a reference type: {argument}"
                            ));
                        }
                        for bound in &parameter.bounds {
                            let captured_bound = crate::ty::generic::substitute(bound, &captured_bindings);
                            if let Ty::Wildcard(Some(upper)) = argument
                                && captured_bound.is_capture()
                                && matches!(upper.as_ref(), Ty::Class(_) | Ty::Applied(..) | Ty::Array(_))
                                && !self.is_interface(&upper.internal_name())
                                && !self.is_reference_assignable(upper, &captured_bound)
                                && !self.is_reference_assignable(&captured_bound, upper)
                            {
                                // A dependent capture is a distinct class-like
                                // GLB component. A narrower concrete class does
                                // not prove it is a subtype of that unknown CAP.
                                // javac retries such GLBs with non-null lowers.
                                let lower_overlap = if let Ty::TypeVar(_, bounds) = &captured_bound {
                                    bounds.iter().any(|bound| matches!(bound, Ty::WildcardSuper(lower)
                                        if self.is_reference_assignable(lower, upper)
                                            || self.is_reference_assignable(upper, lower)))
                                } else { false };
                                if !lower_overlap {
                                    return Some(format!("type argument {argument} is not within bounds of {}: {captured_bound}", parameter.id));
                                }
                            }
                            let bound = crate::ty::generic::substitute(bound, &bindings);
                            let valid = match argument {
                                Ty::Wildcard(None) => true,
                                Ty::Wildcard(Some(upper)) => {
                                    !self.type_arguments_disjoint(
                                        &Ty::Wildcard(Some(upper.clone())),
                                        &Ty::Wildcard(Some(Box::new(bound.clone()))),
                                        &HashMap::new(),
                                    ) && !self.generic_types_disjoint(upper, &bound)
                                }
                                Ty::WildcardSuper(lower) => {
                                    self.is_reference_assignable(lower, &bound)
                                        && self.generic_arguments_assignable_inner(lower, &bound, false, false)
                                }
                                other => {
                                    self.is_reference_assignable(other, &bound)
                                        && self.generic_arguments_assignable_inner(other, &bound, false, false)
                                }
                            };
                            if !valid {
                                return Some(format!(
                                    "type argument {argument} is not within bounds of {}: {bound}",
                                    parameter.id
                                ));
                            }
                        }
                    }
                    work.extend(args.iter().map(|argument| (argument, HashMap::new())));
                }
                Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => {
                    work.push((element, HashMap::new()))
                }
                Ty::Intersection(bounds) => work.extend(bounds.iter().map(|bound| (bound, HashMap::new()))),
                _ => {}
            }
        }
        None
    }

    pub(crate) fn instantiated_parent_types(&self, ty: &Ty) -> Vec<Ty> {
        let owner = ty.internal_name();
        self.ensure_loaded(&owner);
        let parameters = self.class_type_parameters(&owner);
        let parents = self
            .inner
            .state
            .read()
            .unwrap()
            .parent_types
            .get(&owner)
            .cloned()
            .unwrap_or_default();
        if let Ty::Enclosed(current_outer, _) = ty {
            let bindings = self.type_bindings_for_member(ty, &owner);
            return parents
                .iter()
                .map(|parent| {
                    let sub = crate::ty::generic::substitute(parent, &bindings);
                    let parent_name = sub.internal_name();
                    let needs_outer = match &sub {
                        Ty::Enclosed(outer, _) => {
                            matches!(outer.as_ref(), Ty::Class(_))
                                && !self.class_type_parameters(&outer.internal_name()).is_empty()
                        }
                        _ => true,
                    };
                    if needs_outer
                        && let Some(parent_outer) = self.type_enclosing_instance(&parent_name)
                    {
                        let parent_outer_name = parent_outer.internal_name();
                        if current_outer.internal_name() != owner
                            && self.is_subtype(&current_outer.internal_name(), &parent_outer_name)
                        {
                            let projected = self
                                .resolve_supertype_application_from(current_outer, &parent_outer_name)
                                .unwrap_or_else(|| Ty::class(&parent_outer_name));
                            let member = match sub {
                                Ty::Enclosed(_, member) => *member,
                                other => other,
                            };
                            return Ty::enclosed(projected, member);
                        }
                    }
                    sub
                })
                .collect();
        }
        match ty {
            Ty::Applied(_, args) => {
                let bindings = parameters
                    .iter()
                    .map(|p| p.id)
                    .zip(args.iter().cloned())
                    .collect();
                parents
                    .iter()
                    .map(|p| crate::ty::generic::substitute(p, &bindings))
                    .collect()
            }
            _ if !parameters.is_empty() => parents.iter().map(Ty::erasure).collect(),
            _ => parents,
        }
    }

    pub(crate) fn symbolic_type(&self, owner: &str) -> Ty {
        let params = self.class_type_parameters(owner);
        let member = if params.is_empty() {
            Ty::class(owner)
        } else {
            let bounds = params.iter().map(|p| (p.id, p.bounds.clone())).collect();
            Ty::Applied(
                Ustr::from(owner),
                params.into_iter().map(|p| crate::ty::generic::hydrate(&Ty::TypeVar(p.id, p.bounds), &bounds)).collect(),
            )
        };
        match self.type_enclosing_instance(owner) {
            Some(outer) => {
                let outer = match &outer {
                    Ty::Class(outer_name)
                        if outer_name.as_str() != owner
                            && !self.all_class_type_parameters(outer_name.as_str()).is_empty() =>
                    {
                        self.symbolic_type(outer_name.as_str())
                    }
                    _ => outer,
                };
                Ty::enclosed(outer, member)
            }
            None => member,
        }
    }

    /// JLS 5.1.10: replace top-level wildcards with fresh variables before a
    /// member lookup, and substitute all fresh variables into declared bounds.
    #[inline(always)]
    pub(crate) fn capture_type(&self, ty: Ty, scope: usize, expression: crate::hir::ExprId) -> Ty {
        self.capture_type_at_site(ty, CaptureSite::Expression(scope, expression))
    }

    fn capture_type_at_site(&self, ty: Ty, site: CaptureSite) -> Ty {
        if let Ty::Enclosed(outer, member) = ty {
            // javac captures each type argument section independently. In
            // particular Inner<U extends E>'s captured U retains declaration
            // E even when its enclosing type is Outer<String>.
            return Ty::enclosed(self.capture_type_at_site(*outer, site),
                self.capture_type_at_site(*member, site));
        }
        if let Ty::TypeVar(name, bounds) = &ty && !ty.is_capture() {
            return Ty::TypeVar(*name, bounds.iter()
                .map(|bound| self.capture_type_at_site(bound.clone(), site)).collect());
        }
        if let Ty::Intersection(bounds) = &ty {
            return Ty::Intersection(bounds.iter()
                .map(|bound| self.capture_type_at_site(bound.clone(), site)).collect());
        }
        let Ty::Applied(owner, arguments) = &ty else { return ty; };
        if !arguments.iter().any(|arg| matches!(arg, Ty::Wildcard(_) | Ty::WildcardSuper(_))) { return ty; }
        let parameters = self.class_type_parameters(owner.as_str());
        if parameters.len() != arguments.len() { return ty; }
        // Keep ordinary expression typing allocation-free: form the site key
        // only when this applied type actually contains top-level wildcards.
        let site = site.name();
        let mut bindings = HashMap::new();
        for (index, (parameter, argument)) in parameters.iter().zip(arguments).enumerate() {
            let argument = if matches!(argument, Ty::Wildcard(_) | Ty::WildcardSuper(_)) {
                Ty::TypeVar(crate::ty::TypeVariableId::capture(site, *owner, 0, index as u32,
                    Ustr::from(&format!("<captured:{site}:{owner}:{index}>"))), vec![])
            } else { argument.clone() };
            bindings.insert(parameter.id, argument);
        }
        let captured = parameters.iter().zip(arguments).map(|(parameter, argument)| {
            let Ty::TypeVar(name, _) = &bindings[&parameter.id] else { return argument.clone(); };
            if !matches!(argument, Ty::Wildcard(_) | Ty::WildcardSuper(_)) { return argument.clone(); }
            // Object is both the lower and upper bound of ? super Object.
            // Its capture is exactly Object, including in invariant positions.
            if matches!(argument, Ty::WildcardSuper(lower) if **lower == Ty::object()) {
                return Ty::object();
            }
            let mut bounds = parameter.bounds.iter().map(|bound| crate::ty::generic::substitute(bound, &bindings)).collect::<Vec<_>>();
            if let Ty::Wildcard(Some(upper)) = argument {
                bounds.insert(0, (**upper).clone());
            }
            if bounds.is_empty() { bounds.push(Ty::object()); }
            if let Ty::WildcardSuper(lower) = argument { bounds.push(Ty::WildcardSuper(lower.clone())); }
            Ty::TypeVar(*name, bounds)
        }).collect::<Vec<_>>();
        // Hydrate references to sibling captures (e.g. <W extends Base,
        // T extends W>) while cutting recursive self references at their name.
        let bounds = captured.iter().filter_map(|ty| match ty {
            Ty::TypeVar(name, bounds) if ty.is_capture() => Some((*name, bounds.clone())), _ => None,
        }).collect();
        Ty::Applied(*owner, captured.iter().map(|ty| crate::ty::generic::hydrate(ty, &bounds)).collect())
    }

    /// Retain the root CAP identity, with fresh upper-bound captures for each
    /// argument expression. Two reads of the same lambda parameter must not
    /// share the nested existential variables of its List<?> upper bound.
    pub(crate) fn capture_invocation_argument(&self, actual: Ty, scope: usize,
        expression: crate::hir::ExprId) -> Ty {
        let Some(upper) = Self::invocation_capture_upper(&actual) else { return actual; };
        let Ty::TypeVar(id, _) = actual else { unreachable!() };
        let upper = self.capture_type(upper, scope, expression);
        let bounds = match upper { Ty::Intersection(bounds) => bounds, upper => vec![upper] };
        Ty::TypeVar(id, bounds)
    }

    /// Invocation checking uses capture(cvarUpperBound(actual)), preserving
    /// the original argument CAP and the identity of any declaration variable.
    pub(crate) fn invocation_capture_view(&self, actual: &Ty) -> Option<Ty> {
        let upper = Self::invocation_capture_upper(actual)?;
        let Ty::TypeVar(id, _) = actual else { unreachable!() };
        Some(self.capture_type_at_site(upper, CaptureSite::InvocationUpper(*id)))
    }

    fn invocation_capture_upper(actual: &Ty) -> Option<Ty> {
        let Ty::TypeVar(id, bounds) = actual else { return None; };
        if !id.is_capture() || bounds.is_empty() { return None; }
        fn upper(ty: &Ty, active: &mut HashSet<crate::ty::TypeVariableId>) -> Ty {
            if let Ty::TypeVar(id, bounds) = ty
                && id.is_capture() && !bounds.is_empty() && active.insert(*id) {
                let bounds = bounds.iter().filter(|bound| !matches!(bound, Ty::WildcardSuper(_)))
                    .map(|bound| upper(bound, active)).collect::<Vec<_>>();
                active.remove(id);
                return match bounds.as_slice() {
                    [] => Ty::object(), [only] => only.clone(), _ => Ty::Intersection(bounds),
                };
            }
            ty.clone()
        }
        Some(upper(actual, &mut HashSet::new()))
    }

    pub(crate) fn symbolic_super_type(&self, owner: &str, parent: &str) -> Ty {
        let symbolic = self.symbolic_type(owner);
        let result = self
            .resolve_supertype_application_from(&symbolic, parent)
            .unwrap_or_else(|| Ty::class(parent));
        let needs_outer = match &result {
            Ty::Enclosed(outer, _) => {
                matches!(outer.as_ref(), Ty::Class(_))
                    && !self.class_type_parameters(&outer.internal_name()).is_empty()
            }
            _ => true,
        };
        if needs_outer
            && let Some(parent_outer) = self.type_enclosing_instance(parent)
            && let Ty::Enclosed(current_outer, _) = &symbolic
        {
            let parent_outer_name = parent_outer.internal_name();
            if self.is_subtype(&current_outer.internal_name(), &parent_outer_name) {
                let projected = self
                    .resolve_supertype_application_from(current_outer, &parent_outer_name)
                    .unwrap_or_else(|| Ty::class(&parent_outer_name));
                let member = match result {
                    Ty::Enclosed(_, member) => *member,
                    other => other,
                };
                return Ty::enclosed(projected, member);
            }
        }
        result
    }

    pub(crate) fn with_explicit_type_arguments(
        &self,
        method: MethodRef,
        receiver: &Ty,
        arguments: &[Ty],
    ) -> Result<(MethodRef, Vec<Ty>), String> {
        for argument in arguments {
            if argument.is_primitive()
                || matches!(argument, Ty::Void | Ty::Wildcard(_) | Ty::WildcardSuper(_))
            {
                return Err(format!("invalid explicit type argument: {argument}"));
            }
            if let Some(error) = self.type_argument_error(argument) {
                return Err(error);
            }
        }
        if self.raw_instance_invocation(receiver, &method) { return Ok((self.erased_member(method), vec![])); }
        let parameters = self.function_type_parameters(receiver, &method);
        if parameters.is_empty() {
            return Ok((method, vec![]));
        }
        if arguments.len() != parameters.len() {
            return Err(format!(
                "wrong number of explicit type arguments: expected {}, found {}",
                parameters.len(),
                arguments.len()
            ));
        }
        let declarations = self.declared_function_type_parameters(&method);
        let class_names = self.all_class_type_parameters(&method.owner).iter().map(|parameter| parameter.id).collect::<HashSet<_>>();
        let method_names = parameters.iter().map(|parameter| parameter.id).collect::<HashSet<_>>();
        let mut bindings = self.invocation_bound_receiver_bindings(receiver, &method);
        bindings.extend(
            parameters
                .iter()
                .map(|p| p.id)
                .zip(arguments.iter().cloned()),
        );
        for ((parameter, declaration), argument) in parameters.iter().zip(&declarations).zip(arguments) {
            for (bound, original) in parameter.bounds.iter().zip(&declaration.bounds) {
                let rigid = matches!(original, Ty::TypeVar(name, _) if class_names.contains(name) && !method_names.contains(name));
                let bound = crate::ty::generic::substitute(bound, &bindings);
                let rigid = rigid || contains_fixed_variable(&bound, &method_names);
                if !(if rigid { self.is_rigid_reference_assignable(argument, &bound) } else { self.is_reference_assignable(argument, &bound) })
                    || !self.generic_arguments_assignable(argument, &bound, false)
                {
                    return Err(format!(
                        "explicit type argument {argument} is not within bounds of {}: {bound}",
                        parameter.id
                    ));
                }
            }
        }
        let visible_parameter_count = method.params.len();
        let mut raw = self
            .declared_methods(&method.owner)
            .into_iter()
            .find(|m| m.name == method.name && m.descriptor == method.descriptor)
            .unwrap_or(method);
        if raw.name == "<init>" && raw.params.len() > visible_parameter_count {
            let prefix = self
                .local_class(&raw.owner)
                .map_or(0, |info| usize::from(info.captures_enclosing_this));
            raw.params = raw.params[prefix..prefix + visible_parameter_count].to_vec();
        }
        raw.params = raw
            .params
            .iter()
            .map(|p| crate::ty::generic::substitute(p, &bindings))
            .collect();
        raw.return_ty = crate::ty::generic::substitute(&raw.return_ty, &bindings);
        let throws = self
            .method_throws(&raw.owner, &raw.name, &raw.descriptor)
            .iter()
            .map(|ty| crate::ty::generic::substitute(ty, &bindings))
            .collect();
        Ok((raw, throws))
    }

    fn invocation_bound_receiver_bindings(&self, receiver: &Ty, method: &MethodRef) -> HashMap<crate::ty::TypeVariableId, Ty> {
        fn sites<'a>(ty: &'a Ty, output: &mut Vec<&'a Ty>) {
            match ty {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) if !bounds.is_empty() => {
                    for bound in bounds { sites(bound, output); }
                }
                _ => output.push(ty),
            }
        }
        let parameters = self.all_class_type_parameters(&method.owner);
        let mut candidates = Vec::new();sites(receiver, &mut candidates);
        let mut bindings = HashMap::new();
        for site in candidates {
            let site = self.capture_type(site.clone(), usize::MAX - 3,
                crate::hir::ExprId::from_raw(la_arena::RawIdx::from_u32(0)));
            let owner = site.internal_name();
            let projection = if owner == method.owner { Some(site.clone()) } else {
                self.resolve_supertype_application_from(&site, &method.owner)
            };
            let Some(projection) = projection else { continue; };
            for (name, ty) in self.type_bindings_for_member(&site, &method.owner) {
                bindings.entry(name).or_insert(ty);
            }
            if matches!(projection, Ty::Class(_))
                || method.name == "<init>" && matches!(projection.member_type(), Ty::Applied(_, args) if args.is_empty()) {
                // A diamond invocation with no fixed class arguments leaves
                // these bounds open. Its class constraints are checked by
                // check_diamonds; do not treat a constructor's `U extends T`
                // as a bound to a rigid caller variable T here.
                for parameter in parameters.iter().rev() {
                    bindings.entry(parameter.id).or_insert_with(||
                        Ty::TypeVar(parameter.id, parameter.bounds.clone()).erasure());
                }
            }
        }
        for name in self.method_type_param_names(method) { bindings.remove(&name); }
        bindings
    }

    // A raw instance member has an erased invocation type, including any
    // method variables. Its unchecked invocation cannot fail fresh variable
    // bounds validation. Static members retain their own type parameters.
    pub(crate) fn has_all_class_type_parameters(&self, owner: &str) -> bool {
        self.ensure_loaded(owner);
        let (ptr, epoch) = self.cache_key();
        let owner_u = Ustr::from(owner);
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.has_all_class_type_params.get(&owner_u).copied()
        }) {
            return hit;
        }
        let has = !self.all_class_type_parameters(owner).is_empty();
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.has_all_class_type_params.insert(owner_u, has);
        });
        has
    }

    pub(crate) fn raw_instance_invocation(&self, receiver: &Ty, method: &MethodRef) -> bool {
        if method.access_flags & ACC_STATIC != 0
            || !self.has_all_class_type_parameters(&method.owner) { return false; }
        // An explicitly applied construction with empty arguments represents
        // diamond inference, not a raw constructor invocation.
        if method.name == "<init>" && matches!(receiver.member_type(), Ty::Applied(..)) {
            return false;
        }
        match receiver {
            Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds.iter()
                .any(|bound| self.raw_instance_invocation(bound, method)),
            Ty::Wildcard(Some(bound)) => self.raw_instance_invocation(bound, method),
            Ty::Class(_) | Ty::Applied(..) | Ty::Enclosed(..) => {
                fn has_arguments(ty: &Ty) -> bool {
                    match ty { Ty::Enclosed(outer, member) => has_arguments(outer) || has_arguments(member),
                        Ty::Applied(_, arguments) => !arguments.is_empty(), _ => false }
                }
                let site = if receiver.internal_name() == method.owner { Some(receiver.clone()) }
                    else { self.resolve_supertype_application_from(receiver, &method.owner) };
                site.is_some_and(|site| !has_arguments(&site))
            }
            _ => false,
        }
    }

    pub(crate) fn inferred_type_argument_error(&self, method: &MethodRef, receiver: &Ty, args: &[Ty]) -> Option<String> {
        if self.raw_instance_invocation(receiver, method) {
            let mut raw = self.methods_on_owner(&method.owner, &method.name)?
                .into_iter().find(|raw| raw.descriptor == method.descriptor)?;
            if raw.name == "<init>" && raw.params.len() > method.params.len() {
                let prefix = self.local_class(&raw.owner).map_or(0, |info| usize::from(info.captures_enclosing_this));
                raw.params = raw.params[prefix..prefix + method.params.len()].to_vec();
            }
            let raw = self.erased_member(raw);
            // Fresh variables are erased, but their erased parameter bounds
            // still constrain arguments (e.g. <T extends Number> take(T)).
            for (formal, actual) in raw.argument_types(self, args).iter().zip(args) {
                let erased = formal.erasure();
                if conversion_score(self, &erased, actual).is_none() {
                    return Some(format!("argument {actual} is not within bounds of erased parameter {erased}"));
                }
            }
            return None;
        }
        let parameters = self.function_type_parameters(receiver, method);
        if parameters.is_empty() { return None; }
        let declarations = self.declared_function_type_parameters(method);
        let class_names = self.all_class_type_parameters(&method.owner).iter().map(|parameter| parameter.id).collect::<HashSet<_>>();
        let method_names = parameters.iter().map(|parameter| parameter.id).collect::<HashSet<_>>();
        let mut raw = self.methods_on_owner(&method.owner, &method.name)?
            .into_iter().find(|raw| raw.descriptor == method.descriptor)?;
        if raw.name == "<init>" && raw.params.len() > method.params.len() {
            let prefix = self.local_class(&raw.owner).map_or(0, |info| usize::from(info.captures_enclosing_this));
            raw.params = raw.params[prefix..prefix + method.params.len()].to_vec();
        }
        let receiver_bindings = self.invocation_bound_receiver_bindings(receiver, method);
        let mut bindings = receiver_bindings.clone();
        for (formal, actual) in raw.argument_types(self, args).iter().zip(args) {
            let formal = crate::ty::generic::substitute(formal, &receiver_bindings);
            self.bind_type_args(&formal, actual, &mut bindings);
        }
        self.incorporate_invocation_bounds(&parameters, &raw, args, &receiver_bindings, &mut bindings);
        let bindings = resolve_inference_bindings(&bindings, &self.method_type_param_names(&method));
        for (parameter, declaration) in parameters.iter().zip(&declarations) {
            let Some(argument) = bindings.get(&parameter.id) else { continue; };
            for (bound, original) in parameter.bounds.iter().zip(&declaration.bounds) {
                let rigid = matches!(original, Ty::TypeVar(name, _) if class_names.contains(name) && !method_names.contains(name));
                let bound = crate::ty::generic::substitute(bound, &bindings);
                let rigid = rigid || contains_fixed_variable(&bound, &method_names);
                if !(if rigid { self.is_rigid_reference_assignable(argument, &bound) } else { self.is_reference_assignable(argument, &bound) })
                    || !self.generic_arguments_assignable(argument, &bound, false) {
                    return Some(format!("inferred type argument {argument} is not within bounds of {}: {bound}", parameter.id));
                }
            }
        }
        None
    }

    // This additional proof uses the known lexical receiver only. An external
    // member type currently does not retain its enclosing application, so a
    // raw Inner and Outer<String>.Inner must not be guessed from their name.
    pub(crate) fn lexical_type_argument_error(&self, method: &MethodRef, receiver: &Ty,
        args: &[Ty], explicit: Option<&[Ty]>, lexical_owner: &str) -> Option<String> {
        if method.access_flags & ACC_STATIC != 0 || method.name == "<init>" { return None; }
        let mut current = lexical_owner.to_owned();
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.clone()) { return None; }
            if current == method.owner { break; }
            current = self.enclosing_instance(&current)?.internal_name();
        }
        let mut class_names = HashSet::new();
        let mut owner = method.owner.clone();
        let mut seen = HashSet::new();
        while seen.insert(owner.clone()) {
            let Some(outer) = self.enclosing_instance(&owner) else { break; };
            class_names.extend(self.class_type_parameters(&outer.internal_name()).iter().map(|p| p.id));
            owner = outer.internal_name();
        }
        if class_names.is_empty() { return None; }
        let parameters = self.function_type_parameters(receiver, method);
        if parameters.is_empty() { return None; }
        // Choosing an alternative requires carrying this lexical site into
        // resolution; a late rejection must not discard a valid overload.
        if self.lookup_method_declarations(&method.owner, &method.name).len() != 1 { return None; }
        let method_names = parameters.iter().map(|p| p.id).collect::<HashSet<_>>();
        let raw = self.methods_on_owner(&method.owner, &method.name)?
            .into_iter().find(|raw| raw.descriptor == method.descriptor)?;
        let receiver_bindings = self.invocation_bound_receiver_bindings(receiver, method);
        let mut bindings = receiver_bindings.clone();
        if let Some(explicit) = explicit {
            bindings.extend(parameters.iter().map(|p| p.id).zip(explicit.iter().cloned()));
        } else {
            for (formal, actual) in raw.argument_types(self, args).iter().zip(args) {
                self.bind_type_args(&crate::ty::generic::substitute(formal, &receiver_bindings), actual, &mut bindings);
            }
            self.incorporate_invocation_bounds(&parameters, &raw, args, &receiver_bindings, &mut bindings);
        }
        let bindings = resolve_inference_bindings(&bindings, &self.method_type_param_names(method));
        for parameter in &parameters {
            let Some(argument) = bindings.get(&parameter.id) else { continue; };
            for bound in &parameter.bounds {
                if !matches!(bound, Ty::TypeVar(name, _) if class_names.contains(name) && !method_names.contains(name)) { continue; }
                let bound = crate::ty::generic::substitute(bound, &bindings);
                if !self.is_rigid_reference_assignable(argument, &bound) {
                    return Some(format!("type argument {argument} is not within lexical bounds of {}: {bound}", parameter.id));
                }
            }
        }
        None
    }

    // Wildcard containment constrains a direct A<? super String> argument
    // differently from a propagated A<CAP> returned by Wrapper<?>.get(). Keep
    // the original wildcard view only in wildcard positions of the formal;
    // invariant positions continue to use the expression's fresh captures.
    pub(crate) fn reinfer_call(&self, method: MethodRef, receiver: &Ty, arguments: &[Ty], originals: &[Ty]) -> MethodRef {
        if arguments == originals || self.method_type_param_names(&method).is_empty()
            || self.raw_instance_invocation(receiver, &method) { return method; }
        let Some(raw) = self.methods_on_owner(&method.owner, &method.name).unwrap_or_default().into_iter()
            .find(|raw| raw.descriptor == method.descriptor) else { return method; };
        let mut receiver_bindings = self.type_bindings_for_member(receiver, &raw.owner);
        for name in self.method_type_param_names(&raw) { receiver_bindings.remove(&name); }
        let reduced = raw.argument_types(self, arguments).iter().zip(arguments).zip(originals).map(|((formal, actual), original)| {
            let formal = crate::ty::generic::substitute(formal, &receiver_bindings);
            let Ty::Applied(owner, formals) = formal else { return actual.clone(); };
            let view = |ty: &Ty| match ty {
                Ty::Applied(actual_owner, _) if *actual_owner == owner => Some(ty.clone()),
                Ty::Applied(actual_owner, args) => self.resolve_supertype_application(actual_owner, args, &owner),
                _ => None,
            };
            let (Some(Ty::Applied(_, captured)), Some(Ty::Applied(_, uncaptured))) = (view(actual), view(original)) else { return actual.clone(); };
            Ty::Applied(owner, formals.iter().zip(captured).zip(uncaptured).map(|((formal, captured), original)| {
                if matches!(formal, Ty::WildcardSuper(_)) && matches!(original, Ty::WildcardSuper(_)) {
                    original
                } else { captured }
            }).collect())
        }).collect::<Vec<_>>();
        self.instantiate(raw, Some(receiver), &reduced)
    }

    pub(crate) fn refine_call_return(&self, owner: &str, receiver: Option<&Ty>, static_call: bool,
        name: &str, arguments: &[Ty], originals: &[Ty], result: Ty) -> Ty {
        if arguments == originals { return result; }
        let current = self.symbolic_type(owner);
        let unqualified = receiver.is_none();
        let receiver = receiver.unwrap_or(&current);
        let method = if static_call { self.resolve_static_method(&receiver.internal_name(), name, arguments) }
            else if unqualified {
                match self.lookup_unqualified_method(receiver, name, arguments) {
                    Ok(Some(method)) => Some(method),
                    Err(()) => return result,
                    Ok(None) => self.enclosing_method(owner, name, arguments),
                }
            } else { self.resolve_instance_method(receiver, name, arguments)
                .or_else(|| self.resolve_static_method(&receiver.internal_name(), name, arguments))
                .or_else(|| self.enclosing_method(owner, name, arguments)) };
        method.map(|method| self.reinfer_call(method, receiver, arguments, originals).return_ty).unwrap_or(result)
    }

    // Incorporate assignment context into method inference, validating the
    // resulting witness against every original argument and declared bound.
    // Captures from non-generic getters are never inference variables here.
    // Repeated constraints in one nested applicability query share their
    // witness. Nothing survives the query or a later metadata change.
    pub(crate) fn deferred_invocation_result(&self, call: &crate::ty::types::DeferredInvocation, target: &Ty) -> Option<Ty> {
        self.deferred_invocation_result_constraints(call, target, None)
    }

    fn deferred_invocation_result_constraints(&self, call: &crate::ty::types::DeferredInvocation, target: &Ty,
        proper: Option<&HashSet<crate::ty::TypeVariableId>>) -> Option<Ty> {
        let _query = DeferredApplicabilityQuery::enter();
        let proof = proper.map(|proper| { let mut ids = proper.iter().copied().collect::<Vec<_>>(); ids.sort_unstable_by_key(|id| id.identity_order()); ids });
        let key = (Arc::as_ptr(&self.inner) as usize, self.calling_class, call.clone(), target.clone(), proof);
        if let Some(result) = DEFERRED_APPLICABILITY.with(|state| state.borrow().results.get(&key).cloned()) {
            return result;
        }
        DEFERRED_APPLICABILITY.with(|state| state.borrow_mut().results.insert(key.clone(), None));
        fn target_is_proper(ty: &Ty, proper: &HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::TypeVar(id, _) => ty.is_capture() || proper.contains(id),
                Ty::Enclosed(outer, member) => target_is_proper(outer, proper) && target_is_proper(member, proper),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(|a| target_is_proper(a, proper)),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => target_is_proper(ty, proper),
                Ty::DeferredInvocation(_) | Ty::Functional(_) | Ty::MethodReference(..) | Ty::Conditional(..) => false,
                _ => true,
            }
        }
        let result = if let Some(result) = &call.pertinent_result {
            let strict_ok = !call.assignment_context
                || !proper.is_some_and(|p| target_is_proper(target, p))
                || self.generic_arguments_assignable(result, target, false);
            (conversion_score(self, target, result).is_some() && strict_ok)
                .then(|| (**result).clone())
                .or_else(|| {
                    call.assignment_context
                        .then(|| {
                            self.methods_on_owner(call.owner.as_str(), call.name.as_str()).and_then(
                                |methods| {
                                    let reference = methods
                                        .into_iter()
                                        .find(|method| method.descriptor == call.descriptor.as_str())?;
                                    let boxed = boxing_type(target);
                                    let infer = |target: &Ty| {
                                        if let Some(proper) = proper {
                                            self.method_return_for_target_with_scope(
                                                &reference,
                                                &call.receiver,
                                                &call.arguments,
                                                target,
                                                None,
                                                proper,
                                            )
                                        } else {
                                            self.method_return_for_target(
                                                &reference,
                                                &call.receiver,
                                                &call.arguments,
                                                target,
                                            )
                                        }
                                    };
                                    infer(boxed.as_ref().unwrap_or(target))
                                },
                            )
                        })
                        .flatten()
                })
        } else {
            self.methods_on_owner(call.owner.as_str(), call.name.as_str()).and_then(|methods| {
                let reference = methods.into_iter().find(|method| method.descriptor == call.descriptor.as_str())?;
                let boxed = boxing_type(target);
                let infer = |target: &Ty| if let Some(proper) = proper {
                    self.method_return_for_target_with_scope(&reference, &call.receiver, &call.arguments, target, None, proper)
                } else { self.method_return_for_target(&reference, &call.receiver, &call.arguments, target) };
                infer(boxed.as_ref().unwrap_or(target))
                    .or_else(|| target.is_primitive().then(|| infer(&Ty::object())).flatten()
                        .filter(|result| conversion_score(self, target, result).is_some()))
            })
        };
        DEFERRED_APPLICABILITY.with(|state| state.borrow_mut().results.insert(key, result.clone()));
        result
    }

    pub(crate) fn method_return_for_target(&self, method: &MethodRef, receiver: &Ty, arguments: &[Ty], target: &Ty) -> Option<Ty> {
        self.method_return_for_target_with_captures(method, receiver, arguments, target, None)
    }

    pub(crate) fn method_return_for_target_with_captures(&self, method: &MethodRef, receiver: &Ty, arguments: &[Ty], target: &Ty, original: Option<&Ty>) -> Option<Ty> {
        self.method_return_for_target_constraints(method, receiver, arguments, target, original, None)
    }

    pub(crate) fn method_return_for_target_with_scope(&self, method: &MethodRef, receiver: &Ty, arguments: &[Ty], target: &Ty,
        original: Option<&Ty>, proper: &HashSet<crate::ty::TypeVariableId>) -> Option<Ty> {
        self.method_for_target_constraints(method, receiver, arguments, target, original, Some(proper)).map(|(_, result)| result)
    }

    pub(crate) fn method_for_target_with_scope(&self, method: &MethodRef, receiver: &Ty, arguments: &[Ty], target: &Ty,
        original: Option<&Ty>, proper: &HashSet<crate::ty::TypeVariableId>) -> Option<(Vec<Ty>, Ty)> {
        self.method_for_target_constraints(method, receiver, arguments, target, original, Some(proper))
    }

    fn method_return_for_target_constraints(&self, method: &MethodRef, receiver: &Ty, arguments: &[Ty], target: &Ty,
        original: Option<&Ty>, declared_proper: Option<&HashSet<crate::ty::TypeVariableId>>) -> Option<Ty> {
        self.method_for_target_constraints(method, receiver, arguments, target, original, declared_proper).map(|(_, result)| result)
    }

    fn method_for_target_constraints(&self, method: &MethodRef, receiver: &Ty, arguments: &[Ty], target: &Ty,
        original: Option<&Ty>, declared_proper: Option<&HashSet<crate::ty::TypeVariableId>>) -> Option<(Vec<Ty>, Ty)> {
        let parameters = self.function_type_parameters(receiver, method);
        if parameters.is_empty() { return None; }
        let mut raw = self.methods_on_owner(&method.owner, &method.name)?.into_iter()
            .find(|raw| raw.descriptor == method.descriptor)?;
        let mut receiver_bindings = self.type_bindings_for_member(receiver, &method.owner);
        for parameter in &parameters { receiver_bindings.remove(&parameter.id); }
        raw.params = raw.params.iter().map(|ty| crate::ty::generic::substitute(ty, &receiver_bindings)).collect();
        raw.return_ty = crate::ty::generic::substitute(&raw.return_ty, &receiver_bindings);
        let mut inferred = receiver_bindings;
        for (formal, actual) in raw.argument_types(self, arguments).iter().zip(arguments) { self.bind_type_args(formal, actual, &mut inferred); }
        let variables = parameters.iter().map(|parameter| parameter.id).collect::<HashSet<_>>();
        fn input_variables(ty: &Ty, inference: &HashSet<crate::ty::TypeVariableId>, proper: &mut HashSet<crate::ty::TypeVariableId>, seen: &mut HashSet<crate::ty::TypeVariableId>) {
            match ty {
                Ty::DeferredInvocation(call) => { if let Some(result) = &call.pertinent_result { input_variables(result, inference, proper, seen); } }
                Ty::Conditional(_, branches) => for branch in branches { input_variables(branch, inference, proper, seen); },
                Ty::TypeVar(id, bounds) if seen.insert(*id) && !inference.contains(id) => {
                    if id.is_declaration() { proper.insert(*id); }
                    for bound in bounds { input_variables(bound, inference, proper, seen); }
                }
                Ty::Enclosed(outer, member) => { input_variables(outer, inference, proper, seen); input_variables(member, inference, proper, seen); }
                Ty::Applied(_, arguments) | Ty::Intersection(arguments) => for argument in arguments { input_variables(argument, inference, proper, seen); },
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => input_variables(ty, inference, proper, seen),
                _ => {}
            }
        }
        let proper = declared_proper.cloned().unwrap_or_else(|| {
            let mut proper = HashSet::new(); let mut seen = HashSet::new();
            input_variables(receiver, &variables, &mut proper, &mut seen);
            for argument in arguments { input_variables(argument, &variables, &mut proper, &mut seen); }
            proper
        });
        let incorporate = |bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>| {
            let fixed = bindings.keys().copied().collect::<HashSet<_>>();
            for _ in 0..parameters.len().max(1) {
                let previous = bindings.clone();
                for parameter in &parameters {
                    let Some(witness) = bindings.get(&parameter.id).cloned() else { continue; };
                    for bound in &parameter.bounds {
                        let mut derived = bindings.clone();
                        self.bind_type_args(bound, &witness, &mut derived);
                        for (name, ty) in derived {
                            if variables.contains(&name) && !fixed.contains(&name) { bindings.insert(name, ty); }
                        }
                    }
                }
                if *bindings == previous { break; }
            }
        };
        incorporate(&mut inferred);
        // Capture conversion belongs to the invocation expression. A declared
        // wildcard that is independent of this method's variables keeps its
        // existing capture when the target refers to that very same capture.
        if let Some(original) = original {
            fn mentions(ty: &Ty, variables: &HashSet<crate::ty::TypeVariableId>) -> bool {
                match ty {
                    Ty::TypeVar(name, _) => variables.contains(name),
                    Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(|arg| mentions(arg, variables)),
                    Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => mentions(ty, variables),
                    _ => false,
                }
            }
            fn preserve(ty: &Ty, original: &Ty, target: &Ty, variables: &HashSet<crate::ty::TypeVariableId>) -> Ty {
                match (ty, original, target) {
                    (Ty::Wildcard(_) | Ty::WildcardSuper(_), original, target)
                        if original.is_capture() && original == target && !mentions(ty, variables) => original.clone(),
                    (Ty::Applied(owner, args), Ty::Applied(original_owner, originals), Ty::Applied(target_owner, targets))
                        if owner == original_owner && owner == target_owner && args.len() == originals.len() && args.len() == targets.len() =>
                        Ty::Applied(*owner, args.iter().zip(originals).zip(targets)
                            .map(|((arg, original), target)| preserve(arg, original, target, variables)).collect()),
                    _ => ty.clone(),
                }
            }
            raw.return_ty = preserve(&raw.return_ty, original, target, &variables);
        }
        fn upper(ty: &Ty, bindings: &HashMap<crate::ty::TypeVariableId, Ty>, parameters: &[crate::ty::TypeParam], active: &mut HashSet<crate::ty::TypeVariableId>) -> Option<Ty> {
            if let Ty::TypeVar(name, _) = ty {
                // Receiver substitutions are already applied to raw. Captures
                // and caller variables are proper inputs, not fresh variables
                // whose accidental binding may be expanded by this invocation.
                let Some(parameter) = parameters.iter().find(|parameter| parameter.id == *name) else { return Some(ty.clone()); };
                if !active.insert(*name) { return None; }
                // Guard the original variable before following its binding:
                // alpha = List<alpha> must not expand forever as an application.
                let result = if let Some(value) = bindings.get(name).filter(|value| !value.is_same_variable(ty)) {
                    upper(value, bindings, parameters, active)
                } else {
                    parameter.bounds.iter().map(|bound| upper(bound, bindings, parameters, active))
                        .collect::<Option<Vec<_>>>().map(|mut bounds| match bounds.len() {
                            0 => Ty::object(), 1 => bounds.remove(0), _ => Ty::Intersection(bounds),
                        })
                };
                active.remove(name);
                return result;
            }
            match ty {
                Ty::DeferredInvocation(call) => call.pertinent_result.as_ref().and_then(|result| upper(result, bindings, parameters, active)),
                Ty::Enclosed(outer, member) => Some(Ty::enclosed(upper(outer, bindings, parameters, active)?, upper(member, bindings, parameters, active)?)),
                Ty::Applied(owner, arguments) => Some(Ty::Applied(*owner, arguments.iter().map(|argument| upper(argument, bindings, parameters, active)).collect::<Option<_>>()?)),
                Ty::Array(element) => Some(Ty::Array(Box::new(upper(element, bindings, parameters, active)?))),
                Ty::Intersection(bounds) => Some(Ty::Intersection(bounds.iter().map(|bound| upper(bound, bindings, parameters, active)).collect::<Option<_>>()?)),
                Ty::Wildcard(Some(_)) | Ty::WildcardSuper(_) => {
                    let scoped = bindings.iter().filter(|(name, _)| parameters.iter().any(|parameter| parameter.id == **name))
                        .map(|(name, ty)| (*name, ty.clone())).collect();
                    Some(crate::ty::generic::substitute(ty, &scoped))
                }
                _ => Some(ty.clone()),
            }
        }
        let upper = upper(&raw.return_ty, &inferred, &parameters, &mut HashSet::new());
        // Equality constraints from invariant arguments precede wildcard
        // inequalities: Collector<? super S, A, List<E>> fixes E from List<E>.
        fn bind_invariant(formal: &Ty, actual: &Ty, bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>) {
            match (formal, actual) {
                (Ty::Wildcard(_) | Ty::WildcardSuper(_), _) | (_, Ty::Wildcard(_) | Ty::WildcardSuper(_)) => {}
                (Ty::Applied(owner, args), Ty::Applied(other, actuals)) if owner == other => {
                    for (arg, actual) in args.iter().zip(actuals) { bind_invariant(arg, actual, bindings); }
                }
                (Ty::Array(element), Ty::Array(actual)) => bind_invariant(element, actual, bindings),
                (Ty::TypeVar(..), _) => crate::ty::generic::bind(formal, actual, bindings),
                _ => {}
            }
        }
        let projected_return = if matches!((&raw.return_ty, target), (Ty::Applied(a, _), Ty::Applied(b, _)) if a != b) {
            self.resolve_supertype_application_from(&raw.return_ty, &target.internal_name())
        } else {
            None
        };
        let match_return = projected_return.as_ref().unwrap_or(&raw.return_ty);
        let mut targets = HashMap::new();
        bind_invariant(match_return, target, &mut targets);
        crate::ty::generic::bind(match_return, target, &mut targets);
        fn bind_target_bounds(catalog: &ClassCatalog, formal: &Ty, target: &Ty, bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>) {
            match (formal, target) {
                // Descending through an outer wildcard can expose another
                // pair, e.g. Box<? extends T> against Box<? extends Void>.
                // Keep the two bounds aligned for the candidate check below.
                (Ty::Wildcard(Some(formal)), Ty::Wildcard(Some(target)))
                | (Ty::WildcardSuper(formal), Ty::WildcardSuper(target)) => {
                    bind_target_bounds(catalog, formal, target, bindings);
                }
                (_, Ty::Wildcard(Some(bound)) | Ty::WildcardSuper(bound)) => bind_target_bounds(catalog, formal, bound, bindings),
                (Ty::Applied(owner, arguments), Ty::Applied(other, targets)) if owner == other => {
                    for (argument, target) in arguments.iter().zip(targets) { bind_target_bounds(catalog, argument, target, bindings); }
                }
                // A wildcard may hide a supertype application below the
                // return's outermost layer (e.g. Mono<T> <: Publisher<T>).
                (Ty::Applied(_, _), Ty::Applied(owner, _)) => {
                    if let Some(projected @ Ty::Applied(..)) =
                        catalog.resolve_supertype_application_from(formal, owner.as_str())
                        && projected.internal_name() == owner.as_str()
                    {
                        bind_target_bounds(catalog, &projected, target, bindings);
                    }
                }
                (Ty::Enclosed(outer, member), Ty::Enclosed(target_outer, target_member)) => {
                    bind_target_bounds(catalog, outer, target_outer, bindings);bind_target_bounds(catalog, member, target_member, bindings);
                }
                (Ty::Array(element), Ty::Array(target)) => bind_target_bounds(catalog, element, target, bindings),
                (Ty::TypeVar(..), _) => crate::ty::generic::bind(formal, target, bindings),
                _ => {},
            }
        }
        // A wildcard's bound may itself contain invariant applied sections:
        // Consumer<Members<A>> <: Consumer<? super Members<B>> fixes A = B.
        // Existing invariant equalities retain precedence over these bounds.
        bind_target_bounds(self, match_return, target, &mut targets);
        targets.retain(|name, _| parameters.iter().any(|parameter| parameter.id == *name));
        if targets.is_empty() { return None; }
        let mut candidates = vec![];
        // A broad assignment target can still leave a throws variable free to
        // use the unchecked default from JLS 18.4.
        if let Ty::TypeVar(name, _) = &raw.return_ty
            && matches!(target, Ty::Class(owner) if matches!(owner.as_str(),
                "java/lang/Object" | "java/lang/Exception" | "java/lang/Throwable" | "java/lang/RuntimeException"))
            && self.method_throws(&raw.owner, &raw.name, &raw.descriptor).iter()
                .any(|thrown| matches!(thrown, Ty::TypeVar(variable, _) if variable == name))
            && upper.as_ref().is_some_and(|upper| {
                let bounds = if let Ty::Intersection(bounds) = upper { bounds.as_slice() } else { std::slice::from_ref(upper) };
                bounds.iter().all(|bound| matches!(bound, Ty::Class(owner) if matches!(owner.as_str(),
                    "java/lang/Object" | "java/lang/Exception" | "java/lang/Throwable")
                    || self.is_reference_assignable(&Ty::class("java/lang/Throwable"), bound)))
            })
        {
            let mut unchecked = inferred.clone();
            unchecked.insert(*name, Ty::class("java/lang/RuntimeException"));
            candidates.push(unchecked);
        }
        if let Ty::TypeVar(name, _) = &raw.return_ty
            && let Some(upper) = upper.as_ref()
            && (if mentions_proper_variable(target, &proper) { self.is_rigid_reference_assignable(upper, target) }
                else { self.is_reference_assignable(upper, target) })
        {
            let mut bounded = inferred.clone(); bounded.insert(*name, upper.clone()); candidates.push(bounded);
        }
        let mut exact = inferred.clone(); exact.extend(targets.clone());
        // If a sibling poly call (DeferredInvocation) bound a method type variable
        // to an unnameable capture while another argument is a lambda or method
        // reference whose formal type mentions that variable (e.g.
        // `compose(not(in(c)), Entry::getKey)`), try widening the capture variable
        // to its declared upper bound (usually Object) first, subject to verifying
        // the poly call accepts that wider target.
        let mut poly_capture_vars = HashSet::new();
        let raw_arg_types = raw.argument_types(self, arguments);
        let has_functional_arg = arguments
            .iter()
            .any(|arg| matches!(arg, Ty::Functional(_) | Ty::MethodReference(..)));
        fn mentions_var(ty: &Ty, var: crate::ty::TypeVariableId) -> bool {
            match ty {
                Ty::TypeVar(id, _) => *id == var,
                Ty::Enclosed(outer, member) => mentions_var(outer, var) || mentions_var(member, var),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(|a| mentions_var(a, var)),
                Ty::Array(elem) | Ty::Wildcard(Some(elem)) | Ty::WildcardSuper(elem) => mentions_var(elem, var),
                _ => false,
            }
        }
        if has_functional_arg {
            for (formal, actual) in raw_arg_types.iter().zip(arguments) {
                if matches!(actual, Ty::DeferredInvocation(_)) {
                    let mut local = HashMap::new();
                    self.bind_type_args(formal, actual, &mut local);
                    for (id, ty) in local {
                        if variables.contains(&id)
                            && !targets.contains_key(&id)
                            && ty.is_capture()
                            && raw_arg_types.iter().zip(arguments).any(|(other_formal, other_actual)| {
                                matches!(other_actual, Ty::Functional(_) | Ty::MethodReference(..))
                                    && mentions_var(other_formal, id)
                            })
                        {
                            poly_capture_vars.insert(id);
                        }
                    }
                    for parameter in &parameters {
                        let id = parameter.id;
                        if !exact.contains_key(&id)
                            && mentions_var(formal, id)
                            && raw_arg_types.iter().zip(arguments).any(|(other_formal, other_actual)| {
                                matches!(other_actual, Ty::Functional(_) | Ty::MethodReference(..))
                                    && mentions_var(other_formal, id)
                            })
                        {
                            poly_capture_vars.insert(id);
                        }
                    }
                }
            }
        }
        if !poly_capture_vars.is_empty() {
            let mut widened_cap = exact.clone();
            for id in &poly_capture_vars {
                let bound = parameters
                    .iter()
                    .find(|p| p.id == *id)
                    .and_then(|p| p.bounds.iter().find(|b| **b != Ty::object()).cloned())
                    .unwrap_or_else(Ty::object);
                widened_cap.insert(*id, bound);
            }
            candidates.push(widened_cap);
        }
        candidates.push(exact);
        fn collect_contravariant_vars(formal: &Ty, target: &Ty, out: &mut HashSet<crate::ty::TypeVariableId>) {
            match (formal, target) {
                (Ty::TypeVar(id, _), Ty::WildcardSuper(_)) => { out.insert(*id); }
                (Ty::Applied(owner, args), Ty::Applied(other, targets)) if owner == other => {
                    for (a, t) in args.iter().zip(targets) {
                        collect_contravariant_vars(a, t, out);
                    }
                }
                (Ty::Enclosed(o, m), Ty::Enclosed(to, tm)) => {
                    collect_contravariant_vars(o, to, out);
                    collect_contravariant_vars(m, tm, out);
                }
                _ => {}
            }
        }
        let mut contravariant_vars = HashSet::new();
        collect_contravariant_vars(match_return, target, &mut contravariant_vars);
        contravariant_vars.retain(|id| targets.contains_key(id));
        if !contravariant_vars.is_empty() {
            let mut widened = inferred.clone();
            widened.extend(targets);
            for id in contravariant_vars {
                widened.insert(id, Ty::object());
            }
            candidates.push(widened);
        }
        fn closed(ty: &Ty) -> bool {
            match ty {
                Ty::TypeVar(..) | Ty::DeferredInvocation(_) => false,
                Ty::Enclosed(outer, member) => closed(outer) && closed(member),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(closed),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => closed(ty),
                _ => true,
            }
        }
        if let Ty::TypeVar(name, bounds) = &raw.return_ty {
            // An unconstrained T extends F<T> has no finite expanded upper
            // bound. Keep the self reference as a variable so F<T> can prove
            // compatibility with F<?> without requiring F<?> <: F<F<?>>.
            // A finite chain of upper wildcards can use the same proof:
            // U extends F<U> implies F<? extends F<?>>. Each step consumes
            // a target argument, so we never expand the bound recursively.
            fn covers_recursive_bound(
                bound: &Ty,
                variable: crate::ty::TypeVariableId,
                target: &Ty,
            ) -> bool {
                let (Ty::Applied(owner, args), Ty::Applied(other, required)) = (bound, target)
                    else { return false };
                owner == other
                    && args.len() == required.len()
                    && args.iter().zip(required).all(|(arg, constraint)| match constraint {
                        Ty::Wildcard(None) => true,
                        Ty::Wildcard(Some(upper))
                            if matches!(arg, Ty::TypeVar(id, _) if *id == variable) =>
                        {
                            covers_recursive_bound(bound, variable, upper)
                        }
                        _ => false,
                    })
            }
            if upper.is_none()
                && !inferred.contains_key(name)
                && let Some(parameter) = parameters.iter().find(|p| p.id == *name)
                && parameter.bounds.iter().any(|bound| {
                    mentions_var(bound, *name)
                        && (target.is_reifiable() || covers_recursive_bound(bound, *name, target))
                })
            {
                let mut bounds: Vec<_> = parameter.bounds.iter()
                    .map(|bound| crate::ty::generic::substitute(bound, &inferred))
                    .collect();
                // Retain the proven finite projection alongside the original
                // bound. Its self reference has no bounds of its own.
                if !target.is_reifiable() {
                    bounds.push(target.clone());
                }
                let mut recursive = inferred.clone();
                recursive.insert(*name, Ty::TypeVar(*name, bounds));
                candidates.push(recursive);
            }
            let intersection_upper = inferred.get(name).cloned().or_else(|| {
                (bounds.iter().all(closed) && closed(target)).then(|| upper.clone()).flatten()
            });
            if let Some(upper) = intersection_upper {
                let mut intersection = inferred.clone();
                intersection.insert(*name, Ty::Intersection(vec![upper, target.clone()])); candidates.push(intersection);
            }
            if arguments.iter().any(Ty::contains_deferred_invocation) {
                let mut standalone_bindings = inferred.clone();
                for (formal, actual) in raw.argument_types(self, arguments).iter().zip(arguments) {
                    if actual.contains_deferred_invocation() {
                        self.bind_type_args(formal, &actual.standalone_type(), &mut standalone_bindings);
                    }
                }
                if let Some(value) = standalone_bindings.get(name) {
                    let mut fallback = inferred.clone();
                    fallback.insert(*name, value.clone());
                    candidates.push(fallback);
                }
            }
        }
        for mut bindings in candidates {
            incorporate(&mut bindings);
            let result = crate::ty::generic::substitute(&raw.return_ty, &bindings);
            // The target can still refer to this invocation's open variables
            // (identity() against Function<CallerT, identity.T>). Resolve those
            // links with this candidate, while Body proper variables stay rigid.
            let contextual = bindings.iter().filter(|(id, _)| variables.contains(id) && !proper.contains(id))
                .map(|(id, ty)| (*id, ty.clone())).collect::<HashMap<_, _>>();
            let target = crate::ty::generic::substitute(target, &contextual);
            if self.impossible_intersection(&result) || !self.is_reference_assignable(&result, &target)
                || !self.generic_arguments_assignable(&result, &target, false)
                || (mentions_proper_variable(&target, &proper) && !self.is_rigid_reference_assignable(&result, &target)) { continue; }
            if parameters.iter().any(|parameter| bindings.get(&parameter.id).is_some_and(|argument|
                parameter.bounds.iter().any(|bound| {
                    let bound = crate::ty::generic::substitute(bound, &bindings);
                    !self.is_reference_assignable(argument, &bound) || !self.generic_arguments_assignable(argument, &bound, false)
                        || (mentions_proper_variable(&bound, &proper) && !self.is_rigid_reference_assignable(argument, &bound))
                }))) { continue; }
            let mut candidate = raw.clone();
            candidate.params = raw.params.iter().map(|ty| crate::ty::generic::substitute(ty, &bindings)).collect();
            if candidate.argument_types(self, arguments).iter().zip(arguments).all(|(formal, actual)| {
                fn relax_unbound(
                    ty: &Ty,
                    variables: &HashSet<crate::ty::TypeVariableId>,
                    bindings: &HashMap<crate::ty::TypeVariableId, Ty>,
                ) -> Ty {
                    match ty {
                        Ty::TypeVar(id, bounds) if variables.contains(id) && !bindings.contains_key(id) => {
                            let upper = bounds.iter().filter(|b| **b != Ty::object()).cloned().collect::<Vec<_>>();
                            if upper.len() == 1 {
                                Ty::Wildcard(Some(Box::new(relax_unbound(&upper[0], variables, bindings))))
                            } else {
                                Ty::Wildcard(None)
                            }
                        }
                        Ty::Enclosed(outer, member) => Ty::enclosed(
                            relax_unbound(outer, variables, bindings),
                            relax_unbound(member, variables, bindings),
                        ),
                        Ty::Applied(owner, args) => Ty::Applied(
                            *owner,
                            args.iter().map(|a| relax_unbound(a, variables, bindings)).collect(),
                        ),
                        Ty::Array(elem) => Ty::Array(Box::new(relax_unbound(elem, variables, bindings))),
                        Ty::Wildcard(Some(b)) => Ty::Wildcard(Some(Box::new(relax_unbound(b, variables, bindings)))),
                        Ty::WildcardSuper(b) => Ty::WildcardSuper(Box::new(relax_unbound(b, variables, bindings))),
                        _ => ty.clone(),
                    }
                }
                fn has_wildcard(ty: &Ty) -> bool {
                    match ty {
                        Ty::Wildcard(_) | Ty::WildcardSuper(_) => true,
                        Ty::Enclosed(outer, member) => has_wildcard(outer) || has_wildcard(member),
                        Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(has_wildcard),
                        Ty::Array(elem) => has_wildcard(elem),
                        _ => false,
                    }
                }
                let relaxed_formal;
                let check_formal = if (matches!(actual, Ty::DeferredInvocation(_))
                    || has_wildcard(actual))
                    && variables.iter().any(|var| !bindings.contains_key(var))
                {
                    relaxed_formal = relax_unbound(formal, &variables, &bindings);
                    &relaxed_formal
                } else {
                    formal
                };
                let contextual;
                let actual = if let Ty::DeferredInvocation(call) = actual {
                    let Some(resolved) = self.deferred_invocation_result_constraints(call, check_formal, Some(&proper)) else { return false; };
                    contextual = resolved;
                    &contextual
                } else { actual };
                !self.impossible_intersection(check_formal) && conversion_score(self, check_formal, actual).is_some()
                    && self.generic_arguments_assignable(actual, check_formal, false)
                    && (!mentions_proper_variable(check_formal, &proper)
                        || matches!(actual, Ty::Functional(_) | Ty::MethodReference(..))
                        || self.is_rigid_reference_assignable(actual, check_formal))
            }) { return Some((candidate.params, result)); }
        }
        None
    }

    pub fn refine_method_signature(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        params: Vec<Ty>,
        result: Ty,
    ) {
        let mut state = self.inner.state.write().unwrap();
        if let Some(by_name) = state.methods.get_mut(owner)
            && let Some(methods) = by_name.get_mut(name)
            && let Some(method) = methods.iter_mut().find(|m| m.descriptor == descriptor)
        {
            method.params = params;
            method.return_ty = result;
        }
    }

    pub(crate) fn type_bindings_for_member(&self, receiver: &Ty, member_owner: &str) -> HashMap<crate::ty::TypeVariableId, Ty> {
        // Direct receivers need no hierarchy walk. Raw types bind no variables,
        // while nested and inherited receivers still need the outer scopes below.
        match receiver {
            Ty::Class(owner) if owner.as_str() == member_owner => {
                self.ensure_loaded(member_owner);
                return HashMap::new();
            }
            Ty::Applied(owner, arguments) if owner.as_str() == member_owner => {
                return self.class_type_parameters_arc(member_owner).iter()
                    .map(|parameter| parameter.id).zip(arguments.iter().cloned()).collect();
            }
            _ => {}
        }
        let mut queue = VecDeque::from([(receiver.clone(), HashMap::<crate::ty::TypeVariableId, Ty>::new())]);
        let mut seen = HashSet::new();
        let mut seen_vars = HashSet::new();
        while let Some((mut ty, mut bindings)) = queue.pop_front() {
            if let Ty::TypeVar(id, bounds) = &ty {
                if !seen_vars.insert(*id) {
                    continue;
                }
                let unpacked = if bounds.is_empty() && !ty.is_capture() {
                    self.declared_variable_bounds(*id).unwrap_or_default()
                } else {
                    bounds.clone()
                };
                for bound in unpacked {
                    if !matches!(bound, Ty::WildcardSuper(_)) {
                        queue.push_back((bound, bindings.clone()));
                    }
                }
                continue;
            }
            if let Ty::Intersection(bounds) = &ty {
                for bound in bounds {
                    queue.push_back((bound.clone(), bindings.clone()));
                }
                continue;
            }
            let mut enclosing_outer: Option<Ty> = None;
            while let Ty::Enclosed(outer, member) = ty {
                bindings.extend(self.type_bindings_for_member(&outer, &outer.internal_name()));
                enclosing_outer = Some(*outer);
                ty = *member;
            }
            let owner = ty.internal_name();
            if !seen.insert(owner.clone()) {
                continue;
            }
            self.ensure_loaded(&owner);
            let parameters = self.class_type_parameters(&owner);
            let raw = matches!(ty, Ty::Class(_)) && !parameters.is_empty();
            if let Ty::Applied(_, arguments) = &ty {
                bindings.extend(
                    parameters
                        .iter()
                        .map(|p| p.id)
                        .zip(arguments.iter().cloned()),
                );
            } else if raw {
                // A raw receiver supplies no fixed inference witnesses. In
                // particular, raw constructor arguments still infer their own
                // parameters before the resulting class type is erased.
                for parameter in &parameters { bindings.remove(&parameter.id); }
            }
            if owner == member_owner {
                return bindings;
            }
            let (parents, parent_enclosing) = {
                let state = self.inner.state.read().unwrap();
                (
                    state.parent_types.get(&owner).cloned().unwrap_or_default(),
                    state
                        .parent_enclosing_types
                        .get(&owner)
                        .cloned()
                        .unwrap_or_default(),
                )
            };
            for parent in parents {
                let parent_name = parent.internal_name();
                let mut next_bindings = HashMap::new();
                if let Some((_, enclosing)) = parent_enclosing
                    .iter()
                    .find(|(name, _)| *name == parent_name)
                {
                    for outer in enclosing {
                        let parameters = self.class_type_parameters(&outer.internal_name());
                        let outer = crate::ty::generic::substitute(outer, &bindings);
                        if let Ty::Applied(_, arguments) = outer {
                            next_bindings.extend(
                                parameters.iter().map(|p| p.id).zip(
                                    arguments
                                        .into_iter()
                                        .map(|arg| if raw { arg.erasure() } else { arg }),
                                ),
                            );
                        } else {
                            next_bindings.extend(parameters.iter().map(|p| {
                                (
                                    p.id,
                                    p.bounds.first().map(Ty::erasure).unwrap_or_else(Ty::object),
                                )
                            }));
                        }
                    }
                } else if !raw
                    && let Some(parent_outer) = self.type_enclosing_instance(&parent_name)
                {
                    let parent_outer_name = parent_outer.internal_name();
                    let current_outer = enclosing_outer.clone().or_else(|| {
                        self.type_enclosing_instance(&owner)
                            .map(|outer| crate::ty::generic::substitute(&outer, &bindings))
                    });
                    if let Some(current_outer) = current_outer
                        && self.is_subtype(&current_outer.internal_name(), &parent_outer_name)
                    {
                        next_bindings
                            .extend(self.type_bindings_for_member(&current_outer, &parent_outer_name));
                    }
                }
                let parent = if raw {
                    parent.erasure()
                } else {
                    crate::ty::generic::substitute(&parent, &bindings)
                };
                queue.push_back((parent, next_bindings));
            }
        }
        HashMap::new()
    }

    fn erased_member(&self, mut method: MethodRef) -> MethodRef {
        if let Some(erased) = crate::ty::descriptor::method_descriptor_to_sig(&method.name, &method.descriptor) {
            // Constructor lookup removes captured-local/enclosing-instance
            // parameters before validation sees the source argument list.
            let prefix = if method.name == "<init>" && erased.params.len() > method.params.len() {
                self.local_class(&method.owner).map_or(0, |info| usize::from(info.captures_enclosing_this))
            } else { 0 };
            method.params = if method.name == "<init>" && erased.params.len() > method.params.len() {
                erased.params[prefix..prefix + method.params.len()].to_vec()
            } else { erased.params };
            method.return_ty = erased.return_type;
        } else {
            method.params = method.params.iter().map(Ty::erasure).collect();
            method.return_ty = method.return_ty.erasure();
        }
        method
    }

    /// View an inherited declaration at the receiving type, without starting
    /// invocation inference. Raw supertypes erase their instance members even
    /// when this query supplies no actual arguments.
    pub(crate) fn inherited_method_type(&self, method: MethodRef, receiver: &Ty) -> MethodRef {
        if self.raw_instance_invocation(receiver, &method) { self.erased_member(method) }
        else { self.instantiate(method, Some(receiver), &[]) }
    }

    /// Prefix arguments can fix a varargs element through invariant type
    /// arguments, e.g. List<T> fixes T but T and List<? extends T> do not.
    /// Apply only those equalities when deciding between T[] and expanded T.
    pub(crate) fn varargs_array_from_invariant_prefix(&self, method: &MethodRef, actual: &[Ty]) -> Ty {
        fn equalities(formal: &Ty, actual: &Ty, bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>) {
            match (formal, actual) {
                (_, Ty::Wildcard(_) | Ty::WildcardSuper(_)) | (Ty::Wildcard(_) | Ty::WildcardSuper(_), _) => {}
                (Ty::TypeVar(..), _) => crate::ty::generic::bind(formal, actual, bindings),
                (Ty::Array(formal), Ty::Array(actual)) => equalities(formal, actual, bindings),
                (Ty::Applied(owner, args), Ty::Applied(other, actuals)) if owner == other => {
                    for (formal, actual) in args.iter().zip(actuals) { equalities(formal, actual, bindings); }
                }
                (Ty::Enclosed(outer, member), Ty::Enclosed(actual_outer, actual_member)) => {
                    equalities(outer, actual_outer, bindings); equalities(member, actual_member, bindings);
                }
                _ => {}
            }
        }
        let last = method.params.len() - 1;
        let mut bindings = HashMap::new();
        for (formal, actual) in method.params[..last].iter().zip(actual) {
            let Ty::Applied(owner, args) = formal else { continue; };
            let projection = self.resolve_supertype_application_from(actual, owner);
            if let Some(Ty::Applied(_, actuals)) = projection {
                for (formal, actual) in args.iter().zip(&actuals) { equalities(formal, actual, &mut bindings); }
            }
        }
        crate::ty::generic::substitute(&method.params[last], &bindings)
    }

    pub(crate) fn instantiate(
        &self,
        mut method: MethodRef,
        receiver: Option<&Ty>,
        args: &[Ty],
    ) -> MethodRef {
        fn needs_substitution(ty: &Ty) -> bool {
            match ty {
                Ty::TypeVar(..) | Ty::Wildcard(Some(_)) | Ty::WildcardSuper(_) => true,
                Ty::Applied(_, args) | Ty::Intersection(args) => {
                    args.iter().any(needs_substitution)
                }
                Ty::Enclosed(outer, member) => needs_substitution(outer) || needs_substitution(member),
                Ty::Array(element) => needs_substitution(element),
                _ => false,
            }
        }
        // Empty arguments on a method with parameters request a declaration
        // signature (e.g. bridge matching), rather than invocation inference.
        if (!args.is_empty() || method.params.is_empty())
            && let Some(receiver) = receiver && self.raw_instance_invocation(receiver, &method) {
            // The JVM descriptor erases both class and method variables.
            // Its erasure is authoritative for free outer variables in .class
            // signatures too, whose bounds live in another class file.
            return self.erased_member(method);
        }
        if !needs_substitution(&method.return_ty) && !method.params.iter().any(needs_substitution) {
            if self.has_unchecked_arguments(&method, args) {
                method.return_ty = method.return_ty.erasure();
            }
            return method;
        }
        let mut receiver_bindings = receiver
            .map(|recv| self.type_bindings_for_member(recv, &method.owner))
            .unwrap_or_default();

        let method_variables = self.method_type_param_names(&method);
        for name in &method_variables {
            receiver_bindings.remove(name);
        }
        let mut bindings = receiver_bindings.clone();
        let mut fixed = receiver_bindings.keys().copied().collect::<HashSet<_>>();
        if receiver.is_some() && method.name != "<init>" {
            for parameter in self.class_type_parameters(&method.owner) {
                if !method_variables.contains(&parameter.id) {
                    fixed.insert(parameter.id);
                }
            }
        }
        fn fixed_variables(ty: &Ty, fixed: &mut HashSet<crate::ty::TypeVariableId>) {
            match ty {
                Ty::TypeVar(name, _) => {
                    fixed.insert(*name);
                }
                Ty::Enclosed(outer, member) => { fixed_variables(outer, fixed);fixed_variables(member, fixed); }
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => {
                    fixed_variables(ty, fixed)
                }
                Ty::Applied(_, types) | Ty::Intersection(types) => {
                    for ty in types {
                        fixed_variables(ty, fixed);
                    }
                }
                _ => {}
            }
        }
        for ty in receiver_bindings.values() {
            fixed_variables(ty, &mut fixed);
        }
        // A constructor variable can have a bound such as C extends F<V>
        // where V belongs to the constructed class. Substitute its fixed
        // value when reducing wildcard constraints on C as well.
        let mut inferred = if method.name == "<init>" && !method_variables.is_empty() {
            receiver_bindings.clone()
        } else {
            HashMap::new()
        };
        for (expected, actual) in method.argument_types(self, args).iter().zip(args) {
            let expected = crate::ty::generic::substitute(expected, &receiver_bindings);
            if let Ty::TypeVar(name, _) = &expected
                && let Some(Ty::Applied(previous_owner, _)) = inferred.get(name)
                && let Ty::Class(actual_owner) = actual
                && ((actual_owner == previous_owner && !self.class_type_parameters(actual_owner).is_empty())
                    || matches!(self.resolve_supertype_application(actual_owner, &[], previous_owner), Some(Ty::Class(_))))
                && method.params.iter().zip(args).any(|(formal, argument)| {
                    let Ty::Applied(owner, parameters) = formal else { return false; };
                    let applied = match argument {
                        Ty::Applied(actual_owner, _) if actual_owner == owner => Some(argument.clone()),
                        Ty::Applied(actual_owner, arguments) => self.resolve_supertype_application(actual_owner, arguments, owner),
                        Ty::Class(actual_owner) => self.resolve_supertype_application(actual_owner, &[], owner),
                        _ => None,
                    };
                    matches!(applied, Some(Ty::Applied(_, arguments)) if parameters.iter().zip(&arguments).any(|(parameter, argument)|
                        matches!(parameter, Ty::TypeVar(variable, _) if variable == name)
                            && !matches!(argument, Ty::Wildcard(_) | Ty::WildcardSuper(_))))
                })
            {
                // Preserve an invariant equality from an earlier argument.
                // The raw argument contributes an unchecked conversion.
                continue;
            }
            self.bind_type_args(&expected, actual, &mut inferred);
        }
        for (name, ty) in inferred {
            if !fixed.contains(&name) {
                bindings.insert(name, ty);
            }
        }
        let receiver_type = receiver.cloned().unwrap_or_else(|| Ty::class(&method.owner));
        let parameters = self.function_type_parameters(&receiver_type, &method);
        self.incorporate_invocation_bounds(&parameters, &method, args, &receiver_bindings, &mut bindings);
        let bindings = resolve_inference_bindings(&bindings, &method_variables);
        method.return_ty = crate::ty::generic::substitute(&method.return_ty, &bindings);
        if let Ty::TypeVar(id, bounds) = &method.return_ty
            && bounds.is_empty()
            && !method.return_ty.is_capture()
            && let Some(declared) = self.declared_variable_bounds(*id)
        {
            method.return_ty = Ty::TypeVar(
                *id,
                declared
                    .iter()
                    .map(|bound| crate::ty::generic::substitute(bound, &bindings))
                    .collect(),
            );
        }
        let unbound_bounds: HashMap<_, Vec<Ty>> = parameters
            .iter()
            .filter(|p| !bindings.contains_key(&p.id) && !p.bounds.is_empty())
            .map(|p| {
                (
                    p.id,
                    p.bounds
                        .iter()
                        .map(|b| crate::ty::generic::substitute(b, &bindings))
                        .collect(),
                )
            })
            .collect();
        fn refresh_typevar_bounds(
            ty: &Ty,
            unbound_bounds: &HashMap<crate::ty::TypeVariableId, Vec<Ty>>,
        ) -> Ty {
            match ty {
                Ty::TypeVar(id, _) if !ty.is_capture() => match unbound_bounds.get(id) {
                    Some(bounds) => Ty::TypeVar(*id, bounds.clone()),
                    None => ty.clone(),
                },
                Ty::Applied(owner, args) => Ty::Applied(
                    *owner,
                    args.iter()
                        .map(|a| refresh_typevar_bounds(a, unbound_bounds))
                        .collect(),
                ),
                Ty::Enclosed(outer, member) => Ty::enclosed(
                    refresh_typevar_bounds(outer, unbound_bounds),
                    refresh_typevar_bounds(member, unbound_bounds),
                ),
                Ty::Array(inner) => Ty::Array(Box::new(refresh_typevar_bounds(inner, unbound_bounds))),
                Ty::Wildcard(Some(inner)) => {
                    Ty::Wildcard(Some(Box::new(refresh_typevar_bounds(inner, unbound_bounds))))
                }
                Ty::WildcardSuper(inner) => {
                    Ty::WildcardSuper(Box::new(refresh_typevar_bounds(inner, unbound_bounds)))
                }
                Ty::Intersection(bounds) => Ty::Intersection(
                    bounds
                        .iter()
                        .map(|b| refresh_typevar_bounds(b, unbound_bounds))
                        .collect(),
                ),
                _ => ty.clone(),
            }
        }
        method.params = method
            .params
            .iter()
            .map(|ty| {
                let sub = crate::ty::generic::substitute(ty, &bindings);
                if unbound_bounds.is_empty() {
                    sub
                } else {
                    refresh_typevar_bounds(&sub, &unbound_bounds)
                }
            })
            .collect();
        let has_unchecked_bound = parameters.iter().any(|parameter| {
            if receiver_bindings.contains_key(&parameter.id) {
                return false;
            }
            let Some(bound_arg) = bindings.get(&parameter.id) else {
                return false;
            };
            parameter.bounds.iter().any(|bound| {
                let expected_bound = crate::ty::generic::substitute(bound, &bindings);
                self.is_reference_assignable(bound_arg, &expected_bound)
                    && self.generic_arguments_assignable(bound_arg, &expected_bound, false)
                    && !self.generic_arguments_assignable_without_unchecked(
                        bound_arg,
                        &expected_bound,
                        false,
                    )
            })
        });
        if self.has_unchecked_arguments(&method, args) || has_unchecked_bound {
            method.return_ty = method.return_ty.erasure();
        }
        method
    }

    fn is_raw_unchecked_conversion(&self, actual: &Ty, expected: &Ty) -> bool {
        let expected = match expected {
            Ty::Wildcard(Some(bound)) => bound.as_ref(),
            other => other,
        };
        let Ty::Applied(_, parameters) = expected else {
            return false;
        };
        if parameters
            .iter()
            .all(|param| matches!(param, Ty::Wildcard(None)))
        {
            return false;
        }
        let Ty::Class(owner) = actual else {
            return false;
        };
        self.ensure_loaded(owner.as_str());
        let raw = self
            .inner
            .state
            .read()
            .unwrap()
            .type_parameters
            .get(owner.as_str())
            .is_some_and(|params| !params.is_empty());
        raw && self.is_reference_assignable(actual, expected)
    }

    fn has_unchecked_arguments(&self, method: &MethodRef, args: &[Ty]) -> bool {
        if args.is_empty()
            || !method
                .params
                .iter()
                .any(|param| matches!(param, Ty::Applied(..) | Ty::Array(_)))
        {
            return false;
        }
        method
            .argument_types(self, args)
            .iter()
            .zip(args)
            .any(|(expected, actual)| {
                if self.is_raw_unchecked_conversion(actual, expected) {
                    return true;
                }
                if let Ty::Functional(shape) = actual
                    && let Some(results) = &shape.result_types
                    && let Some(sam) = self.functional_method_for_type(expected)
                    && sam.return_ty != Ty::Void
                {
                    return results
                        .iter()
                        .any(|r| self.is_raw_unchecked_conversion(r, &sam.return_ty));
                }
                false
            })
    }

    pub(crate) fn bind_type_args(&self, expected: &Ty, actual: &Ty, bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>) {
        if let Ty::DeferredInvocation(call) = actual {
            if let Some(result) = &call.pertinent_result { self.bind_type_args(expected, result, bindings); }
            return;
        }
        if let Ty::Enclosed(outer, member) = expected {
            if let Ty::Enclosed(actual_outer, actual_member) = actual {
                self.bind_type_args(outer, actual_outer, bindings);self.bind_type_args(member, actual_member, bindings);
            } else { self.bind_type_args(member, actual, bindings); }
            return;
        }
        if let Ty::Enclosed(_, member) = actual && matches!(expected, Ty::Class(_) | Ty::Applied(..)) {
            if actual.internal_name() != expected.internal_name()
                && let Some(projected) = self.resolve_supertype_application_from(actual, &expected.internal_name()) {
                self.bind_type_args(expected, &projected, bindings);
            } else { self.bind_type_args(expected, member, bindings); }
            return;
        }
        if let Ty::Conditional(standalone, _) = actual {
            self.bind_type_args(expected, standalone, bindings);
            return;
        }
        if let Ty::Functional(shape) = actual {
            if let Some(method) = self.functional_method_for_type(expected) {
                if let Some(param_types) = &shape.param_types
                    && param_types.len() == method.params.len()
                {
                    for (formal, actual_param) in method.params.iter().zip(param_types.iter()) {
                        self.bind_type_args(formal, actual_param, bindings);
                    }
                }
                if shape.structural
                    && let Some(results) = &shape.result_types
                    && method.return_ty != Ty::Void
                {
                    for result in results {
                        if *result != Ty::Void {
                            self.bind_type_args(&method.return_ty, result, bindings);
                        }
                    }
                }
            }
            return;
        }
        if let Ty::TypeVar(name, _) = expected {
            if actual == expected || actual.is_same_variable(expected)
                || matches!(
                    actual,
                    Ty::Functional(_) | Ty::MethodReference(..) | Ty::Null
                )
            {
                return;
            }
            if !self.simple_inference_bounds_match(expected, actual) {
                return;
            }
            let value = match actual {
                Ty::Wildcard(Some(bound)) => {
                    boxing_type(bound).unwrap_or_else(|| (**bound).clone())
                }
                Ty::WildcardSuper(_) => Ty::object(),
                other => boxing_type(other).unwrap_or_else(|| other.clone()),
            };
            let value = bindings
                .get(name)
                .map(|previous| self.least_upper_bound(previous, &value))
                .unwrap_or(value);
            bindings.insert(*name, value);
            return;
        }
        if let (Ty::Array(expected), Ty::Array(actual)) = (expected, actual) {
            self.bind_type_args(expected, actual, bindings);
            return;
        }
        if let Ty::Wildcard(Some(bound)) = expected {
            let unwrapped;
            let actual = match actual {
                Ty::Wildcard(Some(bound)) => bound.as_ref(),
                Ty::TypeVar(_, bounds) if actual.is_capture() => {
                    let mut uppers = bounds
                        .iter()
                        .filter(|b| !matches!(b, Ty::WildcardSuper(_)) && **b != Ty::object())
                        .cloned()
                        .collect::<Vec<_>>();
                    if uppers.len() > 1 {
                        let snapshot = uppers.clone();
                        uppers.retain(|b| {
                            !snapshot.iter().any(|other| {
                                other != b
                                    && self.is_reference_assignable(other, b)
                                    && self.generic_arguments_assignable(other, b, false)
                            })
                        });
                    }
                    match uppers.len() {
                        0 => actual,
                        1 => {
                            unwrapped = uppers.into_iter().next().unwrap();
                            &unwrapped
                        }
                        _ => {
                            unwrapped = Ty::Intersection(uppers);
                            &unwrapped
                        }
                    }
                }
                other => other,
            };
            self.bind_type_args(bound, actual, bindings);
            return;
        }
        if let Ty::WildcardSuper(bound) = expected {
            let actual = match actual {
                Ty::WildcardSuper(bound) => bound.as_ref(),
                other => other,
            };
            if let Ty::TypeVar(name, declared_bounds) = bound.as_ref() {
                // For ? super C against capture(? super U), U constrains C
                // from above. Keep the caller's variable or raw class when
                // combining that constraint with a parameterized bound.
                let actual = if let Ty::TypeVar(_, bounds) = actual
                    && actual.is_capture()
                    && declared_bounds.iter().any(|b| matches!(b, Ty::Applied(..)))
                {
                    bounds.iter().find_map(|b| match b {
                        Ty::WildcardSuper(lower) if matches!(lower.as_ref(), Ty::TypeVar(..) | Ty::Class(_)) =>
                            Some(lower.as_ref()),
                        _ => None,
                    }).unwrap_or(actual)
                } else {
                    actual
                };
                let value = boxing_type(actual).unwrap_or_else(|| actual.clone());
                let inference = HashSet::from([*name]);
                let subtype = |actual: &Ty, expected: &Ty| {
                    if contains_fixed_variable(expected, &inference) {
                        self.is_rigid_reference_assignable(actual, expected)
                    } else { self.is_reference_assignable(actual, expected) }
                };
                let mut value = match bindings.get(name) {
                    Some(previous) if subtype(previous, &value) => previous.clone(),
                    Some(previous) if subtype(&value, previous) => value,
                    Some(previous) => Ty::Intersection(vec![previous.clone(), value]),
                    None => value,
                };
                // A variable below a ? super argument is constrained from
                // above. Its declared upper bounds participate in the GLB,
                // rather than requiring the argument itself to satisfy them.
                let mut provisional = bindings.clone(); provisional.insert(*name, value.clone());
                for upper in declared_bounds {
                    let upper = crate::ty::generic::substitute(upper, &provisional);
                    if value.is_capture()
                        && upper != Ty::object()
                        && self.is_rigid_reference_assignable(&upper, &value)
                        && self.generic_arguments_assignable(&upper, &value, false)
                    {
                        value = upper;
                    } else if !self.is_reference_assignable(&value, &upper)
                        || !self.generic_arguments_assignable(&value, &upper, false)
                    {
                        match &mut value {
                            Ty::Intersection(bounds) => { if !bounds.contains(&upper) { bounds.push(upper); } }
                            _ => value = Ty::Intersection(vec![value, upper]),
                        }
                    }
                }
                bindings.insert(*name, value);
            } else {
                let actual = match actual {
                    Ty::TypeVar(_, bounds) if actual.is_capture() => bounds
                        .iter()
                        .find_map(|b| match b {
                            Ty::WildcardSuper(inner) => Some(inner.as_ref()),
                            _ => None,
                        })
                        .unwrap_or(actual),
                    other => other,
                };
                self.bind_type_args(bound, actual, bindings);
            }
            return;
        }
        let Ty::Applied(exp_owner, _) = expected else {
            return;
        };
        if let Some(upper_raw) = Self::invocation_capture_upper(actual) {
            // Solve a parameterized formal against the captured upper view when
            // any formal argument slot is invariant (a nested wildcard itself is
            // never an invariant variable binding). When every formal slot is a
            // wildcard (e.g. `Entry<? extends K, ? extends List<? extends V>>`),
            // bind directly against the uncaptured upper bound so we do not
            // invent fresh InvocationUpper captures that `actual` is not a subtype of.
            let needs_capture = matches!(
                expected,
                Ty::Applied(_, args)
                    if args.iter().any(|arg| !matches!(arg, Ty::Wildcard(_) | Ty::WildcardSuper(_)))
            );
            let upper = if needs_capture {
                self.invocation_capture_view(actual).unwrap_or(upper_raw)
            } else {
                upper_raw
            };
            match upper {
                Ty::Intersection(bounds) => {
                    for bound in bounds { self.bind_type_args(expected, &bound, bindings); }
                }
                upper => self.bind_type_args(expected, &upper, bindings),
            }
            return;
        }
        if let Ty::TypeVar(id, bounds) = actual {
            let resolved;
            let effective = if bounds.is_empty() && !actual.is_capture() {
                resolved = self.declared_variable_bounds(*id).unwrap_or_default();
                resolved.as_slice()
            } else {
                bounds.as_slice()
            };
            for bound in effective {
                if !matches!(bound, Ty::WildcardSuper(_))
                    && !matches!(bound, Ty::TypeVar(other, _) if other == id)
                {
                    self.bind_type_args(expected, bound, bindings);
                }
            }
            return;
        }
        if let Ty::Intersection(bounds) = actual {
            for bound in bounds {
                if !matches!(bound, Ty::WildcardSuper(_)) {
                    self.bind_type_args(expected, bound, bindings);
                }
            }
            return;
        }
        let (act_owner, act_args) = match actual {
            Ty::Class(name) => (*name, Vec::new()),
            Ty::Applied(name, args) => (*name, args.clone()),
            _ => return,
        };
        if act_args.is_empty() {
            self.ensure_loaded(act_owner.as_str());
            if self
                .inner
                .state
                .read()
                .unwrap()
                .type_parameters
                .get(act_owner.as_str())
                .is_some_and(|p| !p.is_empty())
            {
                // Raw arguments contribute an unchecked conversion, not an
                // inference constraint containing their undeclared variables.
                return;
            }
        }
        if act_owner == *exp_owner {
            if let (Ty::Applied(_, expected), Ty::Applied(_, actual)) = (expected, actual) {
                for (expected, actual) in expected.iter().zip(actual) {
                    if let Ty::TypeVar(name, _) = expected
                        && matches!(actual, Ty::Wildcard(_) | Ty::WildcardSuper(_))
                    {
                        // A wildcard nested below the argument's top level
                        // has not undergone capture conversion and cannot be
                        // a solution for an invariant inference variable.
                        let _ = name;
                    } else if matches!(expected, Ty::TypeVar(..)) {
                        if actual == expected || actual.is_same_variable(expected) {
                            continue;
                        }
                        if self.simple_inference_bounds_match(expected, actual) {
                            // A previous ? super constraint may have selected
                            // the declared bound (or its erasure). An invariant
                            // argument supplies a more precise equality.
                            if let Ty::TypeVar(name, bounds) = expected
                                && let Some(previous) = bindings.get(name)
                                && ((self.is_rigid_reference_assignable(previous, actual)
                                    && self.generic_arguments_assignable(previous, actual, false))
                                    || (bounds.iter().any(|b| b == previous
                                            || matches!((b, previous), (Ty::Applied(owner, _), Ty::Class(raw)) if owner == raw))
                                        && self.is_rigid_reference_assignable(actual, previous)
                                        && self.generic_arguments_assignable(actual, previous, false)))
                            {
                                bindings.insert(*name, actual.clone());
                            } else {
                                crate::ty::generic::bind(expected, actual, bindings);
                            }
                        }
                    } else {
                        self.bind_type_args(expected, actual, bindings);
                    }
                }
            }
            return;
        }
        if let Some(super_ty) =
            self.resolve_supertype_application(act_owner.as_str(), &act_args, exp_owner.as_str())
        {
            self.bind_type_args(expected, &super_ty, bindings);
        }
    }

    fn incorporate_invocation_bounds(
        &self,
        parameters: &[crate::ty::TypeParam],
        method: &MethodRef,
        args: &[Ty],
        receiver_bindings: &HashMap<crate::ty::TypeVariableId, Ty>,
        bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>,
    ) {
        // Symbolic caller and callee variables can have the same spelling and
        // upper bounds. bind_type_args skips that apparent identity. A void
        // invocation has no result constraints: retain its direct argument as
        // a lower bound when declared-bound incorporation solves the variable.
        // Invariant type arguments do not contribute this subtype constraint.
        let lower_bounds = if method.return_ty == Ty::Void {
            method.argument_types(self, args).iter().zip(args).filter_map(|(formal, actual)| {
                let formal = crate::ty::generic::substitute(formal, receiver_bindings);
                let actual = match actual { Ty::Conditional(standalone, _) => standalone.as_ref(), _ => actual };
                match &formal {
                    Ty::TypeVar(name, _) if formal == *actual && !bindings.contains_key(name) => Some((*name, actual.clone())),
                    _ => None,
                }
            }).collect::<Vec<_>>()
        } else { Vec::new() };
        fn invariant_variables(ty: &Ty, names: &mut HashSet<crate::ty::TypeVariableId>) {
            match ty {
                Ty::TypeVar(name, _) => { names.insert(*name); }
                Ty::Enclosed(outer, member) => {
                    invariant_variables(outer, names);
                    invariant_variables(member, names);
                }
                Ty::Applied(_, args) => {
                    for arg in args {
                        match arg {
                            // `? extends T` at the top level of an applied formal is a covariant lower bound on T, not an invariant equality.
                            Ty::Wildcard(Some(inner)) if matches!(inner.as_ref(), Ty::TypeVar(..)) => {}
                            _ => invariant_variables(arg, names),
                        }
                    }
                }
                Ty::Intersection(args) => {
                    for arg in args { invariant_variables(arg, names); }
                }
                Ty::Array(inner) | Ty::Wildcard(Some(inner)) | Ty::WildcardSuper(inner) => {
                    invariant_variables(inner, names);
                }
                _ => {}
            }
        }
        let mut invariant_eqs = HashSet::new();
        for formal in method.argument_types(self, args) {
            let formal = crate::ty::generic::substitute(&formal, receiver_bindings);
            if !matches!(formal, Ty::TypeVar(..)) {
                invariant_variables(&formal, &mut invariant_eqs);
            }
        }
        self.incorporate_method_bounds(parameters, bindings, &invariant_eqs);
        for (name, lower) in lower_bounds {
            if let Some(inferred) = bindings.get(&name) {
                bindings.insert(name, self.least_upper_bound(inferred, &lower));
            }
        }
        // Direct proper arguments supply lower bounds. A dependent B <: A
        // must widen their current A solution; an invariant nested occurrence
        // instead fixes an equality and cannot be widened this way.
        fn proper(ty: &Ty, variables: &HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::DeferredInvocation(_) => false,
                Ty::Conditional(..) if ty.contains_deferred_invocation() => false,
                Ty::TypeVar(id, _) => id.is_declaration() && !variables.contains(id),
                Ty::Functional(_) | Ty::MethodReference(..) | Ty::Null => false,
                Ty::Enclosed(outer, member) => proper(outer, variables) && proper(member, variables),
                Ty::Applied(_, arguments) | Ty::Intersection(arguments) => arguments.iter().all(|ty| proper(ty, variables)),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => proper(ty, variables),
                _ => true,
            }
        }
        fn variables(ty: &Ty, names: &mut HashSet<crate::ty::TypeVariableId>) {
            match ty {
                Ty::DeferredInvocation(call) => { if let Some(result) = &call.pertinent_result { variables(result, names); } }
                Ty::Conditional(_, branches) if ty.contains_deferred_invocation() => { for branch in branches { variables(branch, names); } }
                Ty::TypeVar(name, _) => { names.insert(*name); }
                Ty::Enclosed(outer, member) => { variables(outer, names); variables(member, names); }
                Ty::Applied(_, args) | Ty::Intersection(args) => { for arg in args { variables(arg, names); } }
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => variables(ty, names),
                _ => {},
            }
        }
        let method_variables = parameters.iter().map(|parameter| parameter.id).collect::<HashSet<_>>();
        let mut equalities = HashSet::new();
        let mut lower_names = HashSet::new();
        for (formal, actual) in method.argument_types(self, args).iter().zip(args) {
            let formal = crate::ty::generic::substitute(formal, receiver_bindings);
            match formal {
                Ty::TypeVar(name, _) if proper(actual, &method_variables) => { lower_names.insert(name); }
                Ty::TypeVar(..) => {},
                _ => variables(&formal, &mut equalities),
            }
        }
        lower_names.retain(|name| !equalities.contains(name) && parameters.iter().any(|p| p.id == *name));
        for _ in 0..parameters.len() {
            let mut changed = false;
            for parameter in parameters {
                let Some(lower) = bindings.get(&parameter.id).filter(|ty| proper(ty, &method_variables)).cloned() else { continue; };
                for bound in &parameter.bounds {
                    let Ty::TypeVar(name, _) = bound else { continue; };
                    if !lower_names.contains(name) { continue; }
                    let Some(previous) = bindings.get(name).filter(|ty| proper(ty, &method_variables)).cloned() else { continue; };
                    let upper = self.least_upper_bound(&previous, &lower);
                    if upper != previous { bindings.insert(*name, upper); changed = true; }
                }
            }
            if !changed { break; }
        }
    }

    fn incorporate_method_bounds(
        &self,
        parameters: &[crate::ty::TypeParam],
        bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>,
        equalities: &HashSet<crate::ty::TypeVariableId>,
    ) {
        fn witnesses<'a>(catalog: &ClassCatalog, actual: &Ty, output: &mut Vec<Ty>) {
            match actual {
                Ty::TypeVar(id, bounds) => {
                    let resolved;
                    let effective = if bounds.is_empty() && !actual.is_capture() {
                        resolved = catalog.declared_variable_bounds(*id).unwrap_or_default();
                        resolved.as_slice()
                    } else {
                        bounds.as_slice()
                    };
                    for bound in effective.iter().filter(|bound| !matches!(bound, Ty::WildcardSuper(_))) {
                        witnesses(catalog, bound, output);
                    }
                }
                Ty::Intersection(bounds) => {
                    for bound in bounds.iter().filter(|bound| !matches!(bound, Ty::WildcardSuper(_))) {
                        witnesses(catalog, bound, output);
                    }
                }
                _ => output.push(actual.clone()),
            }
        }
        // A known I <: Box<T> contributes Box's argument constraint to an
        // otherwise unsolved T, or widens a tentative covariant capture bound
        // (e.g. CAP <: ELEMENT from List<? extends ELEMENT>) to the exact
        // equality ELEMENT required by another parameter's declared bound.
        for _ in 0..=parameters.len() {
            let missing = parameters.iter().filter(|parameter| !bindings.contains_key(&parameter.id))
                .map(|parameter| parameter.id).collect::<HashSet<_>>();
            let mut proposals = HashMap::new();
            for parameter in parameters {
                let Some(actual) = bindings.get(&parameter.id) else { continue; };
                for formal in &parameter.bounds {
                    if matches!(formal, Ty::Applied(..)) {
                        let mut bounds = Vec::new();
                        witnesses(self, actual, &mut bounds);
                        for bound in &bounds { self.bind_type_args(formal, bound, &mut proposals); }
                    } else {
                        if let Ty::TypeVar(name, _) = formal
                            && let Some(dependent) = parameters.iter().find(|parameter| parameter.id == *name)
                        {
                            // S <: T and T <: A<T> use S's A-projection first.
                            // For C extends B implements A<B>, T is B, not C.
                            let mut bounds = Vec::new();
                            witnesses(self, actual, &mut bounds);
                            for required in dependent.bounds.iter().filter(|bound| matches!(bound, Ty::Applied(..))) {
                                for bound in &bounds { self.bind_type_args(required, bound, &mut proposals); }
                            }
                        }
                        if let Ty::TypeVar(name, _) = formal
                            && let Some(previous) = proposals.get(name)
                            && self.is_reference_assignable(actual, previous)
                            && self.generic_arguments_assignable(actual, previous, false)
                        {
                            continue;
                        }
                        self.bind_type_args(formal, actual, &mut proposals);
                    }
                }
            }
            let mut changed = false;
            for (name, ty) in proposals {
                if matches!(&ty, Ty::TypeVar(other, _) if &name == other) {
                    continue;
                }
                if missing.contains(&name) {
                    bindings.insert(name, ty);
                    changed = true;
                } else if !equalities.contains(&name)
                    && let Some(prev) = bindings.get(&name)
                    && prev.is_capture()
                    && *prev != ty
                    && self.is_reference_assignable(prev, &ty)
                    && self.generic_arguments_assignable(prev, &ty, false)
                {
                    bindings.insert(name, ty);
                    changed = true;
                }
            }
            if !changed { break; }
        }
    }

    fn simple_inference_bounds_match(&self, expected: &Ty, actual: &Ty) -> bool {
        let Ty::TypeVar(_, bounds) = expected else {
            return true;
        };
        let actual = boxing_type(actual).unwrap_or_else(|| actual.clone());
        if !matches!(actual, Ty::Class(_) | Ty::Applied(..) | Ty::Array(_)) {
            return true;
        }
        bounds.iter().all(|bound| {
            !matches!(bound, Ty::Class(_))
                || *bound == Ty::object()
                || self.is_reference_assignable(&actual, bound)
        })
    }

    // A repeated inference variable collects constraints from every argument.
    // Keep shared interfaces as well as the common class: a later method
    // reference may require one of those interfaces even when erasure is Object.
    pub(crate) fn least_upper_bound(&self, left: &Ty, right: &Ty) -> Ty {
        self.least_upper_bound_guarded(left, right, &mut HashSet::new())
    }

    fn least_upper_bound_guarded(&self, left: &Ty, right: &Ty, active: &mut HashSet<(Ty, Ty)>) -> Ty {
        if left == right || *right == Ty::Null { return left.clone(); }
        if *left == Ty::Null { return right.clone(); }
        fn weight(ty: &Ty) -> usize {
            let children = match ty {
                Ty::Enclosed(outer, member) => weight(outer).saturating_add(weight(member)),
                Ty::Applied(_, types) | Ty::TypeVar(_, types) | Ty::Intersection(types) => types.iter().map(weight).fold(0usize, usize::saturating_add),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => weight(ty),
                _ => 0,
            };
            1usize.saturating_add(children)
        }
        let class_pair = matches!(left, Ty::Class(_) | Ty::Applied(..) | Ty::Enclosed(..)) && matches!(right, Ty::Class(_) | Ty::Applied(..) | Ty::Enclosed(..));
        let growing = class_pair && active.iter().any(|(a,b)|
            a.erasure() == left.erasure() && b.erasure() == right.erasure()
                && weight(left).saturating_add(weight(right)) >= weight(a).saturating_add(weight(b)));
        let pair = (left.clone(), right.clone());
        if growing || !active.insert(pair.clone()) {
            let mut bounds = self.erased_lub_bounds(left, right).into_iter().map(|owner| {
                let count = self.class_type_parameters(owner.as_str()).len();
                if count == 0 { Ty::Class(owner) } else { Ty::Applied(owner, vec![Ty::Wildcard(None); count]) }
            }).collect::<Vec<_>>();
            return if bounds.len() == 1 { bounds.pop().unwrap() } else { Ty::Intersection(bounds) };
        }
        let result = self.least_upper_bound_inner(left, right, active);
        active.remove(&pair);
        result
    }

    fn erased_lub_bounds(&self, left: &Ty, right: &Ty) -> Vec<Ustr> {
        fn ancestors(catalog: &ClassCatalog, ty: &Ty, names: &mut Vec<Ustr>) {
            match ty {
                Ty::Intersection(bounds) | Ty::TypeVar(_, bounds) if !bounds.is_empty() => {
                    for bound in bounds { ancestors(catalog, bound, names); }
                }
                Ty::Enclosed(_, member) => ancestors(catalog, member, names),
                Ty::Wildcard(Some(bound)) => ancestors(catalog, bound, names),
                Ty::Class(owner) | Ty::Applied(owner, _) => names.extend(catalog.lookup_order_arc(owner.as_str()).iter().copied()),
                _ => names.push(Ustr::from(OBJECT_CLASS)),
            }
        }
        let mut candidates = Vec::new();
        ancestors(self, left, &mut candidates);
        candidates.push(Ustr::from(OBJECT_CLASS));
        let mut seen = HashSet::new();
        candidates.retain(|name| seen.insert(*name) && self.is_reference_assignable(right, &Ty::Class(*name)));
        let class = candidates
            .iter()
            .copied()
            .find(|name| {
                name.as_str() != OBJECT_CLASS
                    && !self.is_interface(name.as_str())
                    && !candidates.iter().any(|other| {
                        other != name
                            && other.as_str() != OBJECT_CLASS
                            && !self.is_interface(other.as_str())
                            && self.is_subtype(other.as_str(), name.as_str())
                    })
            })
            .unwrap_or_else(|| Ustr::from(OBJECT_CLASS));
        let mut bounds = vec![class];
        bounds.extend(candidates.iter().copied().filter(|interface|
            self.is_interface(interface.as_str()) && !self.is_subtype(class.as_str(), interface.as_str())
                && !candidates.iter().any(|other| other != interface && self.is_subtype(other.as_str(), interface.as_str()))));
        // Object is not a minimal common supertype when a common interface
        // remains. Keeping Object & I changes invariant constraints such as
        // Class<I> into the structurally different Class<Object & I>.
        if class.as_str() == OBJECT_CLASS && bounds.len() > 1 { bounds.remove(0); }
        bounds
    }

    fn least_upper_bound_inner(&self, left: &Ty, right: &Ty, active: &mut HashSet<(Ty, Ty)>) -> Ty {
        match (left, right) {
            (Ty::Enclosed(a, am), Ty::Enclosed(b, bm)) if am.internal_name() == bm.internal_name() => {
                return Ty::enclosed(self.least_upper_bound_guarded(a, b, active),
                    self.least_upper_bound_guarded(am, bm, active));
            }
            (Ty::Enclosed(_, member), other) | (other, Ty::Enclosed(_, member))
                if member.internal_name() == other.internal_name() => return self.least_upper_bound_guarded(member, other, active),
            _ => {}
        }
        if left == right || *right == Ty::Null {
            return left.clone();
        }
        if *left == Ty::Null {
            return right.clone();
        }
        let capture_is_supertype = |capture: &Ty, sub: &Ty| {
            matches!(capture, Ty::TypeVar(_, bounds) if capture.is_capture()
                && bounds.iter().any(|bound| matches!(bound, Ty::WildcardSuper(lower)
                    if self.is_rigid_reference_assignable(sub, lower)
                        && self.generic_arguments_assignable(sub, lower, false))))
        };
        if capture_is_supertype(left, right) {
            return left.clone();
        }
        if capture_is_supertype(right, left) {
            return right.clone();
        }
        if matches!(left, Ty::TypeVar(..) | Ty::Intersection(..))
            || matches!(right, Ty::TypeVar(..) | Ty::Intersection(..))
        {
            fn variables(ty: &Ty, result: &mut Vec<Ty>, visited: &mut HashSet<crate::ty::TypeVariableId>) {
                match ty {
                    Ty::TypeVar(name, bounds) if visited.insert(*name) => {
                        if !ty.is_capture() { result.push(ty.clone()); }
                        for bound in bounds { variables(bound, result, visited); }
                    }
                    Ty::Intersection(bounds) => for bound in bounds { variables(bound, result, visited); },
                    Ty::Wildcard(Some(bound)) => variables(bound, result, visited),
                    _ => {},
                }
            }
            let mut a = Vec::new(); let mut b = Vec::new();
            variables(left, &mut a, &mut HashSet::new());
            variables(right, &mut b, &mut HashSet::new());
            if let Some(common) = a.into_iter().find(|a| b.iter().any(|b| {
                matches!((a, b), (Ty::TypeVar(a, _), Ty::TypeVar(b, _)) if a == b)
            })) { return common; }
        }
        if let (Ty::Applied(a, left), Ty::Applied(b, right)) = (left, right)
            && a == b
            && left.len() == right.len()
        {
            return Ty::Applied(
                *a,
                left.iter()
                    .zip(right)
                    .map(|(left, right)| {
                        if left == right
                            || (!left.is_capture()
                                && !right.is_capture()
                                && !matches!(left, Ty::TypeVar(..))
                                && matches!(right, Ty::TypeVar(..)))
                        {
                            left.clone()
                        } else if !left.is_capture()
                            && !right.is_capture()
                            && !matches!(right, Ty::TypeVar(..))
                            && matches!(left, Ty::TypeVar(..))
                        {
                            right.clone()
                        } else if let (Ty::WildcardSuper(l), Ty::WildcardSuper(r)) = (left, right) {
                            if self.is_rigid_reference_assignable(l, r) {
                                Ty::WildcardSuper(l.clone())
                            } else if self.is_rigid_reference_assignable(r, l) {
                                Ty::WildcardSuper(r.clone())
                            } else {
                                Ty::Wildcard(None)
                            }
                        } else if matches!(left, Ty::Wildcard(None) | Ty::WildcardSuper(_))
                            || matches!(right, Ty::Wildcard(None) | Ty::WildcardSuper(_))
                        {
                            Ty::Wildcard(None)
                        } else {
                            let left_upper = match left {
                                Ty::Wildcard(Some(bound)) => bound.as_ref(),
                                other => other,
                            };
                            let right_upper = match right {
                                Ty::Wildcard(Some(bound)) => bound.as_ref(),
                                other => other,
                            };
                            let upper = self.least_upper_bound_guarded(left_upper, right_upper, active);
                            // ? extends Object and ? denote the same type.
                            // Keep a single representation in nested invariant
                            // arguments produced by least-containing inference.
                            Ty::Wildcard((upper != Ty::object()).then(|| Box::new(upper)))
                        }
                    })
                    .collect(),
            );
        }
        if let (Ty::Array(left), Ty::Array(right)) = (left, right) {
            if !left.is_primitive() && !right.is_primitive() {
                return Ty::Array(Box::new(self.least_upper_bound_guarded(left, right, active)));
            }
        }
        let candidates = self.erased_lub_bounds(left, right);
        let class = candidates[0];
        fn application(catalog: &ClassCatalog, ty: &Ty, owner: &str) -> Option<Ty> {
            match ty {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds.iter().find_map(|bound| application(catalog, bound, owner)),
                Ty::Enclosed(_, member) if member.internal_name() == owner => Some(ty.clone()),
                Ty::Enclosed(..) => catalog.resolve_supertype_application_from(ty, owner),
                Ty::Applied(name, _) | Ty::Class(name) if name.as_str() == owner => Some(ty.clone()),
                Ty::Applied(name, arguments) => catalog.resolve_supertype_application(name.as_str(), arguments, owner),
                Ty::Class(name) => catalog.resolve_supertype_application(name.as_str(), &[], owner),
                _ => None,
            }
        }
        let mut common_application = |owner: Ustr| {
            match (application(self, left, owner.as_str()), application(self, right, owner.as_str())) {
                (Some(a @ Ty::Enclosed(..)), Some(b @ Ty::Enclosed(..))) => self.least_upper_bound_guarded(&a, &b, active),
                (Some(a @ Ty::Applied(..)), Some(b @ Ty::Applied(..))) => self.least_upper_bound_guarded(&a, &b, active),
                _ => Ty::Class(owner),
            }
        };
        let mut bounds = vec![common_application(class)];
        for interface in candidates.iter().skip(1) {
            bounds.push(common_application(*interface));
        }
        if bounds.len() == 1 {
            bounds.pop().unwrap()
        } else {
            Ty::Intersection(bounds)
        }
    }

    pub(crate) fn resolve_supertype_application(
        &self, start_owner: &str, start_args: &[Ty], target_owner: &str,
    ) -> Option<Ty> {
        let start = if start_args.is_empty() { Ty::class(start_owner) }
            else { Ty::Applied(Ustr::from(start_owner), start_args.to_vec()) };
        self.resolve_supertype_application_from(&start, target_owner)
    }

    pub(crate) fn resolve_supertype_application_from(&self, start: &Ty, target_owner: &str) -> Option<Ty> {
        if start.internal_name() == target_owner { return Some(start.clone()); }
        // Substitution depends on the entire applied type, including the
        // enclosing instance and capture IDs. Erased owners alone are unsafe.
        let (ptr, epoch) = self.cache_key();
        if let Some(hit) = CATALOG_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            cache.sync(ptr, epoch);
            cache.supertypes.get(start)?.get(target_owner).cloned()
        }) {
            return hit;
        }
        let result = self.walk_supertype_application(start, target_owner);
        if self.cache_key() == (ptr, epoch) {
            CATALOG_CACHE.with(|cache| {
                let mut cache = cache.borrow_mut();
                cache.sync(ptr, epoch);
                cache.supertypes.entry(start.clone()).or_default()
                    .insert(target_owner.to_owned(), result.clone());
            });
        }
        result
    }

    fn walk_supertype_application(&self, start: &Ty, target_owner: &str) -> Option<Ty> {
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([start.clone()]);
        while let Some(site) = queue.pop_front() {
            let owner = site.internal_name();
            if !seen.insert(owner.clone()) { continue; }
            self.ensure_loaded(&owner);
            let (parents, params) = {
                let state = self.inner.state.read().unwrap();
                (state.parent_types.get(&owner).cloned(), state.type_parameters.get(&owner).cloned())
            };
            let Some(parents) = parents else { continue; };
            let raw = matches!(site.member_type(), Ty::Class(_)) && params.as_ref().is_some_and(|p| !p.is_empty());
            let bindings = self.type_bindings_for_member(&site, &owner);
            for parent in parents {
                let substituted = if raw { parent.erasure() }
                    else { crate::ty::generic::substitute(&parent, &bindings) };
                if substituted.internal_name() == target_owner { return Some(substituted); }
                if matches!(substituted.member_type(), Ty::Class(_) | Ty::Applied(..)) { queue.push_back(substituted); }
            }
        }
        None
    }

    pub fn contains_internal_class(&self, internal_name: &str) -> bool {
        self.inner.state.read().unwrap().has_class(internal_name)
    }

    pub fn insert_package(&mut self, package: &str) {
        let package = package.replace('.', "/");
        if !package.is_empty() {
            self.inner.state.write().unwrap().packages.insert(package);
        }
    }

    pub fn contains_package(&self, package: &str) -> bool {
        self.inner.state.read().unwrap().has_package(package)
    }

    pub(crate) fn insert_header_dependency(&self, owner: &str, qualifier: &str) {
        self.inner.state.write().unwrap().source_header_dependencies
            .entry(owner.to_owned()).or_default().insert(qualifier.to_owned());
    }

    pub(crate) fn header_dependencies(&self, owner: &str) -> Vec<String> {
        self.inner.state.read().unwrap().source_header_dependencies.get(owner)
            .map(|dependencies| dependencies.iter().cloned().collect()).unwrap_or_default()
    }

    pub fn resolve_import(&self, path: &str, is_wildcard: bool) -> bool {
        let internal_name = path.replace('.', "/");
        if is_wildcard {
            self.contains_package(&internal_name)
        } else {
            self.resolve_qualified_name(path).is_some()
        }
    }

    pub fn resolve_qualified_name(&self, name: &str) -> Option<&str> {
        let mut internal_name = name.replace('.', "/");
        let state = self.inner.state.read().unwrap();
        loop {
            if let Some(interned) = state.class_name(&internal_name) {
                return Some(interned.as_str());
            }
            let index = internal_name.rfind('/')?;
            internal_name.replace_range(index..index + 1, "$");
        }
    }

    pub fn resolve_java_lang(&self, simple_name: &str) -> Option<&str> {
        let internal_name = format!("java/lang/{simple_name}");
        self.inner
            .state
            .read()
            .unwrap()
            .class_name(internal_name.as_str())
            .map(|u| u.as_str())
    }

    pub fn resolve_simple_name(&self, simple_name: &str) -> Option<&str> {
        let state = self.inner.state.read().unwrap();
        match state.simple_names.get(simple_name).or_else(|| state.binary_names.simple_names.get(simple_name))? {
            SimpleName::Unique(internal_name) => Some(internal_name.as_str()),
            SimpleName::Ambiguous => None,
        }
    }

    pub fn is_interface(&self, internal_name: &str) -> bool {
        self.ensure_loaded(internal_name);
        let (ptr, epoch) = self.cache_key();
        let key = Ustr::from(internal_name);
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.is_interface.get(&key).copied()
        }) {
            return hit;
        }
        let is_iface = self
            .inner
            .state
            .read()
            .unwrap()
            .interfaces
            .contains(internal_name);
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.is_interface.insert(key, is_iface);
        });
        is_iface
    }

    pub fn is_subtype(&self, sub: &str, sup: &str) -> bool {
        if sub == sup || sup == OBJECT_CLASS {
            return true;
        }
        let Some(sup_u) = Ustr::from_existing(sup) else {
            return false;
        };
        self.lookup_order_arc(sub).contains(&sup_u)
    }

    pub fn has_inheritance_cycle(&self, root: &str) -> bool {
        use std::collections::HashSet;
        let mut state_stack = Vec::new();
        let mut active: HashSet<Ustr> = HashSet::new();
        let mut done: HashSet<Ustr> = HashSet::new();
        state_stack.push((Ustr::from(root), false));
        while let Some((node, exiting)) = state_stack.pop() {
            if exiting {
                active.remove(&node);
                done.insert(node);
                continue;
            }
            if done.contains(&node) {
                continue;
            }
            if !active.insert(node) {
                return true;
            }
            state_stack.push((node, true));
            self.ensure_loaded(node.as_str());
            let (is_self_cyclic, parents) = {
                let state = self.inner.state.read().unwrap();
                (
                    state.cyclic_classes.contains(node.as_str()),
                    state
                        .parents
                        .get(node.as_str())
                        .cloned()
                        .unwrap_or_default(),
                )
            };
            if is_self_cyclic {
                return true;
            }
            for parent in parents {
                if active.contains(&parent) {
                    return true;
                }
                if !done.contains(&parent) {
                    state_stack.push((parent, false));
                }
            }
        }
        false
    }

    pub fn super_class_of(&self, internal_name: &str) -> Option<&str> {
        if internal_name == OBJECT_CLASS {
            return None;
        }
        self.ensure_loaded(internal_name);
        let (is_iface, parents) = {
            let state = self.inner.state.read().unwrap();
            (
                state.interfaces.contains(internal_name),
                state.parents.get(internal_name).cloned(),
            )
        };
        if is_iface {
            return None;
        }
        if let Some(parents) = parents {
            for parent in &parents {
                self.ensure_loaded(parent.as_str());
            }
            let state = self.inner.state.read().unwrap();
            if let Some(super_cls) = parents
                .iter()
                .find(|parent| !state.interfaces.contains(parent.as_str()))
            {
                return Some(super_cls.as_str());
            }
        }
        Some(OBJECT_CLASS)
    }

    pub fn common_superclass(&self, left: &str, right: &str) -> String {
        if left == right {
            return left.to_string();
        }
        if left.starts_with('[') || right.starts_with('[') {
            if let (Some(l_elem), Some(r_elem)) = (left.strip_prefix('['), right.strip_prefix('['))
            {
                let l_ref = l_elem.starts_with('L') || l_elem.starts_with('[');
                let r_ref = r_elem.starts_with('L') || r_elem.starts_with('[');
                if l_ref && r_ref {
                    let l_name = l_elem
                        .strip_prefix('L')
                        .and_then(|s| s.strip_suffix(';'))
                        .unwrap_or(l_elem);
                    let r_name = r_elem
                        .strip_prefix('L')
                        .and_then(|s| s.strip_suffix(';'))
                        .unwrap_or(r_elem);
                    let common = self.common_superclass(l_name, r_name);
                    return if common.starts_with('[') {
                        format!("[{common}")
                    } else {
                        format!("[L{common};")
                    };
                }
            }
            return OBJECT_CLASS.to_string();
        }
        if self.is_subtype(left, right) {
            return right.to_string();
        }
        if self.is_subtype(right, left) {
            return left.to_string();
        }
        if self.is_interface(left) || self.is_interface(right) {
            return OBJECT_CLASS.to_string();
        }
        let mut current = left;
        while let Some(parent) = self.super_class_of(current) {
            if self.is_subtype(right, parent) {
                return parent.to_string();
            }
            current = parent;
        }
        OBJECT_CLASS.to_string()
    }

    fn abstract_interface_methods(&self, receiver: &Ty) -> Option<Vec<MethodRef>> {
        self.abstract_interface_methods_for_bounds(std::slice::from_ref(receiver))
    }

    fn abstract_interface_methods_for_bounds(&self, receivers: &[Ty]) -> Option<Vec<MethodRef>> {
        let mut groups: HashMap<(String, String), Vec<(MethodRef, Ty)>> = HashMap::new();
        for receiver in receivers {
            let internal_name = receiver.internal_name();
            let internal_name = internal_name.as_str();
            self.ensure_loaded(internal_name);
            if !self
                .inner
                .state
                .read()
                .unwrap()
                .interfaces
                .contains(internal_name)
            {
                if internal_name == OBJECT_CLASS {
                    continue;
                }
                return None;
            }

            let order = self.lookup_order(internal_name);
            let all_methods = {
                let state = self.inner.state.read().unwrap();
                let mut collected = Vec::new();
                for current in &order {
                    if let Some(by_name) = state.methods.get(current.as_str()) {
                        for methods in by_name.values() {
                            for m in methods {
                                if m.is_interface
                                    && m.access_flags & (ACC_STATIC | ACC_PRIVATE | ACC_BRIDGE) == 0
                                    && !is_object_sam_ignored(&m.name, &m.descriptor)
                                {
                                    collected.push(m.clone());
                                }
                            }
                        }
                    }
                }
                collected
            };

            for m in all_methods {
                let return_ty = self.overriding_method_return(&m, receiver, &[]);
                let mut m = self.instantiate(m, Some(receiver), &[]);
                m.return_ty = return_ty;
                let pdesc = m
                    .params
                    .iter()
                    .map(|ty| ty.erasure().descriptor())
                    .collect::<String>();
                let group = groups.entry((m.name.clone(), pdesc)).or_default();
                if !group.iter().any(|(previous, _)| *previous == m) {
                    group.push((m, receiver.clone()));
                }
            }
        }

        let mut abstract_methods = Vec::new();
        for (_, methods) in groups {
            let maximally_specific: Vec<&(MethodRef, Ty)> = methods
                .iter()
                .filter(|candidate| {
                    !methods.iter().any(|other| {
                        other.0.owner != candidate.0.owner
                            && self.is_subtype(&other.0.owner, &candidate.0.owner)
                    })
                })
                .collect();
            if receivers.len() > 1
                && maximally_specific.len() > 1
                && maximally_specific
                    .iter()
                    .any(|(method, _)| method.access_flags & 0x0400 == 0)
            {
                return None;
            }
            let abstract_candidates: Vec<&(MethodRef, Ty)> = maximally_specific
                .into_iter()
                .filter(|(method, _)| method.access_flags & 0x0400 != 0)
                .collect();
            if abstract_candidates.is_empty() {
                continue;
            }
            // A third declaration can provide a common covariant return even
            // when the first two declarations have unrelated return types.
            let chosen = abstract_candidates.iter().find(|candidate| {
                let variables = self.function_type_parameters(&candidate.1, &candidate.0);
                abstract_candidates.iter().all(|other| {
                    if candidate.0 == other.0 { return true; }
                    // These signatures already contain receiver substitutions.
                    // Only rename method variables here; substituting class
                    // variables again can capture an unrelated outer T.
                    let other_variables = self.function_type_parameters(&other.1, &other.0);
                    let renames = other_variables
                        .iter()
                        .zip(&variables)
                        .map(|(other, candidate)| {
                            (
                                other.id,
                                Ty::TypeVar(candidate.id, candidate.bounds.clone()),
                            )
                        })
                        .collect();
                    let other_return = crate::ty::generic::substitute(&other.0.return_ty, &renames);
                    let other_params = other
                        .0
                        .params
                        .iter()
                        .map(|param| crate::ty::generic::substitute(param, &renames))
                        .collect::<Vec<_>>();
                    let subsignature = candidate.0.params == other_params
                        || (variables.is_empty()
                            && candidate.0.params
                                == other_params.iter().map(Ty::erasure).collect::<Vec<_>>());
                    subsignature
                        && self.return_type_substitutable(&candidate.0.return_ty, &other_return)
                })
            })?;
            abstract_methods.push(chosen.0.clone());
        }
        Some(abstract_methods)
    }

    pub fn functional_interface_method(&self, internal_name: &str) -> Option<MethodRef> {
        let mut methods = self.abstract_interface_methods(&self.symbolic_type(internal_name))?;
        if methods.len() == 1 {
            methods.pop()
        } else {
            None
        }
    }

    pub(crate) fn has_incompatible_abstract_returns(&self, owner: &str) -> bool {
        self.abstract_interface_methods(&self.symbolic_type(owner)).is_none()
    }

    pub(crate) fn return_type_substitutable(&self, child: &Ty, parent: &Ty) -> bool {
        let c = child.erasure();
        let p = parent.erasure();
        if c.is_primitive() || p.is_primitive() || c == Ty::Void || p == Ty::Void {
            return c == p;
        }
        // Substituting a wildcard directly into a generic superclass would
        // mistake List<CAP> for List<?> in invariant enclosing arguments.
        // These temporary captures are local to this subtype comparison.
        let child = self.capture_type(child.clone(), 0,
            crate::hir::ExprId::from_raw(la_arena::RawIdx::from_u32(0)));
        self.is_reference_assignable(&child, parent)
            && self.generic_arguments_assignable(&child, parent, false)
    }

    pub fn functional_method_for_type(&self, ty: &Ty) -> Option<MethodRef> {
        if let Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) = ty {
            if matches!(ty, Ty::Intersection(_)) {
                // Attr.targetChecker.makeNotionalInterface checks the bound
                // declarations before substituting the intersection's actual
                // arguments. Distinct declarations have distinct variables.
                let declarations = bounds
                    .iter()
                    .map(|bound| {
                        let owner = bound.internal_name();
                        let parameters = self.class_type_parameters(&owner);
                        if parameters.is_empty() {
                            return Ty::class(owner);
                        }
                        let names = parameters
                            .iter()
                            .map(|param| {
                                (
                                    param.id,
                                    Ty::TypeVar(
                                        Ustr::from(&format!("<notional:{owner}:{}>", param.id)).into(),
                                        Vec::new(),
                                    ),
                                )
                            })
                            .collect::<HashMap<_, _>>();
                        Ty::Applied(
                            Ustr::from(&owner),
                            parameters
                                .iter()
                                .map(|param| {
                                    let Ty::TypeVar(name, _) = &names[&param.id] else {
                                        unreachable!()
                                    };
                                    Ty::TypeVar(
                                        *name,
                                        param
                                            .bounds
                                            .iter()
                                            .map(|bound| {
                                                crate::ty::generic::substitute(bound, &names)
                                            })
                                            .collect(),
                                    )
                                })
                                .collect(),
                        )
                    })
                    .collect::<Vec<_>>();
                if self
                    .abstract_interface_methods_for_bounds(&declarations)?
                    .len()
                    != 1
                {
                    return None;
                }
            }
            let mut methods = self.abstract_interface_methods_for_bounds(bounds)?;
            return if methods.len() == 1 {
                methods.pop()
            } else {
                None
            };
        }
        // A parameterization cannot turn a declaration with two distinct
        // abstract signatures into a functional interface (JLS 9.8).
        let declaration = self.symbolic_type(&ty.internal_name());
        if self.abstract_interface_methods(&declaration)?.len() != 1 {
            return None;
        }
        let mut methods = self.abstract_interface_methods(ty)?;
        if methods.len() == 1 {
            methods.pop()
        } else {
            None
        }
    }

    pub fn functional_bridge_descriptors(&self, ty: &Ty) -> Vec<String> {
        let Some(sam) = self.functional_method_for_type(ty) else {
            return Vec::new();
        };
        let bounds = match ty {
            Ty::Intersection(bounds) | Ty::TypeVar(_, bounds) => bounds.as_slice(),
            other => std::slice::from_ref(other),
        };
        let mut descriptors = Vec::new();
        for bound in bounds {
            for method in self.methods_in_hierarchy(&bound.internal_name(), &sam.name) {
                if method.access_flags & ACC_STATIC != 0 || method.access_flags & 0x0400 == 0 {
                    continue;
                }
                if method.owner != sam.owner && self.is_subtype(&sam.owner, &method.owner) {
                    continue;
                }
                let method = self.instantiate(method, Some(bound), &[]);
                if method.params.len() == sam.params.len()
                    && method
                        .params
                        .iter()
                        .zip(&sam.params)
                        .all(|(a, b)| a.erasure() == b.erasure())
                    && !descriptors.contains(&method.descriptor)
                {
                    descriptors.push(method.descriptor);
                }
            }
        }
        descriptors
    }

    pub fn insert_inner_class(&self, metadata: InnerClassMetadata) {
        self.inner
            .state
            .write()
            .unwrap()
            .inner_classes
            .insert(metadata.name.clone(), metadata);
    }

    pub fn inner_class(&self, owner: &str) -> Option<InnerClassMetadata> {
        self.class_info(owner, |_, inner| inner.clone())
    }

    pub fn insert_class_metadata(&self, metadata: LoadedClassMetadata) {
        let metadata = self.prepare_metadata_variables(metadata);
        self.inner
            .state
            .write()
            .unwrap()
            .apply_loaded_metadata(metadata);
    }

    pub fn mark_annotation_default(&self, owner: &str, name: &str) {
        self.inner
            .state
            .write()
            .unwrap()
            .annotation_defaults
            .insert((owner.to_owned(), name.to_owned()));
    }

    pub fn has_annotation_default(&self, owner: &str, name: &str) -> bool {
        self.ensure_loaded(owner);
        self.inner
            .state
            .read()
            .unwrap()
            .annotation_defaults
            .contains(&(owner.to_owned(), name.to_owned()))
    }

    pub fn set_declaration_annotations(&self, owner: &str, annotations: Vec<String>) {
        if !annotations.is_empty() {
            self.inner
                .state
                .write()
                .unwrap()
                .declaration_annotations
                .insert(owner.to_owned(), annotations);
        }
    }

    pub fn has_declaration_annotation(&self, owner: &str, descriptor: &str) -> bool {
        self.ensure_loaded(owner);
        self.inner
            .state
            .read()
            .unwrap()
            .declaration_annotations
            .get(owner)
            .is_some_and(|annotations| annotations.iter().any(|a| a == descriptor))
    }

    pub(crate) fn is_preview_member(&self, owner: &str, name: &str, descriptor: &str) -> bool {
        self.ensure_loaded(owner);
        self.inner.state.read().unwrap().preview_members.contains(&(owner.to_owned(), name.to_owned(), descriptor.to_owned()))
    }

    pub fn set_annotation_targets(&self, owner: &str, targets: Vec<String>) {
        self.inner
            .state
            .write()
            .unwrap()
            .annotation_targets
            .insert(owner.to_owned(), targets);
    }

    pub fn annotation_targets(&self, owner: &str) -> Option<Vec<String>> {
        self.ensure_loaded(owner);
        self.inner
            .state
            .read()
            .unwrap()
            .annotation_targets
            .get(owner)
            .cloned()
    }

    pub fn set_repeatable_container(&mut self, owner: &str, container: &str) {
        self.inner
            .state
            .write()
            .unwrap()
            .repeatable_containers
            .insert(owner.to_owned(), container.to_owned());
    }

    pub fn repeatable_container(&self, owner: &str) -> Option<String> {
        self.ensure_loaded(owner);
        self.inner
            .state
            .read()
            .unwrap()
            .repeatable_containers
            .get(owner)
            .cloned()
    }

    pub fn set_annotation_retention(&self, owner: &str, retention: &str) {
        self.inner
            .state
            .write()
            .unwrap()
            .annotation_retention
            .insert(owner.to_owned(), retention.to_owned());
    }

    pub fn annotation_retention(&self, owner: &str) -> String {
        self.ensure_loaded(owner);
        self.inner
            .state
            .read()
            .unwrap()
            .annotation_retention
            .get(owner)
            .cloned()
            .unwrap_or_else(|| "CLASS".to_owned())
    }

    pub fn insert_constant(&self, owner: &str, name: &str, value: ConstantValue) {
        self.inner
            .state
            .write()
            .unwrap()
            .constants
            .insert((owner.to_owned(), name.to_owned()), value);
    }

    pub fn constant_in_scope(&self, mut owner: &str, name: &str) -> Option<ConstantValue> {
        loop {
            if let Some(field) = self.resolve_field(&Ty::class(owner), name) {
                // A nonconstant field still shadows an outer constant.
                return self
                    .inner
                    .state
                    .read()
                    .unwrap()
                    .constants
                    .get(&(field.owner, field.name))
                    .cloned();
            }
            owner = owner.rsplit_once('$')?.0;
        }
    }

    pub fn constant_value(&self, owner: &str, name: &str) -> Option<ConstantValue> {
        let field = self.resolve_field(&Ty::Class(Ustr::from(owner)), name)?;
        self.inner
            .state
            .read()
            .unwrap()
            .constants
            .get(&(field.owner, field.name))
            .cloned()
    }

    pub fn resolve_static_field(&self, owner: &str, name: &str) -> Option<FieldRef> {
        self.resolve_field(&Ty::class(owner), name).filter(|field| {
            field.access_flags & (ACC_STATIC | crate::classfile::ACC_SYNTHETIC) == ACC_STATIC
        })
    }

    pub(crate) fn static_field_candidates(&self, owner: &str, name: &str) -> Vec<FieldRef> {
        let fields = self.lookup_order(owner).into_iter()
            .filter_map(|ancestor| self.declared_field(&ancestor, name))
            .filter(|field| field.owner == owner || (field.access_flags & ACC_PRIVATE == 0
                && (field.access_flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PROTECTED) != 0
                    || field.owner.rsplit_once('/').map(|(package, _)| package) == owner.rsplit_once('/').map(|(package, _)| package))))
            .collect::<Vec<_>>();
        fields.iter().filter(|field| !fields.iter().any(|other|
            other.owner != field.owner && self.is_subtype(&other.owner, &field.owner)))
            .filter(|field| field.access_flags & (ACC_STATIC | crate::classfile::ACC_SYNTHETIC) == ACC_STATIC)
            .cloned().collect()
    }

    pub(crate) fn select_imported_static_method(&self, methods: Vec<MethodRef>, args: &[Ty]) -> Option<MethodRef> {
        let mut seen = HashSet::new();
        let declarations = methods
            .into_iter()
            .filter(|method| seen.insert((method.owner.clone(), method.name.clone(), method.descriptor.clone())))
            .collect::<Vec<_>>();
        let overloaded = declarations.len() > 1;
        let candidates = declarations
            .into_iter()
            .filter_map(|method| {
                if overloaded
                    && self
                        .inferred_type_argument_error(&method, &Ty::class(&method.owner), args)
                        .is_some()
                {
                    return None;
                }
                let invocation = self.instantiate(method.clone(), None, args);
                method_match_score(self, &invocation, args).map(|score| MethodCandidate {
                    method,
                    score,
                    reference_args: args.iter().map(functional_argument).collect(),
                })
            })
            .collect::<Vec<_>>();
        let best = select_best_method_candidate(self, candidates.clone())?;
        if candidates.iter().any(|other| other.method.owner != best.method.owner
            && !self.is_subtype(&other.method.owner, &best.method.owner)
            && !self.is_subtype(&best.method.owner, &other.method.owner)
            && compare_method_candidates(self, other, &best) == Ordering::Equal) {
            return None;
        }
        Some(self.instantiate(best.method, None, args))
    }

    pub(crate) fn declared_field(&self, owner: &str, name: &str) -> Option<FieldRef> {
        self.ensure_loaded(owner);
        self.inner
            .state
            .read()
            .unwrap()
            .fields
            .get(owner)?
            .get(name)
            .cloned()
    }

    pub(crate) fn declared_variable_bounds(&self, id: crate::ty::TypeVariableId) -> Option<Vec<Ty>> {
        match id.key() {
            crate::ty::TypeVariableKey::Class { owner, index } => self
                .class_type_parameters(owner.as_str())
                .get(index as usize)
                .map(|param| param.bounds.clone())
                .filter(|bounds| !bounds.is_empty()),
            crate::ty::TypeVariableKey::Method {
                owner,
                name,
                descriptor,
                index,
            } => {
                self.ensure_loaded(owner.as_str());
                let state = self.inner.state.read().unwrap();
                state
                    .method_type_parameters
                    .get(&(owner.to_string(), name.to_string(), descriptor.to_string()))
                    .and_then(|params| params.get(index as usize))
                    .map(|param| param.bounds.clone())
                    .filter(|bounds| !bounds.is_empty())
            }
            _ => None,
        }
    }

    pub fn resolve_field(&self, receiver: &Ty, name: &str) -> Option<FieldRef> {
        match receiver {
            Ty::TypeVar(id, bounds) => {
                let resolved;
                let effective = if bounds.is_empty() && !receiver.is_capture() {
                    resolved = self.declared_variable_bounds(*id).unwrap_or_default();
                    resolved.as_slice()
                } else {
                    bounds.as_slice()
                };
                if !effective.is_empty() {
                    let mut field = effective
                        .iter()
                        .filter(|bound| !matches!(bound, Ty::WildcardSuper(_)))
                        .find_map(|bound| self.resolve_field(bound, name))?;
                    let rehydrate = HashMap::from([(*id, effective.to_vec())]);
                    field.ty = crate::ty::generic::hydrate(&field.ty, &rehydrate);
                    return Some(field);
                }
            }
            Ty::Intersection(bounds) if !bounds.is_empty() => {
                return bounds
                    .iter()
                    .find_map(|bound| self.resolve_field(bound, name));
            }
            Ty::Wildcard(Some(bound)) => return self.resolve_field(bound, name),
            _ => {}
        }
        let Ty::Class(owner) = receiver.erasure() else {
            return None;
        };
        let mut fields = self.inherited_field_candidates(owner.as_str(), name, &mut HashSet::new());
        if fields.len() != 1 { return None; }
        let mut field = fields.pop()?;
        let bindings = self.type_bindings_for_member(receiver, &field.owner);
        if !bindings.is_empty() {
            field.ty = crate::ty::generic::substitute(&field.ty, &bindings);
        }
        Some(field)
    }

    pub(crate) fn resolve_static_field_from(&self, owner: &str, name: &str, from: &str) -> Option<FieldRef> {
        self.resolve_field_from(&Ty::class(owner), name, from).filter(|field| {
            field.access_flags & (ACC_STATIC | crate::classfile::ACC_SYNTHETIC) == ACC_STATIC
        })
    }

    pub(crate) fn resolve_field_from(&self, receiver: &Ty, name: &str, from: &str) -> Option<FieldRef> {
        match receiver {
            Ty::TypeVar(id, bounds) if !bounds.is_empty() => {
                let mut field = bounds
                    .iter()
                    .filter(|bound| !matches!(bound, Ty::WildcardSuper(_)))
                    .find_map(|bound| self.resolve_field_from(bound, name, from))?;
                let rehydrate = HashMap::from([(*id, bounds.clone())]);
                field.ty = crate::ty::generic::hydrate(&field.ty, &rehydrate);
                return Some(field);
            }
            Ty::Intersection(bounds) if !bounds.is_empty() => {
                return bounds.iter().find_map(|bound| self.resolve_field_from(bound, name, from));
            }
            Ty::Wildcard(Some(bound)) => return self.resolve_field_from(bound, name, from),
            _ => {}
        }
        let Ty::Class(owner) = receiver.erasure() else { return None; };
        let mut fields = self.accessible_field_candidates(owner.as_str(), name, from, owner.as_str());
        if fields.len() != 1 { return None; }
        let mut field = fields.pop()?;
        let bindings = self.type_bindings_for_member(receiver, &field.owner);
        if !bindings.is_empty() { field.ty = crate::ty::generic::substitute(&field.ty, &bindings); }
        Some(field)
    }

    pub(crate) fn has_ambiguous_field_from(&self, owner: &str, name: &str, from: &str) -> bool {
        self.accessible_field_candidates(owner, name, from, owner).len() > 1
    }

    pub(crate) fn has_ambiguous_field_at(&self, owner: &str, name: &str, from: &str, site: &str) -> bool {
        self.accessible_field_candidates(owner, name, from, site).len() > 1
    }

    fn accessible_field_candidates(&self, owner: &str, name: &str, from: &str, site: &str) -> Vec<FieldRef> {
        let fields = self.inherited_field_candidates(owner, name, &mut HashSet::new());
        if fields.len() <= 1 { return fields; }
        fields.into_iter().filter(|field| {
            let flags = field.access_flags;
            if flags & crate::classfile::ACC_PUBLIC != 0 { return true; }
            if flags & ACC_PRIVATE != 0 { return self.type_nest_host(from) == self.type_nest_host(&field.owner); }
            if from.rsplit_once('/').map(|(package, _)| package)
                == field.owner.rsplit_once('/').map(|(package, _)| package) { return true; }
            if flags & crate::classfile::ACC_PROTECTED != 0 {
                let mut host = from;
                loop {
                    if self.is_subtype(host, &field.owner)
                        && (flags & ACC_STATIC != 0 || self.is_subtype(site, host)) { return true; }
                    let Some((outer, _)) = host.rsplit_once('$') else { break; };
                    host = outer;
                }
            }
            false
        }).collect()
    }

    fn inherited_field_candidates(&self, owner: &str, name: &str, path: &mut HashSet<String>) -> Vec<FieldRef> {
        if !path.insert(owner.to_owned()) { return Vec::new(); }
        if let Some(field) = self.declared_field(owner, name)
            .filter(|field| field.access_flags & crate::classfile::ACC_SYNTHETIC == 0 || field.name != "this$0")
        {
            path.remove(owner);
            return vec![field];
        }
        let mut fields = Vec::<FieldRef>::new();
        for parent in self.direct_parents(owner) {
            for field in self.inherited_field_candidates(parent.as_str(), name, path) {
                // A declaration hides its ancestors even when the declaration
                // itself is not inherited by this child.
                let same_package = owner.rsplit_once('/').map(|(package, _)| package)
                    == field.owner.rsplit_once('/').map(|(package, _)| package);
                if field.access_flags & ACC_PRIVATE != 0
                    || (field.access_flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PROTECTED) == 0
                        && !same_package)
                { continue; }
                if !fields.iter().any(|existing| existing.owner == field.owner && existing.name == field.name) {
                    fields.push(field);
                }
            }
        }
        path.remove(owner);
        fields
    }

    /// Ok(None) permits lookup in an enclosing/import scope. Err means that
    /// this class has the name but no unique applicable declaration.
    pub(crate) fn lookup_unqualified_method(&self, receiver: &Ty, name: &str,
        args: &[Ty]) -> Result<Option<MethodRef>, ()> {
        let owner = receiver.internal_name();
        let declarations = self.lookup_method_declarations_arc(&owner, name);
        let has_static = declarations.iter().any(|method| method.access_flags & ACC_STATIC != 0);
        let has_instance = declarations.iter().any(|method| method.access_flags & ACC_STATIC == 0);
        if !has_static || !has_instance {
            let method = if has_static { self.resolve_static_method(&owner, name, args) }
                else { self.resolve_instance_method(receiver, name, args) };
            return if let Some(method) = method { Ok(Some(method)) }
                else if declarations.is_empty() { Ok(None) } else { Err(()) };
        }
        // The complete declaration set is overloaded, even when arity removes
        // all but one candidate. A per-kind erasure fallback cannot select it.
        let candidates = declarations.iter()
            .filter(|method| if method.is_varargs { args.len() >= method.params.len().saturating_sub(1) }
                else { args.len() == method.params.len() })
            .filter_map(|method| {
                let is_static = method.access_flags & ACC_STATIC != 0;
                let declaration = if is_static { method.clone() }
                    else { self.inherited_method_type(method.clone(), receiver) };
                let invocation = self.instantiate(declaration.clone(), (!is_static).then_some(receiver), args);
                let score = method_match_score(self, &invocation, args)?;
                if self.inferred_type_argument_error(&invocation, receiver, args).is_some() { return None; }
                Some(MethodCandidate { method: declaration, score,
                    reference_args: args.iter().map(functional_argument).collect() })
            }).collect();
        let selected = select_best_method_candidate(self, candidates).ok_or(())?.method;
        let is_static = selected.access_flags & ACC_STATIC != 0;
        let mut method = self.instantiate(selected, (!is_static).then_some(receiver), args);
        if !is_static && name == "getClass" && args.is_empty() && method.owner == OBJECT_CLASS {
            method.return_ty = Ty::Applied(Ustr::from("java/lang/Class"),
                vec![Ty::Wildcard(Some(Box::new(receiver.erasure())))]);
        }
        Ok(Some(method))
    }

    pub fn resolve_instance_method(
        &self,
        receiver: &Ty,
        name: &str,
        args: &[Ty],
    ) -> Option<MethodRef> {
        let cacheable = is_cacheable_concrete_ty(receiver) && args.iter().all(is_cacheable_concrete_ty);
        if cacheable {
            let (ptr, epoch) = self.cache_key();
            let key = (self.calling_class, receiver.clone(), Ustr::from(name), args.to_vec());
            if let Some(hit) = CATALOG_CACHE.with(|c| {
                let mut c = c.borrow_mut();
                c.sync(ptr, epoch);
                c.resolved_instance.get(&key).cloned()
            }) {
                return hit;
            }
            let resolved = self.resolve_instance_method_uncached(receiver, name, args);
            let (ptr2, epoch2) = self.cache_key();
            CATALOG_CACHE.with(|c| {
                let mut c = c.borrow_mut();
                c.sync(ptr2, epoch2);
                c.resolved_instance.insert(key, resolved.clone());
            });
            return resolved;
        }
        self.resolve_instance_method_uncached(receiver, name, args)
    }

    fn resolve_instance_method_uncached(
        &self,
        receiver: &Ty,
        name: &str,
        args: &[Ty],
    ) -> Option<MethodRef> {
        let effective_bounds = match receiver {
            Ty::TypeVar(id, bounds) if bounds.is_empty() && !receiver.is_capture() => {
                Some(self.declared_variable_bounds(*id).unwrap_or_default())
            }
            Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => Some(bounds.clone()),
            _ => None,
        };
        if let Some(bounds) = effective_bounds {
            let capture_id = match receiver {
                Ty::TypeVar(id, _) if id.is_capture() => Some(*id),
                _ => None,
            };
            let mut methods = bounds
                .iter()
                .filter(|bound| !matches!(bound, Ty::WildcardSuper(_)))
                .filter_map(|bound| {
                    let bound = if let Some(id) = capture_id
                        && matches!(bound, Ty::Applied(_, args) if args.iter().any(|a| matches!(a, Ty::Wildcard(_) | Ty::WildcardSuper(_))))
                    {
                        self.capture_type_at_site(bound.clone(), CaptureSite::InvocationUpper(id))
                    } else {
                        bound.clone()
                    };
                    self.resolve_instance_method(&bound, name, args)
                });
            let mut result = methods
                .next()
                .or_else(|| self.resolve_instance_method(&Ty::object(), name, args))?;
            for method in methods {
                if self.is_reference_assignable(&method.return_ty, &result.return_ty) {
                    result = method;
                }
            }
            if name == "getClass" && args.is_empty() && result.owner == OBJECT_CLASS {
                result.return_ty = Ty::Applied(
                    Ustr::from("java/lang/Class"),
                    vec![Ty::Wildcard(Some(Box::new(receiver.erasure())))],
                );
            }
            if let Ty::TypeVar(id, _) = receiver && !bounds.is_empty() {
                let rehydrate = HashMap::from([(*id, bounds.clone())]);
                result.return_ty = crate::ty::generic::hydrate(&result.return_ty, &rehydrate);
                for param in &mut result.params {
                    *param = crate::ty::generic::hydrate(param, &rehydrate);
                }
            }
            return Some(result);
        }
        if let Ty::Wildcard(Some(bound)) = receiver {
            return self.resolve_instance_method(bound, name, args);
        }
        if matches!(receiver, Ty::Array(_)) && name == "clone" && args.is_empty() {
            return Some(MethodRef {
                owner: receiver.descriptor(),
                name: name.into(),
                descriptor: "()Ljava/lang/Object;".into(),
                return_ty: receiver.clone(),
                params: vec![],
                opcode: 0xb6,
                is_interface: false,
                is_varargs: false,
                access_flags: 1,
            });
        }
        let owner = match receiver.erasure() {
            Ty::Class(owner) => owner.to_string(),
            Ty::Array(_) => Ty::object().internal_name(),
            _ => return None,
        };
        let all_declarations = self.lookup_method_declarations_arc(&owner, name);
        let non_static_count = all_declarations
            .iter()
            .filter(|method| method.access_flags & ACC_STATIC == 0)
            .count();
        let standalone_arguments;
        let args = if args.iter().any(Ty::contains_deferred_invocation)
            && !args.iter().any(|ty| matches!(ty, Ty::DeferredInvocation(call)
                if call.assignment_context || matches!(call.standalone.as_ref(), Ty::TypeVar(..))))
            && all_declarations.iter().filter(|method| method.access_flags & ACC_STATIC == 0
                && (method.params.len() == args.len()
                    || method.is_varargs && args.len() >= method.params.len().saturating_sub(1))).count() <= 1
        {
            standalone_arguments = args.iter().map(Ty::standalone_type).collect::<Vec<_>>();
            standalone_arguments.as_slice()
        } else { args };

        // A sole candidate retains validation's precise bounds diagnostic.
        // With alternatives, eliminate an impossible witness before choosing.
        let overloaded = non_static_count > 1;
        let candidates = all_declarations.iter()
            .filter(|method| method.access_flags & ACC_STATIC == 0
                && if method.is_varargs { args.len() >= method.params.len().saturating_sub(1) }
                   else { args.len() == method.params.len() })
            .filter_map(|method| {
                let mut method = self.instantiate(method.clone(), Some(receiver), args);
                if name == "getClass" && args.is_empty() && method.owner == "java/lang/Object" {
                    let erased_recv = receiver.erasure();
                    if matches!(erased_recv, Ty::Class(_) | Ty::Array(_)) {
                        method.return_ty = Ty::Applied(
                            Ustr::from("java/lang/Class"),
                            vec![Ty::Wildcard(Some(Box::new(erased_recv)))],
                        );
                    }
                }
                let score = method_match_score(self, &method, args)?;
                if overloaded && self.inferred_type_argument_error(&method, receiver, args).is_some() {
                    return None;
                }
                Some(MethodCandidate {
                    method,
                    score,
                    reference_args: args
                        .iter()
                        .map(functional_argument)
                        .collect(),
                })
            })
            .collect();
        select_best_method_candidate(self, candidates)
            .map(|candidate| candidate.method)
            .or_else(|| {
                if self.is_interface(&owner) {
                    self.ensure_loaded(OBJECT_CLASS);
                    self.best_instance_method_on_owner(OBJECT_CLASS, name, args)
                        .filter(|candidate| candidate.method.access_flags & 0x0001 != 0)
                        .map(|candidate| candidate.method)
                } else {
                    None
                }
            })
            .map(|method| {
                let mut method = method;
                if name == "getClass" && args.is_empty() && method.owner == OBJECT_CLASS {
                    method.return_ty = Ty::Applied(
                        Ustr::from("java/lang/Class"),
                        vec![Ty::Wildcard(Some(Box::new(receiver.erasure())))],
                    );
                }
                method
            })
            .or_else(|| self.unique_erased_method(&owner, name, args, Some(receiver), false))
    }

    pub fn resolve_static_method(&self, owner: &str, name: &str, args: &[Ty]) -> Option<MethodRef> {
        let cacheable = args.iter().all(is_cacheable_concrete_ty);
        if cacheable {
            let (ptr, epoch) = self.cache_key();
            let key = (self.calling_class, Ustr::from(owner), Ustr::from(name), args.to_vec());
            if let Some(hit) = CATALOG_CACHE.with(|c| {
                let mut c = c.borrow_mut();
                c.sync(ptr, epoch);
                c.resolved_static.get(&key).cloned()
            }) {
                return hit;
            }
            let resolved = self.resolve_static_method_uncached(owner, name, args);
            let (ptr2, epoch2) = self.cache_key();
            CATALOG_CACHE.with(|c| {
                let mut c = c.borrow_mut();
                c.sync(ptr2, epoch2);
                c.resolved_static.insert(key, resolved.clone());
            });
            return resolved;
        }
        self.resolve_static_method_uncached(owner, name, args)
    }

    fn resolve_static_method_uncached(&self, owner: &str, name: &str, args: &[Ty]) -> Option<MethodRef> {
        let standalone_arguments;
        let args = if args.iter().any(Ty::contains_deferred_invocation)
            && !args.iter().any(|ty| matches!(ty, Ty::DeferredInvocation(call) if call.assignment_context))
            && self.methods_in_hierarchy(owner, name).iter().filter(|method| method.access_flags & ACC_STATIC != 0
                && (method.params.len() == args.len() || method.is_varargs && args.len() >= method.params.len().saturating_sub(1))).count() <= 1
        {
            standalone_arguments = args.iter().map(Ty::standalone_type).collect::<Vec<_>>();
            standalone_arguments.as_slice()
        } else { args };
        let candidates = self
            .lookup_order_arc(owner)
            .iter()
            .copied()
            .filter(|candidate| candidate.as_str() == owner || !self.is_interface(candidate.as_str()))
            .filter_map(|owner| self.best_static_method_on_owner(owner.as_str(), name, args))
            .collect::<Vec<_>>();
        select_best_method_candidate(self, candidates)
            .map(|candidate| self.instantiate(candidate.method, None, args))
            .or_else(|| self.unique_erased_method(owner, name, args, None, true))
    }

    fn constructor_accessible(&self, from: &str, ctor: &MethodRef, subclass: bool) -> bool {
        let flags = ctor.access_flags;
        if flags & crate::classfile::ACC_PUBLIC != 0 {
            return true;
        }
        let same_package = from.rsplit_once('/').map(|(package, _)| package)
            == ctor.owner.rsplit_once('/').map(|(package, _)| package);
        if flags & crate::classfile::ACC_PRIVATE != 0 {
            self.type_nest_host(from) == self.type_nest_host(&ctor.owner)
        } else {
            same_package || (flags & crate::classfile::ACC_PROTECTED != 0 && subclass)
        }
    }

    pub(crate) fn resolve_constructor_for_type_from(
        &self,
        site: &Ty,
        args: &[Ty],
        from: &str,
        subclass: bool,
    ) -> Option<MethodRef> {
        let owner = site.internal_name();
        if !matches!(site, Ty::Applied(..) | Ty::Enclosed(..))
            && self.all_class_type_parameters(&owner).is_empty()
        {
            self.ensure_loaded(&owner);
            if self.local_class(&owner).is_none()
                && let Some(methods) = self.methods_on_owner(&owner, "<init>")
            {
                let accessible = methods
                    .into_iter()
                    .filter(|method| {
                        method.access_flags & (ACC_STATIC | crate::classfile::ACC_BRIDGE | ACC_SYNTHETIC) == 0
                            && self.constructor_accessible(from, method, subclass)
                    })
                    .filter_map(|method| {
                        method_match_score(self, &method, args).map(|score| MethodCandidate {
                            method,
                            score,
                            reference_args: args.iter().map(functional_argument).collect(),
                        })
                    })
                    .collect::<Vec<_>>();
                if let Some(best) = select_best_method_candidate(self, accessible) {
                    return Some(best.method);
                }
            }
            return self.resolve_constructor(&owner, args);
        }
        self.resolve_constructor_for_type(site, args)
    }

    pub(crate) fn resolve_constructor_for_type(&self, site: &Ty, args: &[Ty]) -> Option<MethodRef> {
        let owner = site.internal_name();
        if !matches!(site, Ty::Applied(..) | Ty::Enclosed(..))
            && self.all_class_type_parameters(&owner).is_empty() {
            return self.resolve_constructor(&owner, args);
        }
        self.ensure_loaded(&owner);
        let hidden = self.local_class(&owner);
        let prefix = hidden.as_ref().map_or(0, |info| usize::from(info.captures_enclosing_this));
        let suffix = hidden.as_ref().map_or(0, |info| info.captured_locals.len());
        let declarations = self.declared_methods(&owner).into_iter().filter(|method|
            method.name == "<init>" && method.access_flags & ACC_SYNTHETIC == 0
                && method.params.len() >= prefix + suffix).map(|mut method| {
                method.params = method.params[prefix..method.params.len() - suffix].to_vec(); method
            }).collect::<Vec<_>>();
        let is_diamond = matches!(site.member_type(), Ty::Applied(_, arguments) if arguments.is_empty())
            && !self.class_type_parameters(&owner).is_empty();
        let candidates: Vec<(MethodCandidate, Vec<Ty>)> = declarations.iter().filter_map(|declaration| {
            if self.raw_instance_invocation(site, declaration) {
                let method = self.erased_member(declaration.clone());
                let declared = method.params.clone();
                return method_match_score(self, &method, args).map(|score| (
                    MethodCandidate {
                        method, score, reference_args: args.iter().map(functional_argument).collect(),
                    },
                    declared,
                ));
            }
            fn concrete(ty: &Ty) -> bool {
                match ty {
                    Ty::TypeVar(..) | Ty::DeferredInvocation(_) | Ty::Functional(_) | Ty::MethodReference(..) => false,
                    Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(concrete),
                    Ty::Enclosed(outer, member) => concrete(outer) && concrete(member),
                    Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => concrete(ty),
                    _ => true,
                }
            }
            // A fixed concrete class site can disqualify a constructor's own
            // inferred bounds before most-specific selection. An open diamond
            // keeps its class variables free until joint inference has run.
            if matches!(site.member_type(), Ty::Applied(_, arguments) if !arguments.is_empty() && arguments.iter().all(concrete))
                && self.inferred_type_argument_error(declaration, site, args).is_some() { return None; }
            let mut bindings = self.type_bindings_for_member(site, &owner);
            if is_diamond {
                for parameter in self.class_type_parameters(&owner) {
                    bindings.insert(parameter.id, parameter.ty());
                }
            }
            for parameter in self.function_type_parameters(site, declaration) {
                bindings.insert(parameter.id, parameter.ty());
            }
            let mut method = declaration.clone();
            method.params = method.params.iter().map(|parameter| crate::ty::generic::substitute(parameter, &bindings)).collect();
            let declared_params = method.params.clone();
            // Constructor-owned variables keep their declared bounds during
            // applicability. Class-only variables can be instantiated from
            // the input anchors before an exact method reference is tested.
            if self.function_type_parameters(site, declaration).is_empty() {
                method = self.instantiate(method, Some(site), args);
            }
            method_match_score(self, &method, args).map(|score| (
                MethodCandidate {
                    method, score, reference_args: args.iter().map(functional_argument).collect(),
                },
                declared_params,
            ))
        }).collect();
        let candidates = if is_diamond && candidates.len() > 1 {
            let expand = |params: &[Ty], cand: &MethodCandidate| -> Vec<Ty> {
                let arity = cand.reference_args.len() + 1;
                if !cand.score.varargs {
                    return params.to_vec();
                }
                let Some(Ty::Array(element)) = params.last() else {
                    return params.to_vec();
                };
                let fixed = params.len() - 1;
                (0..arity.max(params.len()))
                    .map(|idx| if idx < fixed { params[idx].clone() } else { (**element).clone() })
                    .collect()
            };
            candidates
                .iter()
                .enumerate()
                .filter(|(idx, (cand, declared))| {
                    let cand_exp = expand(declared, cand);
                    !candidates.iter().enumerate().any(|(other_idx, (other, other_declared))| {
                        other_idx != *idx
                            && other.score == cand.score
                            && {
                                let other_exp = expand(other_declared, other);
                                is_param_more_specific(self, &other_exp, &cand_exp, &other.reference_args)
                                    && !is_param_more_specific(self, &cand_exp, &other_exp, &cand.reference_args)
                            }
                    })
                })
                .map(|(_, (cand, _))| cand.clone())
                .collect()
        } else {
            candidates.into_iter().map(|(cand, _)| cand).collect()
        };
        let selected = select_best_method_candidate(self, candidates)?.method;
        // Scoring uses the applied site; emitting still uses the declaration's
        // original erased parameters and its unchanged JVM descriptor.
        declarations.into_iter().find(|method| method.descriptor == selected.descriptor)
    }

    /// Infer the standalone class type of a diamond construction. The class
    /// and constructor variables are fresh for this invocation, so a caller
    /// variable from the same declaration remains a rigid input constraint.
    pub(crate) fn inferred_diamond_site(&self, site: &Ty, args: &[Ty], invocation: u64,
        proper: &HashSet<crate::ty::TypeVariableId>) -> Option<Ty> {
        let owner = site.internal_name();
        let class_parameters = self.class_type_parameters(&owner);
        if class_parameters.is_empty() { return None; }
        let open = Ty::Applied(Ustr::from(&owner), vec![]);
        let open = if let Ty::Enclosed(outer, _) = site { Ty::Enclosed(outer.clone(), Box::new(open)) } else { open };
        let mut constructor = self.resolve_constructor_for_type(&open, args)?;
        let mut parameters = class_parameters.clone();
        parameters.extend(self.function_type_parameters(&open, &constructor));
        let names = parameters.iter().map(|parameter| {
            let fresh = crate::ty::TypeVariableId::inference(invocation,
                parameter.id.declaration_origin()?, parameter.name);
            Some((parameter.id, Ty::TypeVar(fresh, vec![])))
        }).collect::<Option<HashMap<_, _>>>()?;
        let receiver_bindings = self.type_bindings_for_member(&open, &owner);
        for parameter in &mut parameters {
            let Ty::TypeVar(fresh, _) = names[&parameter.id] else { unreachable!() };
            parameter.id = fresh;
            parameter.bounds = parameter.bounds.iter().map(|bound|
                crate::ty::generic::substitute(&crate::ty::generic::substitute(bound, &receiver_bindings), &names)).collect();
        }
        let fresh_bounds = parameters.iter().map(|parameter| (parameter.id, parameter.bounds.clone())).collect();
        constructor.params = constructor.params.iter().map(|parameter| crate::ty::generic::hydrate(
            &crate::ty::generic::substitute(&crate::ty::generic::substitute(parameter, &receiver_bindings), &names), &fresh_bounds)).collect();
        let result = Ty::Applied(Ustr::from(&owner), class_parameters.iter().map(|parameter| names[&parameter.id].clone()).collect());
        let mut bindings = HashMap::new();
        for (formal, actual) in constructor.argument_types(self, args).iter().zip(args) {
            self.bind_type_args(formal, actual, &mut bindings);
        }
        self.incorporate_invocation_bounds(&parameters, &constructor, args, &HashMap::new(), &mut bindings);
        let variables = parameters.iter().map(|parameter| parameter.id).collect::<Vec<_>>();
        let mut bindings = resolve_inference_bindings(&bindings, &variables);
        // Resolve unconstrained F-bounded class parameters (e.g. `SELF extends Foo<SELF>`)
        // to `?` so standalone diamond creations like `new RecursiveComparisonAssert<>(...).foo()`
        // do not fall back to raw types.
        for parameter in &parameters {
            if bindings.contains_key(&parameter.id) {
                continue;
            }
            let mentions_self = |ty: &Ty| -> bool {
                let mut found = false;
                let _ = crate::ty::generic::map_variable_ids(ty, &mut |id| {
                    if id == parameter.id {
                        found = true;
                    }
                    id
                });
                found
            };
            if parameter.bounds.iter().any(mentions_self) {
                bindings.insert(parameter.id, Ty::Wildcard(None));
            }
        }
        let result = crate::ty::generic::substitute(&result, &bindings);
        fn unresolved(ty: &Ty, variables: &[crate::ty::TypeVariableId], proper: &HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::TypeVar(id, _) => variables.contains(id) || !(proper.contains(id) || id.is_capture()),
                Ty::Enclosed(outer, member) => unresolved(outer, variables, proper) || unresolved(member, variables, proper),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(|arg| unresolved(arg, variables, proper)),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => unresolved(ty, variables, proper),
                _ => false,
            }
        }
        if unresolved(&result, &variables, proper) { return None; }
        let result = if let Ty::Enclosed(outer, _) = site { Ty::Enclosed(outer.clone(), Box::new(result)) } else { result };
        self.type_argument_error(&result).is_none().then_some(result)
    }

    pub fn resolve_constructor(&self, owner: &str, args: &[Ty]) -> Option<MethodRef> {
        self.ensure_loaded(owner);
        if let Some(info) = self.local_class(owner) {
            let prefix = usize::from(info.captures_enclosing_this);
            let suffix = info.captured_locals.len();
            let mut candidates = self.methods_in_hierarchy(owner, "<init>");
            candidates.retain(|m| m.owner == owner && m.access_flags & ACC_SYNTHETIC == 0
                && m.params.len() >= prefix + suffix);
            for method in &mut candidates {
                method.params = method.params[prefix..method.params.len() - suffix].to_vec();
            }
            return select_best_method_candidate(
                self,
                candidates
                    .into_iter()
                    .filter_map(|method| {
                        method_match_score(self, &method, args).map(|score| MethodCandidate {
                            method,
                            score,
                            reference_args: vec![(false, None); args.len()],
                        })
                    })
                    .collect(),
            )
            .map(|candidate| candidate.method);
        }
        self.best_instance_method_on_owner(owner, "<init>", args)
            .map(|candidate| candidate.method)
    }

    pub fn insert_local_class(&self, info: crate::hir::AnonymousObject) {
        self.inner
            .state
            .write()
            .unwrap()
            .local_classes
            .insert(info.class_name.to_string(), info);
    }

    pub fn resolve_partial_constructor(
        &self,
        owner: &str,
        args: &[Option<Ty>],
    ) -> Option<MethodRef> {
        let info = self.local_class(owner);
        let prefix = info
            .as_ref()
            .map_or(0, |i| usize::from(i.captures_enclosing_this));
        let suffix = info.as_ref().map_or(0, |i| i.captured_locals.len());
        let mut applicable = self
            .declared_methods(owner)
            .into_iter()
            .filter(|m| m.name == "<init>" && m.params.len() == args.len() + prefix + suffix)
            .filter_map(|mut m| {
                m.params = m.params[prefix..m.params.len() - suffix].to_vec();
                let actual = args
                    .iter()
                    .zip(&m.params)
                    .map(|(a, p)| a.clone().unwrap_or_else(|| p.clone()))
                    .collect::<Vec<_>>();
                method_match_score(self, &m, &actual).map(|_| m)
            });
        let method = applicable.next()?;
        applicable.next().is_none().then_some(method)
    }

    pub fn local_class(&self, owner: &str) -> Option<crate::hir::AnonymousObject> {
        self.ensure_loaded(owner);
        self.inner
            .state
            .read()
            .unwrap()
            .local_classes
            .get(owner)
            .cloned()
    }

    pub(crate) fn set_enclosing_instance(&self, owner: &str, ty: Ty) {
        self.inner
            .state
            .write()
            .unwrap()
            .enclosing_instances
            .insert(owner.to_owned(), ty);
    }

    pub(crate) fn enclosing_instance(&self, owner: &str) -> Option<Ty> {
        self.inner
            .state
            .read()
            .unwrap()
            .enclosing_instances
            .get(owner)
            .cloned()
    }

    pub(crate) fn enclosing_field(&self, owner: &str, name: &str) -> Option<FieldRef> {
        self.enclosing_field_with_receiver(owner, name).map(|(_, field)| field)
            .or_else(|| self.lexical_enclosing_static_field(owner, name))
    }

    fn lexical_enclosing_static_field(&self, owner: &str, name: &str) -> Option<FieldRef> {
        // A static nested class has lexical members without an outer instance.
        // '$' alone does not establish nesting for a legal top-level name.
        let mut lexical = self.inner_class(owner)?.outer_name?;
        // Own/inherited members still shadow every enclosing declaration.
        if self.resolve_field(&self.symbolic_type(owner), name).is_some() { return None; }
        let mut seen = HashSet::new();
        while seen.insert(lexical.clone()) {
            if let Some(field) = self.resolve_field(&self.symbolic_type(&lexical), name) {
                // Stop at the first declaration, including an instance member
                // or an inaccessible member; neither exposes a wider field.
                return (field.access_flags & ACC_STATIC != 0)
                    .then(|| self.resolve_static_field_from(&lexical, name, owner)).flatten();
            }
            lexical = self.inner_class(&lexical)?.outer_name?;
        }
        None
    }

    pub(crate) fn enclosing_field_with_receiver(&self, owner: &str, name: &str) -> Option<(Ty, FieldRef)> {
        let mut receiver = self.enclosing_instance(owner)?;
        let mut seen = HashSet::new();
        while seen.insert(receiver.internal_name()) {
            if let Some(field) = self.resolve_field(&receiver, name) {
                return Some((receiver, field));
            }
            if let Some(info) = self.local_class(&receiver.internal_name())
                && let Some(cap) = info
                    .captured_locals
                    .iter()
                    .find(|cap| cap.source_name.is_some_and(|n| n == name))
            {
                return Some((receiver.clone(), FieldRef {
                    owner: receiver.internal_name(),
                    name: cap.name.to_string(),
                    descriptor: cap.ty.descriptor(),
                    ty: cap.ty.clone(),
                    access_flags: cap.access_flags,
                }));
            }
            receiver = self.enclosing_instance(&receiver.internal_name())?;
        }
        None
    }

    pub(crate) fn lookup_method_declarations_arc(&self, owner: &str, name: &str) -> Arc<[MethodRef]> {
        self.ensure_loaded(owner);
        let (ptr, epoch) = self.cache_key();
        let key = (Ustr::from(owner), Ustr::from(name), self.calling_package_key());
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.method_decls.get(&key).cloned()
        }) {
            return hit;
        }
        let owner_pkg = owner.rsplit_once('/').map(|(package, _)| package);
        let methods = self
            .methods_in_hierarchy(owner, name)
            .into_iter()
            .filter(|method| {
                method.access_flags & crate::classfile::ACC_BRIDGE == 0
                    && (method.owner == owner
                        || (method.access_flags & ACC_PRIVATE == 0
                            && !(method.access_flags & ACC_STATIC != 0 && method.is_interface)
                            && (method.access_flags
                                & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PROTECTED)
                                != 0
                                || method.owner.rsplit_once('/').map(|(package, _)| package)
                                    == owner_pkg)))
            })
            .collect::<Vec<_>>();
        let deduped: Arc<[MethodRef]> = if methods.len() <= 1 {
            Arc::from(methods)
        } else {
            let params_descs = methods
                .iter()
                .map(|m| m.descriptor.split_once(')').map(|(p, _)| p))
                .collect::<Vec<_>>();
            let mut out = Vec::with_capacity(methods.len());
            for (i, method) in methods.iter().enumerate() {
                let p_i = params_descs[i];
                let hidden = methods.iter().enumerate().any(|(j, other)| {
                    j != i
                        && params_descs[j] == p_i
                        && other.owner != method.owner
                        && !(other.is_interface && !method.is_interface)
                        && self.is_subtype(&other.owner, &method.owner)
                });
                if !hidden {
                    out.push(method.clone());
                }
            }
            Arc::from(out)
        };
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.method_decls.insert(key, Arc::clone(&deduped));
        });
        deduped
    }

    pub(crate) fn lookup_method_declarations(&self, owner: &str, name: &str) -> Vec<MethodRef> {
        self.lookup_method_declarations_arc(owner, name).to_vec()
    }

    pub(crate) fn has_method_named(&self, owner: &str, name: &str) -> bool {
        !self.lookup_method_declarations_arc(owner, name).is_empty()
    }

    pub(crate) fn resolve_lexical_static_field(&self, start_owner: &str, name: &str) -> Option<FieldRef> {
        let mut current = start_owner.to_owned();
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.clone()) {
                return None;
            }
            if let Some(field) = self.resolve_static_field(&current, name) {
                return Some(field);
            }
            let Some(outer) = self.inner_class(&current).and_then(|info| info.outer_name) else {
                return None;
            };
            current = outer;
        }
    }

    pub(crate) fn qualified_this_receiver(&self, owner: &str, declaration: &str) -> Ty {
        let mut current = self.symbolic_type(owner);
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.internal_name()) {
                break;
            }
            if current.internal_name() == declaration {
                return current;
            }
            let Some(outer) = self.enclosing_instance(&current.internal_name()) else {
                break;
            };
            current = outer;
        }
        self.symbolic_type(declaration)
    }

    pub(crate) fn lexical_receiver(&self, owner: &str, declaration: &str) -> Ty {
        let mut current = self.symbolic_type(owner);
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current.internal_name()) { break; }
            if current.internal_name() == declaration { return current; }
            if let Some(projected) = self.resolve_supertype_application_from(&current, declaration) { return projected; }
            let Some(outer) = self.enclosing_instance(&current.internal_name()) else { break; };
            current = outer;
        }
        self.symbolic_type(declaration)
    }

    pub(crate) fn enclosing_method(
        &self,
        owner: &str,
        name: &str,
        args: &[Ty],
    ) -> Option<MethodRef> {
        // Lexical method lookup stops at a class with a member of this name,
        // even when none of its overloads applies to this invocation.
        if self.has_method_named(owner, name) { return None; }
        let mut receiver = self.enclosing_instance(owner);
        let mut seen = HashSet::new();
        while let Some(current) = receiver {
            if !seen.insert(current.internal_name()) {
                break;
            }
            if self.has_method_named(&current.internal_name(), name) {
                fn has_applied(ty: &Ty) -> bool {
                    match ty {
                        Ty::Applied(..) => true,
                        Ty::Enclosed(outer, member) => has_applied(outer) || has_applied(member),
                        _ => false,
                    }
                }
                let receiver_ty = if !has_applied(&current) {
                    self.symbolic_type(&current.internal_name())
                } else {
                    current
                };
                return self.lookup_unqualified_method(&receiver_ty, name, args).ok().flatten();
            }
            receiver = self.enclosing_instance(&current.internal_name());
        }
        let mut lexical = owner;
        while let Some((outer, _)) = lexical.rsplit_once('$') {
            if self.has_method_named(outer, name) {
                return self.lookup_unqualified_method(&self.symbolic_type(outer), name, args).ok().flatten();
            }
            lexical = outer;
        }
        None
    }

    pub(crate) fn member_type(&self, owner: &str, simple: &str) -> Option<String> {
        let mut candidates = self.member_type_candidates(owner, simple);
        if candidates.len() == 1 { candidates.pop() } else { None }
    }

    pub(crate) fn member_type_candidates(&self, owner: &str, simple: &str) -> Vec<String> {
        if let Some((first, rest)) = simple.split_once('.') {
            return self.member_type(owner, first)
                .map(|owner| self.member_type_candidates(&owner, rest)).unwrap_or_default();
        }
        // Most lexical lookups are imports or type variables. Avoid walking
        // every path through the inheritance graph for impossible member names.
        {
            let state = self.inner.state.read().unwrap();
            if !state.member_names.contains(simple) && !state.binary_names.member_names.contains(simple) {
                return Vec::new();
            }
        }
        fn inherited(catalog: &ClassCatalog, owner: &str, simple: &str, path: &mut HashSet<String>) -> Vec<String> {
            if !path.insert(owner.to_owned()) { return Vec::new(); }
            let declared = format!("{owner}${simple}");
            let mut candidates = Vec::new();
            if catalog.contains_internal_class(&declared) {
                candidates.push(declared);
            } else {
                for parent in catalog.direct_parents(owner) {
                    for candidate in inherited(catalog, parent.as_str(), simple, path) {
                        // A hidden private declaration blocks its ancestors but
                        // is not inherited, even by a subclass in the same nest.
                        let inherited = catalog.inner_class(&candidate).is_none_or(|info| {
                            info.access_flags & ACC_PRIVATE == 0
                                && (info.access_flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PROTECTED) != 0
                                    || candidate.rsplit_once('/').map(|(package, _)| package)
                                        == owner.rsplit_once('/').map(|(package, _)| package))
                        });
                        if inherited && !candidates.contains(&candidate) { candidates.push(candidate); }
                    }
                }
            }
            path.remove(owner);
            candidates
        }
        inherited(self, owner, simple, &mut HashSet::new())
    }

    pub fn methods_in_hierarchy(&self, owner: &str, name: &str) -> Vec<MethodRef> {
        let order = self.lookup_order_arc(owner);
        let state = self.inner.state.read().unwrap();
        let mut out = Vec::new();
        for ancestor in order.iter() {
            if let Some(by_name) = state.methods.get(ancestor.as_str())
                && let Some(methods) = by_name.get(name)
            {
                out.extend(methods.iter().filter(|method| self.callable_from_package(method)).cloned());
            }
        }
        out
    }

    pub(crate) fn methods_on_owner_arc(&self, owner: &str, name: &str) -> Option<Arc<[MethodRef]>> {
        self.ensure_loaded(owner);
        let (ptr, epoch) = self.cache_key();
        let key = (Ustr::from(owner), Ustr::from(name));
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.methods_on_owner.get(&key).cloned()
        }) {
            return hit;
        }
        let result = {
            let state = self.inner.state.read().unwrap();
            state
                .methods
                .get(owner)
                .and_then(|by_name| by_name.get(name))
                .map(|v| Arc::from(v.as_slice()))
        };
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.methods_on_owner.insert(key, result.clone());
        });
        result
    }

    pub(crate) fn methods_on_owner(&self, owner: &str, name: &str) -> Option<Vec<MethodRef>> {
        self.methods_on_owner_arc(owner, name).map(|v| v.to_vec())
    }

    fn unique_erased_method(
        &self,
        owner: &str,
        name: &str,
        arguments: &[Ty],
        receiver: Option<&Ty>,
        static_call: bool,
    ) -> Option<MethodRef> {
        let declarations = if static_call {
            self.methods_in_hierarchy(owner, name)
        } else {
            self.lookup_method_declarations(owner, name)
        };
        let methods = declarations
            .into_iter()
            .filter(|method| method.access_flags & ACC_SYNTHETIC == 0
                && (method.access_flags & ACC_STATIC != 0) == static_call)
            .filter(|method| {
                !static_call || method.owner == owner || !self.is_interface(&method.owner)
            })
            .collect::<Vec<_>>();
        let descriptors = methods
            .iter()
            .filter_map(|method| params_descriptor(&method.descriptor))
            .collect::<HashSet<_>>();
        if descriptors.len() != 1 {
            return None;
        }
        // Preserve the argument diagnostic when one declaration matches only
        // by erasure. The original signature still undergoes full validation.
        let erased_arguments = arguments
            .iter()
            .map(|argument| match argument {
                Ty::Functional(shape) => {
                    let mut shape = shape.clone();
                    shape.result_types = None;
                    shape.result_constant_ints = None;
                    Ty::Functional(shape)
                }
                Ty::MethodReference(..) => argument.clone(),
                argument => argument.erasure(),
            })
            .collect::<Vec<_>>();
        let candidates = methods.into_iter().filter_map(|method| {
            let mut erased = method.clone();
            erased.params = erased.params.iter().map(Ty::erasure).collect();
            method_match_score(self, &erased, &erased_arguments).map(|score| MethodCandidate {
                method,
                score,
                reference_args: erased_arguments.iter().map(functional_argument).collect(),
            })
        }).collect();
        // Erasure can recover an argument diagnostic, but cannot choose a
        // declaration that ordinary lookup rejected as ambiguous.
        let method = select_best_method_candidate(self, candidates)?.method;
        Some(self.instantiate(method, receiver, arguments))
    }

    fn best_instance_method_on_owner(
        &self,
        owner: &str,
        name: &str,
        args: &[Ty],
    ) -> Option<MethodCandidate> {
        let candidates = self
            .methods_on_owner(owner, name)?
            .into_iter()
            .filter(|method| {
                method.access_flags & (ACC_STATIC | crate::classfile::ACC_BRIDGE | ACC_SYNTHETIC) == 0
                    && self.callable_from_package(method)
            })
            .filter_map(|method| {
                method_match_score(self, &method, args).map(|score| MethodCandidate {
                    method,
                    score,
                    reference_args: args
                        .iter()
                        .map(functional_argument)
                        .collect(),
                })
            })
            .collect::<Vec<_>>();
        select_best_method_candidate(self, candidates)
    }

    fn best_static_method_on_owner(
        &self,
        owner: &str,
        name: &str,
        args: &[Ty],
    ) -> Option<MethodCandidate> {
        let raw_methods = self.methods_on_owner_arc(owner, name)?;
        let static_count = raw_methods
            .iter()
            .filter(|method| {
                method.access_flags & (ACC_STATIC | ACC_SYNTHETIC) == ACC_STATIC
                    && self.callable_from_package(method)
            })
            .count();
        if static_count == 0 {
            return None;
        }
        let overloaded = static_count > 1;
        let owner_ty = Ty::class(owner);
        let candidates = raw_methods
            .iter()
            .filter(|method| {
                method.access_flags & (ACC_STATIC | ACC_SYNTHETIC) == ACC_STATIC
                    && self.callable_from_package(method)
                    && if method.is_varargs {
                        args.len() >= method.params.len().saturating_sub(1)
                    } else {
                        args.len() == method.params.len()
                    }
            })
            .filter_map(|method| {
                if overloaded && self.inferred_type_argument_error(method, &owner_ty, args).is_some() {
                    return None;
                }
                // Applicability uses the invocation's inferred parameter types.
                // Retain the declaration for most-specific comparison and its
                // original erased descriptor, as in the existing selection path.
                let invocation = self.instantiate(method.clone(), None, args);
                method_match_score(self, &invocation, args).map(|score| MethodCandidate {
                    method: method.clone(),
                    score,
                    reference_args: args
                        .iter()
                        .map(functional_argument)
                        .collect(),
                })
            })
            .collect::<Vec<_>>();
        select_best_method_candidate(self, candidates)
    }

    pub(crate) fn lookup_order_arc(&self, owner: &str) -> Arc<[Ustr]> {
        if owner == OBJECT_CLASS {
            return Arc::from([Ustr::from(OBJECT_CLASS)]);
        }
        let (ptr, epoch) = self.cache_key();
        let owner_u = Ustr::from(owner);
        if let Some(hit) = CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr, epoch);
            c.lookup_order.get(&owner_u).cloned()
        }) {
            return hit;
        }
        let mut order = Vec::new();
        let mut seen = UstrSet::default();
        let mut queue = VecDeque::from([owner_u]);

        while let Some(current) = queue.pop_front() {
            if !seen.insert(current) {
                continue;
            }

            order.push(current);
            for parent in self.direct_parents(current.as_str()) {
                queue.push_back(parent);
            }
        }

        let result: Arc<[Ustr]> = Arc::from(order);
        let (ptr2, epoch2) = self.cache_key();
        CATALOG_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            c.sync(ptr2, epoch2);
            c.lookup_order.insert(owner_u, Arc::clone(&result));
        });
        result
    }

    pub(crate) fn lookup_order(&self, owner: &str) -> Vec<Ustr> {
        self.lookup_order_arc(owner).to_vec()
    }

    pub(crate) fn direct_parents(&self, owner: &str) -> Vec<Ustr> {
        self.ensure_loaded(owner);
        let (mut parents, is_known_class) = {
            let state = self.inner.state.read().unwrap();
            let parents = state.parents.get(owner).cloned().unwrap_or_default();
            let is_known_class = owner != OBJECT_CLASS
                && state.has_class(owner)
                && !state.interfaces.contains(owner);
            (parents, is_known_class)
        };
        if is_known_class {
            for parent in &parents {
                self.ensure_loaded(parent.as_str());
            }
            let has_class_parent = {
                let state = self.inner.state.read().unwrap();
                parents
                    .iter()
                    .any(|parent| !state.interfaces.contains(parent.as_str()))
            };
            if !has_class_parent {
                parents.push(Ustr::from(OBJECT_CLASS));
            }
        }
        parents
    }
}

#[derive(Clone)]
struct MethodCandidate {
    method: MethodRef,
    score: MethodScore,
    reference_args: Vec<(bool, Option<bool>)>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct MethodScore {
    is_private: bool,
    is_inaccessible_package: bool,
    varargs: bool,
    requires_boxing: bool,
}

fn resolve_inference_bindings(bindings: &HashMap<crate::ty::TypeVariableId, Ty>, parameters: &[crate::ty::TypeVariableId]) -> HashMap<crate::ty::TypeVariableId, Ty> {
    let inferred = bindings.iter().filter(|(name, _)| parameters.contains(name)).map(|(name, value)| (*name, value.clone())).collect::<HashMap<_, _>>();
    fn resolve(ty: &Ty, bindings: &HashMap<crate::ty::TypeVariableId, Ty>, active: &mut HashSet<crate::ty::TypeVariableId>) -> Ty {
        match ty {
            Ty::TypeVar(name, _) if ty.is_capture() || active.contains(name) => ty.clone(),
            Ty::TypeVar(name, bounds) => {
                active.insert(*name);
                let result = if let Some(value) = bindings.get(name) {
                    resolve(value, bindings, active)
                } else {
                    Ty::TypeVar(
                        *name,
                        bounds
                            .iter()
                            .map(|bound| resolve(bound, bindings, active))
                            .collect(),
                    )
                };
                active.remove(name);
                result
            }
            Ty::Enclosed(outer, member) => Ty::enclosed(resolve(outer, bindings, active), resolve(member, bindings, active)),
            Ty::Applied(owner, args) => Ty::Applied(
                *owner,
                args.iter()
                    .map(|arg| resolve(arg, bindings, active))
                    .collect(),
            ),
            Ty::Intersection(bounds) => Ty::Intersection(
                bounds
                    .iter()
                    .map(|bound| resolve(bound, bindings, active))
                    .collect(),
            ),
            Ty::Array(element) => Ty::Array(Box::new(resolve(element, bindings, active))),
            Ty::Wildcard(Some(bound)) => {
                Ty::Wildcard(Some(Box::new(resolve(bound, bindings, active))))
            }
            Ty::WildcardSuper(bound) => {
                Ty::WildcardSuper(Box::new(resolve(bound, bindings, active)))
            }
            _ => ty.clone(),
        }
    }
    bindings
        .iter()
        .map(|(name, value)| (*name, resolve(value, &inferred, &mut HashSet::from([*name]))))
        .collect()
}

fn params_descriptor(descriptor: &str) -> Option<&str> {
    let end = descriptor.find(')')?;
    Some(&descriptor[..=end])
}

fn is_object_sam_ignored(name: &str, descriptor: &str) -> bool {
    matches!(
        (name, descriptor),
        ("equals", "(Ljava/lang/Object;)Z")
            | ("hashCode", "()I")
            | ("toString", "()Ljava/lang/String;")
    )
}

fn functional_argument(ty: &Ty) -> (bool, Option<bool>) {
    match ty {
        Ty::Conditional(_, branches) => {
            let shapes = branches.iter().map(functional_argument).collect::<Vec<_>>();
            (shapes.iter().all(|shape| shape.0), shapes.first().and_then(|shape| shape.1)
                .filter(|kind| shapes.iter().all(|shape| shape.1 == Some(*kind))))
        }
        Ty::Functional(shape) => (shape.structural, shape.primitive_result),
        Ty::MethodReference(exact, _, _, primitive, ..) => (*exact, *primitive),
        _ => (false, None),
    }
}

fn is_param_more_specific(
    catalog: &ClassCatalog,
    sub: &[Ty],
    sup: &[Ty],
    references: &[(bool, Option<bool>)],
) -> bool {
    if sub.len() != sup.len() {
        return false;
    }
    sub.iter().zip(sup).enumerate().all(|(index, (a, b))| {
        if a.erasure() == b.erasure() {
            return !(matches!(a, Ty::Class(_)) && matches!(b, Ty::Applied(..)));
        }
        (a.is_primitive() && b.is_primitive() && is_assignable(a, b))
            || catalog.is_reference_assignable(a, b)
            || (references.get(index).is_some_and(|argument| argument.0)
                && function_more_specific(catalog, a, b, references[index].1))
    })
}

fn function_more_specific(catalog: &ClassCatalog, sub: &Ty, sup: &Ty, primitive_result: Option<bool>) -> bool {
    let captured = catalog.capture_type(sub.clone(), 0, crate::hir::ExprId::from_raw(la_arena::RawIdx::from_u32(1)));
    let captured = catalog.functional_method_for_type(&captured);
    let sub = catalog.ground_lambda_type(sub, &[]);
    let sup = catalog.ground_lambda_type(sup, &[]);
    let (sub, sup) = (&sub, &sup);
    let Some((mut a, mut b)) = catalog
        .functional_method_for_type(sub)
        .zip(catalog.functional_method_for_type(sup))
    else {
        return false;
    };
    let mut ap = catalog.function_type_parameters(sub, &a);
    let mut bp = catalog.function_type_parameters(sup, &b);
    if ap.len() != bp.len() || a.params.len() != b.params.len() {
        return false;
    }
    let rename = |params: &[crate::ty::TypeParam]| {
        params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                (
                    p.id,
                    Ty::TypeVar(crate::ty::TypeVariableId::alpha(i as u16, p.name), vec![]),
                )
            })
            .collect::<HashMap<_, _>>()
    };
    let ar = rename(&ap);
    let br = rename(&bp);
    a.params = a
        .params
        .iter()
        .map(|t| crate::ty::generic::substitute(t, &ar))
        .collect();
    b.params = b
        .params
        .iter()
        .map(|t| crate::ty::generic::substitute(t, &br))
        .collect();
    if let Some(captured) = &captured { a.return_ty = captured.return_ty.clone(); }
    a.return_ty = crate::ty::generic::substitute(&a.return_ty, &ar);
    b.return_ty = crate::ty::generic::substitute(&b.return_ty, &br);
    for p in &mut ap {
        p.bounds = p
            .bounds
            .iter()
            .map(|t| crate::ty::generic::substitute(t, &ar))
            .collect();
    }
    for p in &mut bp {
        p.bounds = p
            .bounds
            .iter()
            .map(|t| crate::ty::generic::substitute(t, &br))
            .collect();
    }
    fn contains_function_variable(t: &Ty) -> bool {
        match t {
            Ty::TypeVar(n, _) => n.is_alpha(),
            Ty::Enclosed(outer, member) => contains_function_variable(outer) || contains_function_variable(member),
            Ty::Applied(_, args) | Ty::Intersection(args) => {
                args.iter().any(contains_function_variable)
            }
            Ty::Array(t) | Ty::Wildcard(Some(t)) | Ty::WildcardSuper(t) => {
                contains_function_variable(t)
            }
            _ => false,
        }
    }
    let mut inferred = HashMap::new();
    for (expected, actual) in b.params.iter().zip(&a.params) {
        catalog.bind_type_args(expected, actual, &mut inferred);
    }
    if inferred
        .iter()
        .any(|(name, t)| !name.is_alpha() && contains_function_variable(t))
    {
        return false;
    }
    // The descriptor's own universally quantified variables are fixed while
    // comparing function types; only the enclosing invocation may infer types.
    inferred.retain(|name, _| !name.is_alpha());
    if !a
        .params
        .iter()
        .zip(&b.params)
        .all(|(a, b)| *a == crate::ty::generic::substitute(b, &inferred))
    {
        return false;
    }
    if let Some(captured) = &captured
        && !captured.params.iter().zip(&b.params).all(|(captured, target)| {
            let captured = crate::ty::generic::substitute(captured, &ar);
            let target = crate::ty::generic::substitute(target, &inferred);
            catalog.is_reference_assignable(&target, &captured)
                && catalog.generic_arguments_assignable(&target, &captured, false)
        })
    {
        return false;
    }
    if !ap.iter().zip(&bp).all(|(a, b)| {
        let left = if a.bounds.is_empty() {
            vec![Ty::object()]
        } else {
            a.bounds.clone()
        };
        let right = if b.bounds.is_empty() {
            vec![Ty::object()]
        } else {
            b.bounds
                .iter()
                .map(|t| crate::ty::generic::substitute(t, &inferred))
                .collect()
        };
        left == right
    }) {
        return false;
    }
    b.return_ty = crate::ty::generic::substitute(&b.return_ty, &inferred);
    if matches!(b.return_ty, Ty::TypeVar(..)) && contains_function_variable(&a.return_ty) {
        return false;
    }
    if b.return_ty != Ty::Void && a.return_ty != Ty::Void
        && a.return_ty.is_primitive() != b.return_ty.is_primitive() {
        return primitive_result.is_some_and(|primitive| primitive == a.return_ty.is_primitive());
    }
    a.return_ty == b.return_ty
        || b.return_ty == Ty::Void
        || (a.return_ty.is_primitive()
            && b.return_ty.is_primitive()
            && is_assignable(&a.return_ty, &b.return_ty))
        || (!a.return_ty.is_primitive()
            && a.return_ty != Ty::Void
            && !b.return_ty.is_primitive()
            && catalog.is_reference_assignable(&a.return_ty, &b.return_ty)
            && catalog.generic_arguments_assignable(&a.return_ty, &b.return_ty, false))
}

fn compare_method_candidates(
    catalog: &ClassCatalog,
    left: &MethodCandidate,
    right: &MethodCandidate,
) -> Ordering {
    let score_cmp = left.score.cmp(&right.score);
    if score_cmp != Ordering::Equal {
        return score_cmp;
    }
    if params_descriptor(&left.method.descriptor) == params_descriptor(&right.method.descriptor) {
        let left_interface = catalog.is_interface(&left.method.owner);
        let right_interface = catalog.is_interface(&right.method.owner);
        if left_interface != right_interface {
            let class_method = if left_interface { &right.method } else { &left.method };
            if class_method.access_flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_ABSTRACT) == crate::classfile::ACC_PUBLIC {
                return left_interface.cmp(&right_interface);
            }
        }
    }
    fn expanded(candidate: &MethodCandidate, arity: usize) -> std::borrow::Cow<'_, [Ty]> {
        let parameters = &candidate.method.params;
        if !candidate.score.varargs { return std::borrow::Cow::Borrowed(parameters); }
        let Some(Ty::Array(element)) = parameters.last() else { return std::borrow::Cow::Borrowed(parameters); };
        let fixed = parameters.len() - 1;
        std::borrow::Cow::Owned((0..arity.max(parameters.len())).map(|index|
            if index < fixed { parameters[index].clone() } else { (**element).clone() }).collect())
    }
    // Compare one additional tail component even when no varargs were supplied.
    let arity = left.reference_args.len().max(right.reference_args.len()) + 1;
    let left_params = expanded(left, arity);
    let right_params = expanded(right, arity);
    let left_more_specific = is_param_more_specific(
        catalog,
        &left_params,
        &right_params,
        &left.reference_args,
    );
    let right_more_specific = is_param_more_specific(
        catalog,
        &right_params,
        &left_params,
        &right.reference_args,
    );
    if left_more_specific && !right_more_specific {
        return Ordering::Less;
    }
    if right_more_specific && !left_more_specific {
        return Ordering::Greater;
    }
    if left_more_specific && right_more_specific
        && left.method.access_flags & ACC_STATIC == 0 && right.method.access_flags & ACC_STATIC == 0
        && catalog.method_type_param_names(&left.method).is_empty()
        && catalog.method_type_param_names(&right.method).is_empty() {
        // An inherited class implementation wins over the override-equivalent
        // interface declaration, including signatures adapted by class arguments.
        let left_interface = catalog.is_interface(&left.method.owner);
        let right_interface = catalog.is_interface(&right.method.owner);
        if left_interface != right_interface {
            let class_method = if left_interface { &right.method } else { &left.method };
            if class_method.access_flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_ABSTRACT) == crate::classfile::ACC_PUBLIC {
                return left_interface.cmp(&right_interface);
            }
        }
    }
    if left_more_specific && right_more_specific
        && (!catalog.method_type_param_names(&left.method).is_empty()
            || !catalog.method_type_param_names(&right.method).is_empty()) {
        // Inferring T from an argument can make f(T) and f(Supplier<T>)
        // temporarily have identical parameters. Preserve the declaration's
        // specificity when choosing between their distinct erased signatures.
        if let (Some(a), Some(b)) = (
            method_descriptor_to_sig(&left.method.name, &left.method.descriptor),
            method_descriptor_to_sig(&right.method.name, &right.method.descriptor),
        ) {
            let ab = is_param_more_specific(catalog, &a.params, &b.params, &left.reference_args);
            let ba = is_param_more_specific(catalog, &b.params, &a.params, &right.reference_args);
            if ab && !ba { return Ordering::Less; }
            if ba && !ab { return Ordering::Greater; }
        }
    }
    // Return covariance resolves override-equivalent declarations. It cannot
    // choose between overloads whose parameter types are incomparable.
    if !left_more_specific || !right_more_specific {
        return Ordering::Equal;
    }
    if left.method.owner != right.method.owner {
        if catalog.is_subtype(&left.method.owner, &right.method.owner) {
            return Ordering::Less;
        }
        if catalog.is_subtype(&right.method.owner, &left.method.owner) {
            return Ordering::Greater;
        }
    }
    if left.method.owner == right.method.owner && left.method.params == right.method.params {
        let abstractness = (left.method.access_flags & crate::classfile::ACC_ABSTRACT != 0)
            .cmp(&(right.method.access_flags & crate::classfile::ACC_ABSTRACT != 0));
        if abstractness != Ordering::Equal {
            return abstractness;
        }
    }
    if left.method.return_ty.erasure() == right.method.return_ty.erasure() {
        let left_typed = matches!(left.method.return_ty, Ty::Applied(..) | Ty::TypeVar(..));
        let right_typed = matches!(right.method.return_ty, Ty::Applied(..) | Ty::TypeVar(..));
        if left_typed && !right_typed { return Ordering::Less; }
        if right_typed && !left_typed { return Ordering::Greater; }
    } else {
        let left_narrower =
            catalog.is_reference_assignable(&left.method.return_ty, &right.method.return_ty);
        let right_narrower =
            catalog.is_reference_assignable(&right.method.return_ty, &left.method.return_ty);
        if left_narrower && !right_narrower {
            return Ordering::Less;
        }
        if right_narrower && !left_narrower {
            return Ordering::Greater;
        }
    }
    Ordering::Equal
}

fn select_best_method_candidate(
    catalog: &ClassCatalog,
    candidates: Vec<MethodCandidate>,
) -> Option<MethodCandidate> {
    // Arity, visibility and applicability have already been checked. There
    // is no ambiguity or specificity comparison with fewer than two matches.
    if candidates.len() < 2 {
        return candidates.into_iter().next();
    }
    let mut best: Option<MethodCandidate> = None;
    for candidate in &candidates {
        match &best {
            None => best = Some(candidate.clone()),
            Some(current) => {
                if compare_method_candidates(catalog, &candidate, current) == Ordering::Less {
                    best = Some(candidate.clone());
                }
            }
        }
    }
    let best = best?;
    // A class file can declare methods with identical parameter descriptors but
    // unrelated return types. Java invocation cannot choose using the result.
    // Genuine bridges and inherited covariant declarations remain resolvable.
    if best.method.access_flags & crate::classfile::ACC_BRIDGE == 0
        && candidates.iter().any(|candidate| {
            candidate.score == best.score
                && candidate.method.owner == best.method.owner
                && candidate.method.name == best.method.name
                && candidate.method.descriptor != best.method.descriptor
                && params_descriptor(&candidate.method.descriptor) == params_descriptor(&best.method.descriptor)
                && candidate.method.access_flags & crate::classfile::ACC_BRIDGE == 0
                && {
                    let declared = catalog.declared_methods(&best.method.owner);
                    declared.iter().any(|method| method.name == best.method.name && method.descriptor == best.method.descriptor)
                        && declared.iter().any(|method| method.name == candidate.method.name && method.descriptor == candidate.method.descriptor)
                }
        })
    { return None; }
    if candidates.iter().any(|candidate| {
        compare_method_candidates(catalog, candidate, &best) == Ordering::Equal
            && params_descriptor(&candidate.method.descriptor)
                != params_descriptor(&best.method.descriptor)
    }) {
        return None;
    }
    Some(best)
}

fn method_match_score(
    catalog: &ClassCatalog,
    method: &MethodRef,
    actual: &[Ty],
) -> Option<MethodScore> {
    // Accessible private members participate in the same invocation phases
    // and specificity rules as the caller's other applicable declarations.
    let is_private = method.access_flags & ACC_PRIVATE != 0
        && !catalog.calling_class.is_some_and(|caller| caller.as_str() == method.owner
            || catalog.type_nest_host(caller.as_str()) == catalog.type_nest_host(&method.owner));
    let is_inaccessible_package = method.name == "<init>"
        && method.access_flags & (crate::classfile::ACC_PUBLIC | ACC_PRIVATE | crate::classfile::ACC_PROTECTED) == 0
        && !catalog.calling_class.is_none_or(|caller| {
            caller.as_str().rsplit_once('/').map(|(p, _)| p)
                == method.owner.rsplit_once('/').map(|(p, _)| p)
        });
    if method.is_varargs {
        return varargs_method_score(catalog, method, actual, is_private, is_inaccessible_package);
    }
    if method.params.len() != actual.len() {
        return None;
    }
    Some(MethodScore {
        is_private,
        is_inaccessible_package,
        varargs: false,
        requires_boxing: conversion_requires_boxing(catalog, &method.params, actual)?,
    })
}

fn varargs_method_score(
    catalog: &ClassCatalog,
    method: &MethodRef,
    actual: &[Ty],
    is_private: bool,
    is_inaccessible_package: bool,
) -> Option<MethodScore> {
    let fixed_count = method.params.len().checked_sub(1)?;
    if actual.len() < fixed_count {
        return None;
    }

    if actual.len() == method.params.len()
        && let Some(requires_boxing) = conversion_requires_boxing(catalog, &method.params, actual)
    {
        return Some(MethodScore {
            is_private,
            is_inaccessible_package,
            varargs: false,
            requires_boxing,
        });
    }

    let Ty::Array(vararg_element) = method.params.last()? else {
        return None;
    };
    conversion_requires_boxing(
        catalog,
        &method.params[..fixed_count],
        &actual[..fixed_count],
    )?;
    actual[fixed_count..]
        .iter()
        .try_for_each(|arg| conversion_score(catalog, &vararg_element, arg).map(|_| ()))?;

    Some(MethodScore {
        is_private,
        is_inaccessible_package,
        varargs: true,
        requires_boxing: false,
    })
}

fn conversion_requires_boxing(catalog: &ClassCatalog, expected: &[Ty], actual: &[Ty]) -> Option<bool> {
    expected
        .iter()
        .zip(actual)
        .map(|(expected, actual)| conversion_score(catalog, expected, actual))
        // Resolve strict invocation before loose invocation. Within a phase,
        // specificity chooses the method; conversion counts do not break ties.
        .try_fold(false, |boxing, score| score.map(|score| boxing || score == 2))
}

fn method_reference_candidate_matches(
    catalog: &ClassCatalog,
    exact: bool,
    cand: &crate::ty::types::MethodReferenceCandidate,
    sam: &MethodRef,
) -> bool {
    fn has_type_var(ty: &Ty) -> bool {
        match ty {
            Ty::TypeVar(..) => true,
            Ty::Enclosed(outer, member) => has_type_var(outer) || has_type_var(member),
            Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(has_type_var),
            Ty::Array(elem) | Ty::Wildcard(Some(elem)) | Ty::WildcardSuper(elem) => has_type_var(elem),
            _ => false,
        }
    }
    let arity_ok = if cand.is_varargs {
        sam.params.len() >= cand.params.len().saturating_sub(1)
    } else {
        sam.params.len() == cand.params.len()
    };
    if !arity_ok {
        return false;
    }
    if sam.return_ty != Ty::Void {
        if cand.return_ty == Ty::Void {
            return false;
        }
        let expected_return = match &sam.return_ty {
            Ty::Wildcard(None) => None,
            Ty::Wildcard(Some(upper)) => Some(upper.as_ref()),
            Ty::WildcardSuper(lower) => Some(lower.as_ref()),
            other => Some(other),
        };
        if exact
            && let Some(expected_return) = expected_return
            && !has_type_var(expected_return)
            && !has_type_var(&cand.return_ty)
            && conversion_score(catalog, expected_return, &cand.return_ty).is_none()
        {
            return false;
        }
    }
    let vararg_elem = if cand.is_varargs {
        cand.params.last().and_then(|last| match last {
            Ty::Array(elem) => Some(elem.as_ref()),
            _ => None,
        })
    } else {
        None
    };
    for (idx, sam_param) in sam.params.iter().enumerate() {
        let sam_param = match sam_param {
            Ty::WildcardSuper(lower) => lower.as_ref(),
            Ty::Wildcard(Some(upper)) => upper.as_ref(),
            other => other,
        };
        let matched = if cand.is_varargs && idx + 1 >= cand.params.len() {
            let direct = (sam.params.len() == cand.params.len())
                .then(|| cand.params.last())
                .flatten()
                .is_some_and(|formal| {
                    has_type_var(formal)
                        || has_type_var(sam_param)
                        || conversion_score(catalog, formal, sam_param).is_some()
                });
            let expanded = vararg_elem.is_some_and(|elem| {
                has_type_var(elem)
                    || has_type_var(sam_param)
                    || conversion_score(catalog, elem, sam_param).is_some()
            });
            direct || expanded
        } else {
            let Some(formal) = cand.params.get(idx) else {
                return false;
            };
            has_type_var(formal)
                || has_type_var(sam_param)
                || conversion_score(catalog, formal, sam_param).is_some()
        };
        if !matched {
            return false;
        }
    }
    true
}

fn conversion_score(catalog: &ClassCatalog, expected: &Ty, actual: &Ty) -> Option<u16> {
    if actual == expected || actual.is_same_variable(expected) { return Some(0); }
    if let Ty::DeferredInvocation(call) = actual {
        let result = catalog.deferred_invocation_result(call, expected)?;
        return Some(if expected.is_primitive() && !result.is_primitive() { 2 } else { 4 });
    }
    if let Ty::Conditional(_, branches) = actual {
        let boxing = branches.iter().try_fold(false, |boxing, branch|
            conversion_score(catalog, expected, branch).map(|score| boxing || score == 2))?;
        return Some(if boxing { 2 } else { 4 });
    }
    fn unresolved(ty: &Ty) -> bool {
        match ty {
            Ty::DeferredInvocation(_) => true,
            Ty::TypeVar(..) => !ty.is_capture(),
            Ty::Enclosed(outer, member) => unresolved(outer) || unresolved(member),
            Ty::Applied(_, arguments) | Ty::Intersection(arguments) => arguments.iter().any(unresolved),
            Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => unresolved(element),
            _ => false,
        }
    }
    if !unresolved(actual) && !catalog.generic_arguments_assignable(actual, expected, true) {
        return None;
    }
    if expected.is_capture() {
        let boxed = boxing_type(actual);
        return catalog.is_reference_assignable(boxed.as_ref().unwrap_or(actual), expected)
            .then_some(if boxed.is_some() { 2 } else { 0 });
    }
    if let Ty::WildcardSuper(bound) = expected {
        return conversion_score(catalog, bound, actual);
    }
    if matches!((actual, expected), (Ty::Array(_), Ty::Array(_))) {
        return catalog.is_reference_assignable(actual, expected)
            .then_some(if actual == expected { 0 } else { 3 });
    }
    let open_method_var = matches!(expected, Ty::TypeVar(id, bounds)
        if !expected.is_capture()
            && matches!(id.key(), crate::ty::TypeVariableKey::Method { .. })
            && bounds.iter().all(|b| *b == Ty::object()));
    if let Ty::MethodReference(exact, returns_void, arity, _, candidates) = actual {
        return catalog
            .functional_method_for_type(expected)
            .filter(|method| {
                (*returns_void != Some(true) || method.return_ty == Ty::Void)
                    && arity.is_none_or(|arity| method.params.len() == arity)
                    && candidates.as_ref().is_none_or(|cands| {
                        cands
                            .iter()
                            .any(|cand| method_reference_candidate_matches(catalog, *exact, cand, method))
                    })
            })
            .map(|_| 4)
            .or(open_method_var.then_some(5));
    }
    if let Ty::Functional(shape) = actual {
        return catalog
            .functional_method_for_type(expected)
            .filter(|method| {
                method.params.len() == shape.arity
                    && if method.return_ty == Ty::Void {
                        shape.void_compatible
                    } else {
                        shape.value_compatible && (!shape.structural || shape.result_types.as_ref().is_none_or(|results| results.iter().enumerate().all(|(index, result)| {
                            (conversion_score(catalog, &method.return_ty, result).is_some()
                                && catalog.generic_arguments_assignable(result, &method.return_ty, true))
                                || (matches!(result, Ty::Byte | Ty::Short | Ty::Char | Ty::Int)
                                    && shape
                                        .result_constant_ints
                                        .as_ref()
                                        .and_then(|vals| vals.get(index))
                                        .copied()
                                        .flatten()
                                        .is_some_and(|value| match &method.return_ty {
                                            Ty::Byte => i8::try_from(value).is_ok(),
                                            Ty::Short => i16::try_from(value).is_ok(),
                                            Ty::Char => u16::try_from(value).is_ok(),
                                            Ty::Class(name) if name.as_str() == "java/lang/Byte" => {
                                                i8::try_from(value).is_ok()
                                            }
                                            Ty::Class(name) if name.as_str() == "java/lang/Short" => {
                                                i16::try_from(value).is_ok()
                                            }
                                            Ty::Class(name) if name.as_str() == "java/lang/Character" => {
                                                u16::try_from(value).is_ok()
                                            }
                                            _ => false,
                                        }))
                        })))
                    }
            })
            .map(|_| 4)
            .or(open_method_var.then_some(5));
    }
    if let Ty::Intersection(bounds) = expected {
        let boxing = bounds.iter().try_fold(false, |boxing, bound| {
            conversion_score(catalog, bound, actual).map(|score| boxing || score == 2)
        })?;
        return Some(if boxing { 2 } else { 3 });
    }
    if let Ty::Intersection(bounds) = actual {
        return bounds
            .iter()
            .filter_map(|bound| conversion_score(catalog, expected, bound))
            .min();
    }
    let expected_full = expected;
    let actual_full = actual;
    let expected = expected.erasure();
    let actual_is_null = matches!(actual, Ty::Null);
    let actual = actual.erasure();
    if expected == actual {
        return Some(0);
    }
    if actual_is_null && matches!(expected, Ty::Class(_) | Ty::Array(_)) {
        return Some(0);
    }
    if expected.is_primitive() && actual.is_primitive() && is_assignable(&actual, &expected) {
        return Some(1);
    }
    if let Some(boxed) = boxing_type(&actual)
        && catalog.is_reference_assignable(&boxed, &expected)
    {
        return Some(2);
    }
    if let Some(unboxed) = unboxing_type(&actual)
        && is_assignable(&unboxed, &expected)
    {
        return Some(2);
    }
    if catalog.is_reference_assignable(actual_full, expected_full) {
        return Some(3);
    }
    None
}

impl ClassCatalog {
    pub(crate) fn generic_types_disjoint(&self, left: &Ty, right: &Ty) -> bool {
        if let (Ty::Enclosed(a, am), Ty::Enclosed(b, bm)) = (left, right)
            && am.internal_name() == bm.internal_name() {
            return self.generic_types_disjoint(a, b) || self.generic_types_disjoint(am, bm);
        }
        for ty in [left, right] {
            if let Ty::Class(owner) = ty {
                self.ensure_loaded(owner.as_str());
                if self
                    .inner
                    .state
                    .read()
                    .unwrap()
                    .type_parameters
                    .get(owner.as_str())
                    .is_some_and(|p| !p.is_empty())
                {
                    return false;
                }
            }
        }
        fn collect_bounds(ty: &Ty, out: &mut HashMap<crate::ty::TypeVariableId, Vec<Ty>>) {
            match ty {
                Ty::TypeVar(name, bounds) => {
                    if !bounds.is_empty() {
                        out.entry(*name).or_insert_with(|| bounds.clone());
                    }
                    for bound in bounds {
                        collect_bounds(bound, out);
                    }
                }
                Ty::Enclosed(outer, member) => { collect_bounds(outer, out);collect_bounds(member, out); }
                Ty::Applied(_, types) | Ty::Intersection(types) => {
                    for ty in types {
                        collect_bounds(ty, out);
                    }
                }
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => {
                    collect_bounds(ty, out)
                }
                _ => {}
            }
        }
        fn applications(catalog: &ClassCatalog, ty: &Ty, out: &mut Vec<Ty>) {
            match ty {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => {
                    for bound in bounds { applications(catalog, bound, out); }
                }
                Ty::Wildcard(Some(bound)) => applications(catalog, bound, out),
                Ty::Class(_) | Ty::Applied(..) | Ty::Enclosed(..) => {
                    if matches!(ty, Ty::Applied(..) | Ty::Enclosed(..)) { out.push(ty.clone()); }
                    let owner = ty.internal_name();
                    for parent in catalog.lookup_order(&owner) {
                        if parent.as_str() != owner
                            && let Some(projected) = catalog.resolve_supertype_application_from(ty, parent.as_str())
                            && matches!(projected, Ty::Applied(..) | Ty::Enclosed(..)) {
                            out.push(projected);
                        }
                    }
                }
                _ => {}
            }
        }
        if let (Ty::Array(left), Ty::Array(right)) = (left, right) {
            return self.generic_types_disjoint(left, right);
        }
        let mut a = Vec::new();
        let mut b = Vec::new();
        let mut bounds = HashMap::new();
        collect_bounds(left, &mut bounds);
        collect_bounds(right, &mut bounds);
        applications(self, left, &mut a);
        applications(self, right, &mut b);
        let mut matches = Vec::new();
        for la in &a {
            for ra in &b {
                let same_owner = match (la, ra) {
                    (Ty::Enclosed(_, am), Ty::Enclosed(_, bm)) => am.internal_name() == bm.internal_name(),
                    (Ty::Applied(a, _), Ty::Applied(b, _)) => a == b,
                    _ => false,
                };
                if same_owner {
                    matches.push((la, ra));
                }
            }
        }
        matches.iter().enumerate().any(|(index, (left, right))| {
            let owner = left.internal_name();
            let covered_by_subtype = matches.iter().enumerate().any(|(other_idx, (other, _))| {
                other_idx != index && {
                    let other_owner = other.internal_name();
                    other_owner != owner && self.is_subtype(&other_owner, &owner)
                }
            });
            if covered_by_subtype {
                return false;
            }
            if let (Ty::Enclosed(a, am), Ty::Enclosed(b, bm)) = (left, right) {
                return self.generic_types_disjoint(a, b) || self.generic_types_disjoint(am, bm);
            }
            let (Ty::Applied(_, aa), Ty::Applied(_, ba)) = (left, right) else {
                return false;
            };
            aa.iter()
                .zip(ba)
                .any(|(a, b)| self.type_arguments_disjoint(a, b, &bounds))
        })
    }

    fn type_arguments_disjoint(
        &self,
        left: &Ty,
        right: &Ty,
        declared: &HashMap<crate::ty::TypeVariableId, Vec<Ty>>,
    ) -> bool {
        fn equivalent(left: &Ty, right: &Ty) -> bool {
            if left == right {
                return true;
            }
            match (left, right) {
                (Ty::Wildcard(None), Ty::Wildcard(Some(bound)))
                | (Ty::Wildcard(Some(bound)), Ty::Wildcard(None)) => **bound == Ty::object(),
                (Ty::Applied(a, aa), Ty::Applied(b, ba)) => {
                    a == b
                        && aa.len() == ba.len()
                        && aa.iter().zip(ba).all(|(a, b)| equivalent(a, b))
                }
                (Ty::Enclosed(a, am), Ty::Enclosed(b, bm)) => equivalent(a, b) && equivalent(am, bm),
                (Ty::Array(a), Ty::Array(b))
                | (Ty::Wildcard(Some(a)), Ty::Wildcard(Some(b)))
                | (Ty::WildcardSuper(a), Ty::WildcardSuper(b)) => equivalent(a, b),
                _ => false,
            }
        }
        if equivalent(left, right) {
            return false;
        }
        if let (Ty::Array(left), Ty::Array(right)) = (left, right) {
            return self.type_arguments_disjoint(left, right, declared);
        }
        fn exact(ty: &Ty) -> bool {
            matches!(ty, Ty::Class(_) | Ty::Applied(..) | Ty::Enclosed(..) | Ty::Array(_))
        }
        fn lower(ty: &Ty) -> Option<&Ty> {
            match ty {
                Ty::WildcardSuper(lower) => Some(lower),
                Ty::TypeVar(_, bounds) if ty.is_capture() => bounds.iter().find_map(|bound| {
                    if let Ty::WildcardSuper(lower) = bound { Some(lower.as_ref()) } else { None }
                }),
                _ => None,
            }
        }
        fn uppers(ty: &Ty, declared: &HashMap<crate::ty::TypeVariableId, Vec<Ty>>) -> Vec<Ty> {
            match ty {
                Ty::TypeVar(name, bounds) if bounds.is_empty() => declared
                    .get(name)
                    .map(|bounds| bounds.iter().map(Ty::erasure).collect())
                    .unwrap_or_else(|| vec![Ty::object()]),
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) if !bounds.is_empty() => {
                    bounds.iter().map(Ty::erasure).collect()
                }
                Ty::Wildcard(Some(bound)) => uppers(bound, declared),
                Ty::Wildcard(None) | Ty::WildcardSuper(_) => vec![Ty::object()],
                _ => vec![ty.erasure()],
            }
        }
        if exact(left) && exact(right) {
            return true;
        }
        let contains_exact = |range: &Ty, value: &Ty| {
            uppers(range, declared)
                .iter()
                .all(|upper| self.is_reference_assignable(value, upper))
                && match lower(range) {
                    Some(lower) if exact(lower) => {
                        self.is_reference_assignable(lower, value)
                    }
                    Some(lower) => uppers(lower, declared).iter().all(|bound| {
                        self.is_reference_assignable(value, bound)
                            || self.is_reference_assignable(bound, value)
                            || (self.is_interface(&bound.internal_name())
                                && self.class_access_flags(&value.internal_name())
                                    & crate::classfile::ACC_FINAL
                                    == 0)
                    }),
                    _ => true,
                }
        };
        if exact(left) {
            return !contains_exact(right, left);
        }
        if exact(right) {
            return !contains_exact(left, right);
        }
        let left_upper = uppers(left, declared);
        let right_upper = uppers(right, declared);
        for (range, upper) in [(left, &right_upper), (right, &left_upper)] {
            if let Some(lower) = lower(range) {
                if exact(lower) {
                    if upper
                        .iter()
                        .any(|upper| !self.is_reference_assignable(lower, upper))
                    {
                        return true;
                    }
                } else {
                    let lower_uppers = uppers(lower, declared);
                    if lower_uppers.iter().any(|lu| {
                        upper.iter().any(|u| {
                            !self.is_reference_assignable(lu, u)
                                && !self.is_reference_assignable(u, lu)
                                && {
                                    let lf = self.class_access_flags(&lu.internal_name());
                                    let uf = self.class_access_flags(&u.internal_name());
                                    (lf & crate::classfile::ACC_INTERFACE == 0
                                        && uf & crate::classfile::ACC_INTERFACE == 0)
                                        || lf & crate::classfile::ACC_FINAL != 0
                                        || uf & crate::classfile::ACC_FINAL != 0
                                }
                        })
                    }) {
                        return true;
                    }
                }
            }
        }
        left_upper.iter().any(|a| {
            right_upper.iter().any(|b| {
                if self.is_reference_assignable(a, b) || self.is_reference_assignable(b, a) {
                    return false;
                }
                let af = self.class_access_flags(&a.internal_name());
                let bf = self.class_access_flags(&b.internal_name());
                (af & crate::classfile::ACC_INTERFACE == 0
                    && bf & crate::classfile::ACC_INTERFACE == 0)
                    || af & crate::classfile::ACC_FINAL != 0
                    || bf & crate::classfile::ACC_FINAL != 0
            })
        })
    }

    pub(crate) fn impossible_intersection(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Intersection(bounds) => {
                fn components<'a>(ty: &'a Ty, output: &mut Vec<&'a Ty>, active: &mut HashSet<crate::ty::TypeVariableId>) {
                    match ty {
                        Ty::Intersection(bounds) => { for bound in bounds { components(bound, output, active); } }
                        Ty::TypeVar(name, bounds) if active.insert(*name) => {
                            for bound in bounds.iter().filter(|bound| !matches!(bound, Ty::WildcardSuper(_))) { components(bound, output, active); }
                            active.remove(name);
                        }
                        Ty::TypeVar(..) => {},
                        other => output.push(other),
                    }
                }
                let mut flattened = Vec::new();
                for bound in bounds { components(bound, &mut flattened, &mut HashSet::new()); }
                for (index, a) in flattened.iter().enumerate() {
                    for b in &flattened[index + 1..] {
                        if !matches!(a, Ty::Class(_) | Ty::Applied(..) | Ty::Enclosed(..) | Ty::Array(_))
                            || !matches!(b, Ty::Class(_) | Ty::Applied(..) | Ty::Enclosed(..) | Ty::Array(_))
                        {
                            continue;
                        }
                        if self.generic_types_disjoint(a, b) {
                            return true;
                        }
                        if self.is_reference_assignable(a, b) || self.is_reference_assignable(b, a)
                        {
                            continue;
                        }
                        let ai = self.is_interface(&a.internal_name());
                        let bi = self.is_interface(&b.internal_name());
                        // Upper constraints may contain class/interface GLBs
                        // even for a final class. Conflicting concrete class
                        // components, however, cannot be an inference solution.
                        if !ai && !bi {
                            return true;
                        }
                    }
                }
                bounds
                    .iter()
                    .any(|bound| self.impossible_intersection(bound))
            }
            Ty::Applied(_, args) => args.iter().any(|arg| self.impossible_intersection(arg)),
            Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => {
                self.impossible_intersection(element)
            }
            _ => false,
        }
    }

    pub(crate) fn generic_arguments_assignable(
        &self,
        actual: &Ty,
        expected: &Ty,
        infer: bool,
    ) -> bool {
        self.generic_arguments_assignable_inner(actual, expected, infer, true)
    }

    pub(crate) fn generic_arguments_assignable_without_unchecked(
        &self, actual: &Ty, expected: &Ty, infer: bool,
    ) -> bool {
        self.generic_arguments_assignable_inner(actual, expected, infer, false)
    }

    fn generic_arguments_assignable_inner(
        &self,
        actual: &Ty,
        expected: &Ty,
        infer: bool,
        allow_unchecked: bool,
    ) -> bool {
        if matches!(actual, Ty::DeferredInvocation(_)) { return conversion_score(self, expected, actual).is_some(); }
        if actual == expected || actual.is_same_variable(expected) || *actual == Ty::Null {
            return true;
        }
        match (actual, expected) {
            (Ty::Enclosed(actual_outer, actual_member), Ty::Enclosed(expected_outer, expected_member))
                if actual.internal_name() == expected.internal_name() => {
                return self.is_reference_assignable(actual_outer, expected_outer)
                    && self.generic_arguments_assignable_inner(actual_outer, expected_outer, infer, allow_unchecked)
                    && self.generic_arguments_assignable_inner(actual_member, expected_member, infer, allow_unchecked);
            }
            (Ty::Enclosed(_, member), _) => {
                if let Ty::Applied(owner, _) = expected && actual.internal_name() != owner.as_str()
                    && let Some(projected) = self.resolve_supertype_application_from(actual, owner) {
                    return self.generic_arguments_assignable_inner(&projected, expected, infer, allow_unchecked);
                }
                return self.generic_arguments_assignable_inner(member, expected, infer, allow_unchecked);
            },
            (Ty::TypeVar(_, bounds) | Ty::Intersection(bounds), Ty::Enclosed(..)) => {
                return if bounds.is_empty() { infer } else { bounds.iter().any(|bound|
                    self.is_reference_assignable(bound, expected)
                        && self.generic_arguments_assignable_inner(bound, expected, infer, allow_unchecked)) };
            }
            (Ty::Wildcard(Some(bound)), Ty::Enclosed(..)) => return self.generic_arguments_assignable_inner(bound, expected, infer, allow_unchecked),
            (_, Ty::Enclosed(_, member)) => {
                if actual.internal_name() != expected.internal_name() {
                    if let Some(projected @ Ty::Enclosed(..)) = self.resolve_supertype_application_from(actual, &expected.internal_name()) {
                        return self.generic_arguments_assignable_inner(&projected, expected, infer, allow_unchecked);
                    }
                }
                return allow_unchecked && self.generic_arguments_assignable_inner(actual, member, infer, allow_unchecked);
            },
            _ => {}
        }
        if expected.is_capture() {
            if matches!((actual, expected), (Ty::TypeVar(a, _), Ty::TypeVar(b, _)) if a == b) {
                return true;
            }
            let boxed = boxing_type(actual);
            let actual = boxed.as_ref().unwrap_or(actual);
            if !allow_unchecked && let Ty::TypeVar(_, bounds) = expected {
                if let Ty::TypeVar(_, uppers) | Ty::Intersection(uppers) = actual
                    && uppers.iter().filter(|upper| !matches!(upper, Ty::WildcardSuper(_))).any(|upper|
                        self.is_reference_assignable(upper, expected)
                            && self.generic_arguments_assignable_inner(upper, expected, infer, false))
                {
                    return true;
                }
                return bounds.iter().any(|bound| matches!(bound, Ty::WildcardSuper(lower)
                    if self.is_reference_assignable(actual, lower)
                        && self.generic_arguments_assignable_inner(actual, lower, infer, false)));
            }
            return self.is_reference_assignable(actual, expected);
        }
        if !allow_unchecked && let Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) = actual
            && !bounds.is_empty()
        {
            return bounds.iter().filter(|bound| !matches!(bound, Ty::WildcardSuper(_))).any(|bound|
                self.is_reference_assignable(bound, expected)
                    && self.generic_arguments_assignable_inner(bound, expected, infer, false));
        }
        if let (Ty::Array(actual), Ty::Array(expected)) = (actual, expected) {
            return self.generic_arguments_assignable_inner(actual, expected, infer, allow_unchecked);
        }
        let Ty::Applied(expected_owner, expected_args) = expected else {
            return true;
        };
        if let Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) = actual {
            if !bounds.is_empty() {
                return bounds.iter().any(|bound| {
                    self.is_reference_assignable(bound, expected)
                        && self.generic_arguments_assignable_inner(bound, expected, infer, allow_unchecked)
                });
            }
        }
        if let Ty::Wildcard(Some(bound)) = actual {
            return self.generic_arguments_assignable_inner(bound, expected, infer, allow_unchecked);
        }
        if let Ty::Class(owner) = actual {
            self.ensure_loaded(owner.as_str());
            if self
                .inner
                .state
                .read()
                .unwrap()
                .type_parameters
                .get(owner.as_str())
                .is_some_and(|params| !params.is_empty())
            {
                return allow_unchecked;
            }
        }
        let applied = match actual {
            Ty::Applied(owner, args) if owner == expected_owner => Some(actual.clone()),
            Ty::Applied(owner, args) => {
                self.resolve_supertype_application(owner.as_str(), args, expected_owner.as_str())
            }
            Ty::Class(owner) => {
                self.resolve_supertype_application(owner.as_str(), &[], expected_owner.as_str())
            }
            _ => None,
        };
        let Some(Ty::Applied(_, actual_args)) = applied else {
            return allow_unchecked;
        };
        let parameters = self.class_type_parameters(expected_owner.as_str());
        let bindings = parameters.iter().zip(&actual_args)
            .map(|(parameter, argument)| (parameter.id, argument.clone())).collect::<HashMap<_, _>>();
        fn closed(ty: &Ty) -> bool {
            match ty {
                Ty::TypeVar(..) | Ty::DeferredInvocation(_) => false,
                Ty::Enclosed(outer, member) => closed(outer) && closed(member),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(closed),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => closed(ty),
                _ => true,
            }
        }
        actual_args.len() == expected_args.len()
            && expected_args
                .iter()
                .zip(&actual_args)
                .enumerate()
                .all(|(index, (expected, actual))| {
                    if let Ty::Wildcard(Some(required)) = expected
                        && closed(required)
                        && let Some(parameter) = parameters.get(index)
                    {
                        // A well-formed R<T extends R<T>> supplies an upper
                        // constraint even for R<?> or a cut recursive capture.
                        // Substitute invariant parameter slots directly, so a
                        // wildcard does not recursively expand its own bound.
                        let mut upper = vec![match actual {
                            Ty::Wildcard(Some(upper)) => (**upper).clone(),
                            Ty::Wildcard(None) | Ty::WildcardSuper(_) => Ty::object(),
                            other => other.clone(),
                        }];
                        for bound in &parameter.bounds {
                            if let Ty::Applied(owner, arguments) = bound
                                && owner == expected_owner
                                && arguments.iter().all(|argument| matches!(argument, Ty::TypeVar(name, _) if bindings.contains_key(name)))
                            {
                                upper.push(Ty::Applied(*owner, arguments.iter().map(|argument| {
                                    let Ty::TypeVar(name, _) = argument else { unreachable!() };
                                    bindings[name].clone()
                                }).collect()));
                            } else if matches!(actual, Ty::Wildcard(None) | Ty::WildcardSuper(_))
                                && *bound != Ty::object()
                            {
                                let substituted = crate::ty::generic::substitute(bound, &bindings);
                                if closed(&substituted) {
                                    upper.push(substituted);
                                }
                            }
                        }
                        if upper.len() > 1 {
                            let upper = Ty::Intersection(upper);
                            return (infer || self.is_rigid_reference_assignable(&upper, required))
                                && self.type_argument_contains(expected, &upper, infer);
                        }
                    }
                    self.type_argument_contains(expected, actual, infer)
                })
    }

    fn type_argument_contains(&self, expected: &Ty, actual: &Ty, infer: bool) -> bool {
        if actual == expected || matches!(expected, Ty::Wildcard(None)) {
            return true;
        }
        if expected.is_capture() { return self.is_reference_assignable(actual, expected); }
        if *expected == Ty::object()
            && matches!(actual,Ty::WildcardSuper(bound) if **bound==Ty::object())
        {
            return true;
        }
        if let Ty::TypeVar(name, bounds) = expected {
            let witness = HashMap::from([(*name, actual.clone())]);
            return matches!(actual, Ty::TypeVar(other, _) if name == other)
                || (infer && bounds.iter().all(|bound| {
                    let bound = crate::ty::generic::substitute(bound, &witness);
                    self.is_reference_assignable(actual, &bound)
                        && self.generic_arguments_assignable(actual, &bound, infer)
                }));
        }
        if infer && !actual.is_capture() && let Ty::TypeVar(_, bounds) = actual {
            let candidate = match expected {
                Ty::Wildcard(Some(bound)) | Ty::WildcardSuper(bound) => bound.as_ref(),
                other => other,
            };
            return bounds
                .iter()
                .all(|bound| self.is_reference_assignable(candidate, bound));
        }
        let subtype = |a: &Ty, b: &Ty| {
            // Wildcard containment requires subtyping. An unchecked conversion
            // from a raw bound to a parameterized bound cannot prove containment.
            self.is_reference_assignable(a, b)
                && self.generic_arguments_assignable_inner(a, b, infer, false)
        };
        let upper_subtype = |a: &Ty, b: &Ty| {
            (infer || self.is_rigid_reference_assignable(a, b)) && subtype(a, b)
        };
        match expected {
            Ty::Wildcard(None) => true,
            Ty::Wildcard(Some(bound)) => match actual {
                Ty::Wildcard(Some(actual)) => upper_subtype(actual, bound),
                Ty::Wildcard(None) | Ty::WildcardSuper(_) => upper_subtype(&Ty::object(), bound),
                _ => upper_subtype(actual, bound),
            },
            Ty::WildcardSuper(bound) if infer && matches!(bound.as_ref(), Ty::TypeVar(..)) && !bound.is_capture() => {
                let actual = match actual {
                    Ty::WildcardSuper(lower) => lower.as_ref(),
                    Ty::Wildcard(_) => return false,
                    actual => actual,
                };
                let Ty::TypeVar(_, bounds) = bound.as_ref() else { unreachable!() };
                let mut intersection = vec![actual.clone()]; intersection.extend(bounds.iter().cloned());
                !self.impossible_intersection(&Ty::Intersection(intersection))
            }
            Ty::WildcardSuper(bound) => match actual {
                _ if bound.as_ref() == actual => true,
                Ty::WildcardSuper(actual) => subtype(bound, actual),
                Ty::Wildcard(_) => false,
                _ => subtype(bound, actual),
            },
            Ty::TypeVar(name, bounds) => {
                matches!(actual,Ty::TypeVar(other,_) if name==other)
                    || (infer && bounds.iter().all(|bound| subtype(actual, bound)))
            }
            _ if infer && !actual.is_capture() && matches!(actual, Ty::TypeVar(..)) => {
                let Ty::TypeVar(_, bounds) = actual else {
                    unreachable!()
                };
                bounds.iter().all(|bound| subtype(expected, bound))
            }
            Ty::Applied(e_owner, e_args) => matches!(
                actual,
                Ty::Applied(a_owner, a_args)
                    if a_owner == e_owner
                        && a_args.len() == e_args.len()
                        && e_args.iter().zip(a_args).all(|(e, a)| {
                            self.type_argument_contains(e, a, infer)
                                && self.type_argument_contains(a, e, infer)
                        })
            ),
            Ty::Array(e_elem) => matches!(
                actual,
                Ty::Array(a_elem)
                    if self.type_argument_contains(e_elem, a_elem, infer)
                        && self.type_argument_contains(a_elem, e_elem, infer)
            ),
            Ty::Enclosed(e_outer, e_member) => matches!(
                actual,
                Ty::Enclosed(a_outer, a_member)
                    if self.type_argument_contains(e_outer, a_outer, infer)
                        && self.type_argument_contains(a_outer, e_outer, infer)
                        && self.type_argument_contains(e_member, a_member, infer)
                        && self.type_argument_contains(a_member, e_member, infer)
            ),
            _ => false,
        }
    }

    pub(crate) fn is_rigid_reference_assignable(&self, actual: &Ty, expected: &Ty) -> bool {
        if let Ty::DeferredInvocation(call) = actual {
            let mut proper = HashSet::new();
            crate::ty::generic::map_variable_ids(expected, &mut |id| { proper.insert(id); id });
            return call.pertinent_result.as_ref().map(|result| (**result).clone())
                .or_else(|| self.deferred_invocation_result_constraints(call, expected, Some(&proper)))
                .is_some_and(|result| self.is_rigid_reference_assignable(&result, expected));
        }
        if *actual == Ty::Null {
            return !expected.is_primitive() && *expected != Ty::Void;
        }
        if expected.is_capture() {
            return self.is_reference_assignable(actual, expected);
        }
        if let Ty::TypeVar(expected_name, _) = expected {
            if matches!(actual, Ty::TypeVar(name, _) if name == expected_name) {
                return true;
            }
            return match actual {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds
                    .iter()
                    .any(|bound| self.is_rigid_reference_assignable(bound, expected)),
                _ => false,
            };
        }
        if let Ty::Intersection(bounds) = expected {
            return bounds
                .iter()
                .all(|bound| self.is_rigid_reference_assignable(actual, bound));
        }
        if let (Ty::Array(actual), Ty::Array(expected)) = (actual, expected) {
            return self.is_rigid_reference_assignable(actual, expected);
        }
        self.is_reference_assignable(actual, expected)
    }

    pub(crate) fn is_reference_assignable(&self, actual: &Ty, expected: &Ty) -> bool {
        if matches!(actual, Ty::DeferredInvocation(_)) { return conversion_score(self, expected, actual).is_some(); }
        if let (Ty::Enclosed(a, am), Ty::Enclosed(b, bm)) = (actual, expected)
            && am.internal_name() == bm.internal_name() && self.generic_types_disjoint(a, b) {
            return false;
        }
        if *actual == Ty::Null {
            return !expected.is_primitive() && *expected != Ty::Void;
        }
        if actual == expected || actual.is_same_variable(expected) {
            return true;
        }
        if let Ty::TypeVar(expected_name, bounds) = expected && expected.is_capture() {
            if matches!(actual, Ty::TypeVar(name, _) if name == expected_name) { return true; }
            if let Ty::Intersection(parts) | Ty::TypeVar(_, parts) = actual
                && parts.iter().filter(|bound| !matches!(bound, Ty::WildcardSuper(_)))
                    .any(|part| self.is_reference_assignable(part, expected)) { return true; }
            return bounds.iter().any(|bound| matches!(bound, Ty::WildcardSuper(lower)
                if self.is_reference_assignable(actual, lower)
                    && self.generic_arguments_assignable(actual, lower, false)));
        }
        if let Ty::Wildcard(Some(bound)) = actual {
            return self.is_reference_assignable(bound, expected);
        }
        if let Ty::TypeVar(_, bounds) = expected {
            if !bounds.is_empty() {
                return bounds
                    .iter()
                    .all(|bound| self.is_reference_assignable(actual, bound));
            }
        }
        if let Ty::Intersection(bounds) = expected {
            return bounds
                .iter()
                .all(|bound| self.is_reference_assignable(actual, bound));
        }
        if let Ty::TypeVar(_, bounds) = actual {
            if !bounds.is_empty() {
                return bounds
                    .iter()
                    .any(|bound| self.is_reference_assignable(bound, expected));
            }
        }
        if let Ty::Intersection(bounds) = actual {
            return bounds
                .iter()
                .any(|bound| self.is_reference_assignable(bound, expected));
        }
        if let (Ty::Array(actual), Ty::Array(expected)) = (actual, expected) {
            // Preserve capture identities in covariant reference components.
            // Erasing first would accept String[] as CAP[] for an unknown CAP.
            return self.is_reference_assignable(actual, expected);
        }
        match (actual.erasure(), expected.erasure()) {
            (Ty::Class(_), Ty::Class(expected)) if expected.as_str() == OBJECT_CLASS => true,
            (Ty::Class(actual), Ty::Class(expected)) if actual == expected => true,
            (Ty::Class(actual), Ty::Class(expected)) => self
                .lookup_order(actual.as_str())
                .iter()
                .any(|parent| parent.as_str() == expected.as_str()),
            (Ty::Array(_), Ty::Class(expected)) => matches!(
                expected.as_str(),
                OBJECT_CLASS | "java/lang/Cloneable" | "java/io/Serializable"
            ),
            (Ty::Array(actual), Ty::Array(expected)) => {
                actual == expected || self.is_reference_assignable(&actual, &expected)
            }
            _ => false,
        }
    }
}

fn normalize_internal_name(name: &str) -> Option<String> {
    let name = name.trim().trim_end_matches(".class");
    if name.is_empty() || name.starts_with('[') || name == "module-info" {
        return None;
    }
    Some(name.replace('.', "/"))
}

fn contains_fixed_variable(ty: &Ty, inference_variables: &HashSet<crate::ty::TypeVariableId>) -> bool {
    match ty {
        Ty::TypeVar(id, _) => id.is_declaration() && !inference_variables.contains(id),
        Ty::Enclosed(outer, member) => contains_fixed_variable(outer, inference_variables) || contains_fixed_variable(member, inference_variables),
        Ty::Applied(_, arguments) | Ty::Intersection(arguments) => arguments.iter().any(|ty| contains_fixed_variable(ty, inference_variables)),
        Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => contains_fixed_variable(ty, inference_variables),
        _ => false,
    }
}

fn mentions_proper_variable(ty: &Ty, proper: &HashSet<crate::ty::TypeVariableId>) -> bool {
    match ty {
        Ty::TypeVar(id, _) => proper.contains(id),
        Ty::Enclosed(outer, member) => mentions_proper_variable(outer, proper) || mentions_proper_variable(member, proper),
        Ty::Applied(_, arguments) | Ty::Intersection(arguments) => arguments.iter().any(|ty| mentions_proper_variable(ty, proper)),
        Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => mentions_proper_variable(ty, proper),
        _ => false,
    }
}

#[cfg(test)]
mod variable_identity_tests {
    use super::*;

    #[test]
    fn deferred_memo_separates_outer_inference_targets_from_fixed_caller_targets() {
        let mut catalog = ClassCatalog::default();
        catalog.insert_internal_class("p/Sam");
        catalog.mark_interface("p/Sam");
        let sam_name = Ustr::from("S");
        catalog.insert_class_type_parameters("p/Sam", vec![crate::ty::TypeParam::new(sam_name, vec![Ty::object()])]);
        let sam_variable = Ty::TypeVar(sam_name.into(), vec![Ty::object()]);
        catalog.insert_method("p/Sam", MethodSig::new(Ustr::from("action"), vec![sam_variable.clone()], sam_variable), 0x0401, true);
        catalog.insert_internal_class("p/M");
        let name = Ustr::from("T");
        let variable = Ty::TypeVar(name.into(), vec![Ty::object()]);
        let mut method = MethodSig::new(Ustr::from("m"), vec![Ty::Applied(Ustr::from("p/Sam"), vec![variable.clone()])], variable);
        method.type_params = vec![crate::ty::TypeParam::new(name, vec![Ty::object()])];
        let descriptor = method.descriptor();
        catalog.insert_method("p/M", method, 0x0001, false);
        let call = crate::ty::types::DeferredInvocation {
            assignment_context: false,
            standalone: Box::new(Ty::object()), receiver: Box::new(Ty::class("p/M")),
            owner: Ustr::from("p/M"), name: Ustr::from("m"), descriptor: Ustr::from(&descriptor),
            arguments: vec![Ty::Functional(Box::new(crate::ty::types::FunctionalShape {
                arity: 1, void_compatible: false, value_compatible: true, structural: false,
                primitive_result: None, param_types: None, result_types: None, result_constant_ints: None,
            }))], pertinent_result: None, pertinent_parameters: vec![],
        };
        let source = crate::ty::TypeVariableId::method("p/M", "caller", "(Ljava/lang/Object;)V", 0, Ustr::from("X"));
        let target = Ty::TypeVar(source, vec![Ty::object()]);
        let proper = HashSet::from([source]);
        let query = DeferredApplicabilityQuery::enter();
        assert_eq!(catalog.deferred_invocation_result_constraints(&call, &target, None), Some(Ty::object()));
        let fixed = catalog.deferred_invocation_result_constraints(&call, &target, Some(&proper)).unwrap();
        assert!(fixed.is_same_variable(&target));
        assert_eq!(catalog.deferred_invocation_result_constraints(&call, &target, None), Some(Ty::object()));
        drop(query);
        assert!(DEFERRED_APPLICABILITY.with(|state| state.borrow().results.is_empty()));
    }
}
