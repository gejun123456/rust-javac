use crate::ast::{JavaSyntaxKind, JavaSyntaxNode, JavaSyntaxToken};
use crate::call_resolver::ClassCatalog;
use crate::hir::lowering::syntax::{source_line, token_source_line};
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::{Import, Package};
use crate::ty::Ty;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use ustr::Ustr;

#[derive(Debug, Clone, Default)]
pub(super) struct TypeResolver {
    pub(super) lexical_locals: HashMap<Ustr, Ty>,
    pub(super) lexical_constants: HashMap<Ustr, crate::hir::constant::ConstantValue>,
    pub(super) lexical_fields: Vec<crate::hir::CapturedField>,
    pub(super) lexical_static_owner: Option<Ustr>,
    // Imports are fixed after for_class; method and nested-class resolvers share them.
    exact_imports: Arc<HashMap<String, String>>,
    local_types: HashMap<String, String>,
    local_type_scopes: Vec<HashMap<String, String>>,
    wildcard_imports: Arc<Vec<String>>,
    current_class: Option<String>,
    class_header: bool,
    class_base: bool,
    super_class: Option<String>,
    pub(super) catalog: ClassCatalog,
    pub(super) package: Option<Package>,
    pub(super) imports: Arc<[Import]>,
    type_vars: HashMap<Ustr, Vec<Ty>>,
    type_variable_ids: HashMap<Ustr, crate::ty::TypeVariableId>,
    type_variable_bounds: HashMap<crate::ty::TypeVariableId, Vec<Ty>>,
    type_variable_scopes: HashMap<Ustr, TypeVariableScope>,
    method_scope: bool,
    static_imports: Arc<Vec<(String, Option<String>)>>,
}

#[derive(Debug, Clone)]
struct TypeVariableScope {
    owner: Option<String>,
    method: bool,
}

struct ScopedType {
    internal_name: String,
    scope_owner: String,
    local: bool,
    declared: bool,
}

impl TypeResolver {
    pub(super) fn has_static_imports(&self) -> bool {
        !self.static_imports.is_empty()
    }
    pub(super) fn member_type_flags(&self, member: &Ty) -> u16 {
        let owner = member.internal_name();
        self.catalog.inner_class(&owner).map_or_else(
            || self.catalog.class_access_flags(&owner), |info| info.access_flags)
    }
    pub(super) fn is_type_variable(&self, name: &str) -> bool {
        self.type_vars.contains_key(&Ustr::from(name))
    }
    pub(super) fn is_declared_type_variable(&self, id: crate::ty::TypeVariableId) -> bool {
        self.type_variable_bounds.contains_key(&id)
    }

    pub(super) fn visible_type_variable(&self, name: &str, declared: bool) -> bool {
        let variable = Ustr::from(name);
        if !declared && !self.type_vars.contains_key(&variable) { return false; }
        let Some(candidate) = self.scoped_type(name) else { return true; };
        let scope = self.type_variable_scopes.get(&variable);
        let owner = scope.and_then(|scope| scope.owner.as_deref()).or(self.current_class.as_deref());
        let Some(owner) = owner else { return true; };
        if owner == candidate.scope_owner {
            // Class parameters enclose the class body; method parameters are
            // inside it, while a local class declaration is inside the method.
            // An inherited member does not hide this class's own parameter.
            return !candidate.local && (scope.is_some_and(|scope| scope.method) || !candidate.declared);
        }
        !candidate.scope_owner.strip_prefix(owner).is_some_and(|tail| tail.starts_with('$'))
    }

    pub(super) fn declared_type_variables(&self) -> HashSet<crate::ty::TypeVariableId> {
        self.type_variable_bounds.keys().copied().collect()
    }
    pub(super) fn type_variable_id(&self, name: Ustr) -> crate::ty::TypeVariableId {
        self.type_variable_ids.get(&name).copied().unwrap_or_else(|| name.into())
    }
    pub(super) fn class_type_variable_id(&self, index: u16, name: Ustr) -> crate::ty::TypeVariableId {
        crate::ty::TypeVariableId::class(self.current_class.as_deref().unwrap_or(""), index, name)
    }

    pub(super) fn check_rare_member_type(&self, qualifier: &Ty, qualifier_applied: bool,
        member: &Ty, member_applied: bool, line: u16) -> LowerResult<()> {
        // STATIC belongs to the InnerClasses entry, not class access_flags.
        let flags = self.member_type_flags(member);
        if flags & crate::classfile::ACC_STATIC != 0 && qualifier_applied {
            return Err(LowerError::Semantic {
                message: "cannot select a static member type from a parameterized type".to_owned(),
                line, range: None,
            });
        }
        if flags & crate::classfile::ACC_STATIC == 0
            && !self.catalog.class_type_parameters(&qualifier.internal_name()).is_empty()
            && !self.catalog.class_type_parameters(&member.internal_name()).is_empty()
            && qualifier_applied != member_applied {
            return Err(LowerError::Semantic {
                message: "improperly formed type: enclosing and member types must both be raw or parameterized".to_owned(),
                line, range: None,
            });
        }
        Ok(())
    }
    pub fn for_class(
        package: Option<&Package>,
        imports: &[Import],
        current_class: &str,
        catalog: &ClassCatalog,
    ) -> LowerResult<Self> {
        let mut resolver = Self {
            lexical_locals: HashMap::new(),
            lexical_constants: HashMap::new(),
            lexical_fields: Vec::new(),
            lexical_static_owner: None,
            exact_imports: Arc::default(),
            local_types: HashMap::new(),
            local_type_scopes: Vec::new(),
            wildcard_imports: Arc::default(),
            current_class: Some(current_class.to_string()),
            class_header: false,
            class_base: false,
            super_class: Some("java/lang/Object".to_string()),
            catalog: catalog.for_calling_class(current_class),
            package: package.cloned(),
            imports: imports.into(),
            type_vars: HashMap::new(),
            type_variable_ids: HashMap::new(),
            type_variable_bounds: HashMap::new(),
            type_variable_scopes: HashMap::new(),
            method_scope: false,
            static_imports: Arc::default(),
        };

        for import in imports {
            resolver.add_import(import)?;
        }
        if let Some(package) = package {
            Arc::make_mut(&mut resolver.wildcard_imports)
                .push(package.name.as_str().replace('.', "/"));
        }

        Ok(resolver)
    }

    pub fn for_anonymous_class(&self, current_class: &str, super_class: &str) -> Self {
        let mut resolver = self.clone();
        resolver.current_class = Some(current_class.to_string());
        resolver.catalog = self.catalog.for_calling_class(current_class);
        resolver.super_class = Some(super_class.to_string());
        resolver.method_scope = false;
        resolver
    }

    pub fn resolve_type_name(
        &self, name: &str, line: u16, type_vars: &HashSet<Ustr>,
    ) -> LowerResult<Ty> {
        let ty = self.resolve_type_name_impl(name, line, type_vars)?;
        if name.contains('$') && !matches!(ty, Ty::TypeVar(..)) {
            if let Some((qualifier, _)) = name.rsplit_once('.')
                && qualifier.contains('$')
                && !self.catalog.contains_package(&qualifier.replace('.', "/")) {
                self.resolve_type_name(qualifier, line, type_vars)?;
            }
            let simple = name.rsplit('.').next().unwrap_or(name);
            if simple.contains('$')
                && let Some(info) = self.catalog.inner_class(&ty.internal_name())
                && info.inner_name.as_deref() != Some(simple) {
                return Err(LowerError::UnknownType {name: name.to_owned(), line});
            }
        }
        if let Some(from) = self.current_class.as_deref().filter(|owner| !owner.is_empty()) {
            for (position, _) in name.match_indices('.') {
                if let Ok(qualifier) = self.resolve_type_name_impl(&name[..position], line, type_vars)
                    && !self.catalog.type_accessible_from(&qualifier, from) {
                    return Err(LowerError::Semantic {
                        message: format!("type qualifier {} is not accessible", &name[..position]),
                        line, range: None,
                    });
                }
            }
        }
        Ok(ty)
    }

    fn resolve_type_name_impl(
        &self,
        name: &str,
        line: u16,
        type_vars: &HashSet<Ustr>,
    ) -> LowerResult<Ty> {
        if !name.contains('.')
            && self.visible_type_variable(name, type_vars.contains(&Ustr::from(name)))
        {
            let bounds = self
                .type_vars
                .get(&Ustr::from(name))
                .cloned()
                .unwrap_or_default();
            return Ok(crate::ty::generic::hydrate(
                &Ty::TypeVar(self.type_variable_id(Ustr::from(name)), bounds),
                &self.type_variable_bounds,
            ));
        }

        if let Some(current_class) = self.current_class_match(name) {
            return Ok(Ty::Class(Ustr::from(current_class)));
        }

        if let Some(scoped) = self.scoped_class(name) {
            if self.local_types.get(name) != Some(&scoped) {
                self.check_static_nested_type(name, line)?;
            }
            return Ok(Ty::class(scoped));
        }

        if name.contains('.') {
            return self.resolve_qualified_type(name, line);
        }

        if let Some(internal) = self.exact_imports.get(name) {
            return Ok(Ty::Class(Ustr::from(internal.as_str())));
        }

        if let Some(internal) = self.package_type(name) {
            return Ok(Ty::class(internal));
        }

        if let Some(internal) = self.on_demand_type(name, line)? {
            return Ok(Ty::class(internal));
        }

        Err(LowerError::UnknownType {
            name: name.to_string(),
            line,
        })
    }

    pub(super) fn with_type_parameters(&self, params: &[crate::ty::TypeParam]) -> Self {
        let mut resolver = self.clone();
        resolver.add_type_parameters(params);
        resolver
    }

    fn add_type_parameters(&mut self, params: &[crate::ty::TypeParam]) {
        for param in params {
            self.type_vars.insert(param.name, param.bounds.clone());
            if let Some(previous) = self.type_variable_ids.insert(param.name, param.id)
                && previous != param.id && previous.is_unscoped() {
                self.type_variable_bounds.remove(&previous);
            }
            self.type_variable_bounds.insert(param.id, param.bounds.clone());
            self.type_variable_scopes.insert(param.name, TypeVariableScope {
                owner: self.current_class.clone(), method: self.method_scope,
            });
        }
    }

    pub(super) fn declared_type_var_names(&self) -> Vec<Ustr> {
        self.type_vars.keys().copied().collect()
    }

    pub(super) fn with_method_type_parameters(&self, params: &[crate::ty::TypeParam]) -> Self {
        let mut resolver = self.clone();
        resolver.method_scope = true;
        resolver.add_type_parameters(params);
        resolver
    }

    pub fn resolve_instance_method(
        &self,
        receiver: &Ty,
        name: &str,
        args: &[Ty],
    ) -> Option<crate::call_resolver::MethodRef> {
        self.catalog.resolve_instance_method(receiver, name, args)
    }

    pub fn resolve_static_method(
        &self,
        owner: &str,
        name: &str,
        args: &[Ty],
    ) -> Option<crate::call_resolver::MethodRef> {
        self.catalog.resolve_static_method(owner, name, args)
    }

    pub fn resolve_constructor(
        &self,
        owner: &Ty,
        args: &[Ty],
    ) -> Option<crate::call_resolver::MethodRef> {
        self.catalog.resolve_constructor_for_type(owner, args)
    }

    pub fn is_interface(&self, internal_name: &str) -> bool {
        self.catalog.is_interface(internal_name)
    }

    pub fn resolve_static_field(
        &self,
        owner: &str,
        name: &str,
    ) -> Option<crate::call_resolver::FieldRef> {
        self.catalog.resolve_static_field_from(owner, name, self.current_class_name().unwrap_or(""))
    }

    pub fn functional_interface_method(&self, ty: &Ty) -> Option<crate::call_resolver::MethodRef> {
        self.catalog.functional_method_for_type(ty)
    }

    pub(super) fn with_lexical_enclosing(&self, ty: Ty) -> Ty {
        if matches!(ty, Ty::Enclosed(..)) { return ty; }
        if let Ty::Array(element) = ty { return Ty::Array(Box::new(self.with_lexical_enclosing(*element))); }
        if !matches!(ty, Ty::Class(_) | Ty::Applied(..)) { return ty; }
        let owner = ty.internal_name();
        if matches!(ty, Ty::Class(_)) && !self.catalog.class_type_parameters(&owner).is_empty() {
            return ty;
        }
        let Some(declaration_outer) = self.catalog.type_enclosing_instance(&owner) else { return ty; };
        let Some(current) = self.current_class_name() else { return ty; };
        let outer_owner = declaration_outer.internal_name();
        let mut site = self.catalog.symbolic_type(current);
        let mut seen = HashSet::new();
        while seen.insert(site.internal_name()) {
            if let Some(projected) = self.catalog.resolve_supertype_application_from(&site, &outer_owner) {
                return Ty::enclosed(projected, ty);
            }
            let outer = self.catalog.type_enclosing_instance(&site.internal_name()).or_else(|| {
                // A static nested class still sees member types inherited by
                // its lexical owner, including concrete enclosing arguments.
                self.catalog.inner_class(&site.internal_name()).and_then(|info| info.outer_name)
                    .or_else(|| {
                        let name = site.internal_name();
                        (!self.catalog.contains_internal_class(&name))
                            .then(|| name.rsplit_once('$').map(|(outer, _)| outer.to_owned()))
                            .flatten()
                    })
                    .map(|owner| self.catalog.symbolic_type(&owner))
            });
            let Some(outer) = outer else { break; };
            site = outer;
        }
        ty
    }

    pub fn current_class_ty(&self) -> Ty {
        self.current_class
            .as_deref()
            .map(|owner| self.catalog.symbolic_type(owner))
            .unwrap_or_else(Ty::object)
    }

    pub fn current_class_name(&self) -> Option<&str> {
        self.current_class.as_deref()
    }

    pub(super) fn declaration_annotation_scope(&self) -> Self {
        let mut resolver = self.clone();
        resolver.current_class = self.current_class.as_deref()
            .and_then(|owner| owner.rsplit_once('$').map(|(outer, _)| outer.to_owned()));
        resolver
    }

    pub(super) fn class_header_scope(&self) -> Self {
        let mut resolver = self.clone();
        resolver.class_header = true;
        resolver
    }

    pub(super) fn class_base_scope(&self) -> Self {
        let mut resolver = self.class_header_scope();
        resolver.class_base = true;
        resolver
    }

    pub(super) fn register_supertype_qualifiers(&self, node: &JavaSyntaxNode) {
        let Some(owner) = self.current_class_name() else { return; };
        let Some(name) = type_name_text(node) else { return; };
        // Only the base type's source qualifiers create hierarchy-completion
        // dependencies. Generic arguments and bounds may refer to own members.
        for (position, _) in name.match_indices('.') {
            if let Ok(qualifier) = self.resolve_type_name(&name[..position], source_line(node), &HashSet::new()) {
                self.catalog.insert_header_dependency(owner, &qualifier.internal_name());
            }
        }
    }

    pub(super) fn annotation_field(&self, name: &str, line: u16) -> LowerResult<Option<crate::call_resolver::FieldRef>> {
        let mut owner = self.current_class.as_deref();
        while let Some(current) = owner {
            if let Some(field) = self.catalog.resolve_field(&Ty::class(current), name) { return Ok(Some(field)); }
            owner = current.rsplit_once('$').map(|(outer, _)| outer);
        }
        self.resolve_imported_static_field(name, line)
    }

    pub fn current_super_ty(&self) -> Ty {
        if let (Some(current), Some(parent)) = (&self.current_class, &self.super_class)
            && let Some(ty) = self.catalog.instantiated_parent_types(&self.catalog.symbolic_type(current))
                .into_iter().find(|ty| ty.internal_name() == *parent) {
            return ty;
        }
        self.super_class
            .as_deref()
            .map(|parent| self.catalog.symbolic_super_type(self.current_class.as_deref().unwrap_or(""), parent))
            .unwrap_or_else(Ty::object)
    }

    pub(super) fn is_source_local_type(&self, internal_name: &str) -> bool {
        self.local_types.values().any(|name| internal_name == name
            || internal_name.strip_prefix(name).is_some_and(|suffix| suffix.starts_with('$')))
    }

    pub(super) fn register_local_type(&mut self, simple_name: &str, internal_name: &str) {
        self.local_types
            .insert(simple_name.to_owned(), internal_name.to_owned());
        self.catalog.insert_internal_class(internal_name);
    }

    pub(super) fn enter_local_type_scope(&mut self) {
        self.local_type_scopes.push(self.local_types.clone());
    }

    pub(super) fn exit_local_type_scope(&mut self) {
        if let Some(types) = self.local_type_scopes.pop() { self.local_types = types; }
    }

    pub(super) fn local_type_bindings(&self, names: &HashSet<Ustr>) -> Vec<(String, String)> {
        names.iter().filter_map(|name| self.local_types.get(name.as_str())
            .map(|internal| (name.to_string(), internal.clone()))).collect()
    }

    pub(super) fn register_scoped_type(&self, node: &JavaSyntaxNode, owner: &str) {
        crate::compiler::register_scoped_type(&self.catalog, node, owner,
            self.package.as_ref().map(|package| package.name.as_str()), &self.imports,
            &self.local_types, &self.type_vars, &self.type_variable_ids);
    }

    pub(super) fn with_enclosing_context(&mut self, enclosing: &Self, inherit_type_vars: bool) {
        self.lexical_locals = enclosing.lexical_locals.clone();
        self.lexical_constants = enclosing.lexical_constants.clone();
        self.lexical_fields = enclosing.lexical_fields.clone();
        self.lexical_static_owner = enclosing.lexical_static_owner;
        for (name, internal) in &enclosing.local_types {
            self.local_types
                .entry(name.clone())
                .or_insert_with(|| internal.clone());
        }
        if inherit_type_vars {
            for (id, bounds) in &enclosing.type_variable_bounds {
                self.type_variable_bounds.entry(*id).or_insert_with(|| bounds.clone());
            }
            for (name, id) in &enclosing.type_variable_ids {
                self.type_variable_ids.entry(*name).or_insert(*id);
            }
            for (name, bounds) in &enclosing.type_vars {
                self.type_vars
                    .entry(*name)
                    .or_insert_with(|| bounds.clone());
                if let Some(scope) = enclosing.type_variable_scopes.get(name) {
                    self.type_variable_scopes.entry(*name).or_insert_with(|| scope.clone());
                }
            }
        }
    }

    pub(super) fn set_super_class(&mut self, ty: &Ty) {
        self.super_class = Some(ty.internal_name());
    }

    pub fn resolve_class_reference(&self, name: &str) -> Option<String> {
        if name.contains('$') {
            return self.resolve_type_name(name, 1, &HashSet::new()).ok().map(|ty| ty.internal_name());
        }
        if let Some(scoped) = self.scoped_class(name) {
            return Some(scoped);
        }
        if let Some(current_class) = self.current_class_match(name) {
            return Some(current_class.to_string());
        }

        if name.contains('.') {
            return self
                .resolve_qualified_type(name, 1)
                .ok()
                .map(|ty| ty.internal_name());
        }

        if let Some(internal) = self.exact_imports.get(name) {
            return Some(internal.clone());
        }

        if let Some(internal) = self.package_type(name) {
            return Some(internal);
        }

        match self.on_demand_type(name, 1) {
            Ok(Some(internal)) => return Some(internal),
            Err(_) => return None,
            Ok(None) => {}
        }

        self.catalog.resolve_simple_name(name).map(str::to_string)
    }

    fn static_import_type(&self, path: &str) -> Option<String> {
        if let Some(name) = self.imported_type(path) {
            if path.contains('$') {
                return self.resolve_type_name(path, 1, &HashSet::new()).ok().map(|ty| ty.internal_name());
            }
            return Some(name);
        }
        let (owner, member) = path.rsplit_once('.')?;
        let owner = self.static_import_type(owner)?;
        self.catalog.member_type(&owner, member)
    }

    fn imported_type(&self, path: &str) -> Option<String> {
        let segments = path.split('.').collect::<Vec<_>>();
        // Once a qualified prefix denotes a named-package class, remaining
        // segments select member types, even if a package has the same name.
        for length in 2..=segments.len() {
            let prefix = segments[..length].join("/");
            if self.catalog.contains_internal_class(&prefix) {
                let mut owner = prefix;
                for segment in &segments[length..] {
                    owner = self.catalog.member_type(&owner, segment)?;
                }
                return Some(owner);
            }
        }
        self.catalog.resolve_qualified_name(path).map(str::to_owned)
    }

    fn add_import(&mut self, import: &Import) -> LowerResult<()> {
        let line = import.source_line.unwrap_or(1);
        if import.is_static {
            let path = import.path.as_str();
            let (owner, member) = if import.is_wildcard {
                (path, None)
            } else if let Some((owner, member)) = path.rsplit_once('.') {
                (owner, Some(member.to_owned()))
            } else {
                return Err(LowerError::UnknownImport {
                    name: path.to_owned(),
                    line,
                    range: import.source_range,
                });
            };
            if let Some(owner) = self.static_import_type(owner) {
                if let Some(member) = &member
                    && let Some(internal) = self.catalog.member_type(&owner, member)
                {
                    self.add_exact_import(member, internal, import)?;
                }
                Arc::make_mut(&mut self.static_imports).push((owner, member));
            } else {
                return Err(LowerError::UnknownImport {
                    name: path.to_owned(),
                    line,
                    range: import.source_range,
                });
            }
            return Ok(());
        }

        let path = import.path.as_str();
        if !import.is_wildcard && path.contains('$') {
            self.resolve_type_name(path, line, &HashSet::new())?;
        }
        if !self.catalog.resolve_import(path, import.is_wildcard)
            && !(import.is_wildcard && self.imported_type(path).is_some()) {
            return Err(LowerError::UnknownImport {
                name: path.to_string(),
                line,
                range: import.source_range,
            });
        }

        let internal = if import.is_wildcard {
            self.imported_type(path)
                .unwrap_or_else(|| path.replace('.', "/"))
        } else {
            self.imported_type(path).ok_or_else(|| LowerError::UnknownImport {
                name: path.to_owned(), line, range: import.source_range,
            })?
        };
        if import.is_wildcard {
            Arc::make_mut(&mut self.wildcard_imports).push(internal);
        } else if let Some(simple) = path.rsplit('.').next() {
            self.add_exact_import(simple, internal, import)?;
        }
        Ok(())
    }

    fn add_exact_import(
        &mut self,
        simple: &str,
        internal: String,
        import: &Import,
    ) -> LowerResult<()> {
        if self
            .exact_imports
            .get(simple)
            .is_some_and(|previous| previous != &internal)
        {
            return Err(LowerError::Semantic {
                message: format!("conflicting imports for type {simple}"),
                line: import.source_line.unwrap_or(1),
                range: import.source_range,
            });
        }
        Arc::make_mut(&mut self.exact_imports).insert(simple.to_owned(), internal);
        Ok(())
    }

    pub(super) fn validate_top_level_import_conflicts(&self, declarations: &[crate::hir::TypeDecl]) -> LowerResult<()> {
        for declaration in declarations {
            let simple = declaration.name.as_str().rsplit('/').next().unwrap_or(declaration.name.as_str());
            if let Some(imported) = self.exact_imports.get(simple)
                && imported != declaration.name.as_str() {
                let import = self.imports.iter().find(|import| !import.is_wildcard
                    && self.catalog.resolve_qualified_name(import.path.as_str()) == Some(imported.as_str()));
                return Err(LowerError::Semantic { message: format!("type {simple} is already defined in this compilation unit"),
                    line: import.and_then(|import| import.source_line).unwrap_or(1),
                    range: import.and_then(|import| import.source_range) });
            }
        }
        Ok(())
    }

    fn import_accessible(&self, owner: &str, flags: u16) -> bool {
        flags & crate::classfile::ACC_PRIVATE == 0
            && (flags & crate::classfile::ACC_PUBLIC != 0
                || owner.rsplit_once('/').map_or("", |(package, _)| package)
                    == self.package.as_ref().map(|package| package.name.as_str().replace('.', "/")).as_deref().unwrap_or(""))
    }

    pub(super) fn validate_static_imports(&self) -> LowerResult<()> {
        for import in self.imports.iter().filter(|import| import.is_static) {
            let path = import.path.as_str();
            let (owner, member) = if import.is_wildcard { (path, None) }
                else { let Some((owner, member)) = path.rsplit_once('.') else { continue; }; (owner, Some(member)) };
            let Some(owner) = self.static_import_type(owner) else { continue; };
            let owner_flags = self.catalog.inner_class(&owner).map_or_else(|| self.catalog.class_access_flags(&owner), |info| info.access_flags);
            let mut valid = self.import_accessible(&owner, owner_flags);
            if let Some(member) = member {
                let fields = self.catalog.static_field_candidates(&owner, member).into_iter()
                    .filter(|field| self.import_accessible(&field.owner, field.access_flags)).collect::<Vec<_>>();
                if fields.len() > 1 {
                    return Err(LowerError::Semantic { message: format!("ambiguous static field import: {member}"),
                        line: import.source_line.unwrap_or(1), range: import.source_range });
                }
                let method = self.catalog.methods_in_hierarchy(&owner, member).iter().any(|method|
                    method.access_flags & crate::classfile::ACC_STATIC != 0
                        && (method.owner == owner || !self.catalog.is_interface(&method.owner))
                        && self.import_accessible(&method.owner, method.access_flags));
                let ty = self.catalog.member_type(&owner, member).is_some_and(|name| {
                    let flags = self.catalog.inner_class(&name).map_or_else(|| self.catalog.class_access_flags(&name), |info| info.access_flags);
                    flags & crate::classfile::ACC_STATIC != 0 && self.import_accessible(&name, flags)
                });
                valid &= !fields.is_empty() || method || ty;
            }
            if !valid {
                return Err(LowerError::UnknownImport { name: path.to_owned(),
                    line: import.source_line.unwrap_or(1), range: import.source_range });
            }
        }
        Ok(())
    }

    pub(super) fn resolve_imported_static_field(
        &self,
        name: &str,
        line: u16,
    ) -> LowerResult<Option<crate::call_resolver::FieldRef>> {
        for single in [true, false] {
            let mut chosen: Option<crate::call_resolver::FieldRef> = None;
            for (owner, member) in self.static_imports.iter() {
                if member.is_some() != single || member.as_deref().is_some_and(|m| m != name) {
                    continue;
                }
                for field in self.catalog.static_field_candidates(owner, name).into_iter()
                    .filter(|field| self.import_accessible(&field.owner, field.access_flags)) {
                    if chosen
                        .as_ref()
                        .is_some_and(|previous| previous.owner != field.owner)
                    {
                        return Err(LowerError::Semantic {
                            message: format!("ambiguous static field import: {name}"),
                            line,
                            range: None,
                        });
                    }
                    chosen = Some(field);
                }
            }
            if chosen.is_some() {
                return Ok(chosen);
            }
        }
        Ok(None)
    }

    pub(super) fn resolve_imported_static_method(
        &self,
        name: &str,
        args: &[Ty],
    ) -> Option<crate::call_resolver::MethodRef> {
        // A member method shadows imports by name, even when its overloads
        // cannot accept this invocation's arguments (JLS 6.4.1).
        if let Some(owner) = &self.current_class
            && self.catalog.methods_in_hierarchy(owner, name).iter().any(|method|
                method.owner == *owner || (method.access_flags & crate::classfile::ACC_PRIVATE == 0
                    && (method.access_flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PROTECTED) != 0
                        || method.owner.rsplit_once('/').map(|(package, _)| package) == owner.rsplit_once('/').map(|(package, _)| package)))) {
            return None;
        }
        let single = self.static_imports.iter().any(|(owner, member)| member.as_deref() == Some(name)
            && self.catalog.methods_in_hierarchy(owner, name).iter().any(|method|
                method.access_flags & crate::classfile::ACC_STATIC != 0
                    && (method.owner == *owner || !self.catalog.is_interface(&method.owner))
                    && self.import_accessible(&method.owner, method.access_flags)));
        let methods = self.static_imports.iter()
            .filter(|(_, member)| member.is_some() == single && member.as_deref().is_none_or(|member| member == name))
            .flat_map(|(owner, _)| self.catalog.methods_in_hierarchy(owner, name).into_iter()
                .filter(move |method| method.owner == *owner || !self.catalog.is_interface(&method.owner)))
            .filter(|method| method.access_flags & crate::classfile::ACC_STATIC != 0
                && self.import_accessible(&method.owner, method.access_flags))
            .collect();
        self.catalog.select_imported_static_method(methods, args)
    }

    pub(super) fn imported_field_site(&self, name: &str, field: &crate::call_resolver::FieldRef) -> Option<&str> {
        for single in [true, false] {
            for (owner, member) in self.static_imports.iter() {
                if member.is_some() != single || member.as_deref().is_some_and(|member| member != name) { continue; }
                if self.catalog.resolve_static_field_from(owner, name, self.current_class_name().unwrap_or(""))
                    .is_some_and(|candidate| candidate.owner == field.owner && candidate.name == field.name) {
                    return Some(owner);
                }
            }
        }
        None
    }

    pub(super) fn imported_method_site(&self, name: &str, args: &[Ty], method: &crate::call_resolver::MethodRef) -> Option<&str> {
        self.static_imports.iter().filter(|(_, member)| member.as_deref().is_none_or(|member| member == name))
            .find_map(|(owner, _)| self.catalog.resolve_static_method(owner, name, args)
                .filter(|candidate| candidate.owner == method.owner && candidate.descriptor == method.descriptor)
                .map(|_| owner.as_str()))
    }

    fn on_demand_type(&self, name: &str, line: u16) -> LowerResult<Option<String>> {
        let mut candidates = HashSet::new();
        if let Some(internal) = self.catalog.resolve_java_lang(name) {
            candidates.insert(internal.to_owned());
        }
        for owner in self.wildcard_imports.iter() {
            let candidate = if self.catalog.contains_internal_class(owner) {
                self.catalog.member_type(owner, name)
            } else {
                let internal = format!("{owner}/{name}");
                self.catalog.contains_internal_class(&internal).then_some(internal)
            };
            if let Some(candidate) = candidate
                && self.import_accessible(&candidate, self.member_type_flags(&Ty::class(&candidate))) {
                candidates.insert(candidate);
            }
        }
        for (owner, member) in self.static_imports.iter() {
            if member.is_none() && let Some(candidate) = self.catalog.member_type(owner, name) {
                let flags = self.member_type_flags(&Ty::class(&candidate));
                if flags & crate::classfile::ACC_STATIC != 0 && self.import_accessible(&candidate, flags) {
                    candidates.insert(candidate);
                }
            }
        }
        if candidates.len() > 1 {
            return Err(LowerError::Semantic {
                message: format!("reference to type {name} is ambiguous"), line, range: None,
            });
        }
        Ok(candidates.into_iter().next())
    }

    fn package_type(&self, name: &str) -> Option<String> {
        let internal = match &self.package {
            Some(package) => format!("{}/{}", package.name.as_str().replace('.', "/"), name),
            None => name.to_owned(),
        };
        self.catalog
            .contains_internal_class(&internal)
            .then_some(internal)
    }

    fn current_class_match(&self, name: &str) -> Option<&str> {
        let current_class = self.current_class.as_deref()?;
        let simple_name = current_class.rsplit('/').next().unwrap_or(current_class);
        (name == simple_name || simple_name.rsplit('$').next() == Some(name))
            .then_some(current_class)
    }

    fn resolve_qualified_type(&self, name: &str, line: u16) -> LowerResult<Ty> {
        if let Some((head, tail)) = name.split_once('.')
            && self.visible_type_variable(head, false)
            && let Some(bounds) = self.type_vars.get(&Ustr::from(head))
        {
            // javac attributes a class's bases before entering the bounds of
            // its own parameters (Attr.selectSym, TYPEVAR). Outer parameters
            // already have bounds and remain usable here.
            if self.class_base && self.type_variable_scopes.get(&Ustr::from(head))
                .is_some_and(|scope| !scope.method && scope.owner == self.current_class) {
                return Err(LowerError::Semantic {message: "type variable cannot be dereferenced in its class supertype".to_owned(), line, range: None});
            }
            return self.resolve_type_variable_member(name, tail, bounds, line);
        }
        if let Some(internal) = self.imported_type(name) {
            return Ok(Ty::class(internal));
        }

        if let Some((head, tail)) = name.split_once('.')
            && !head.is_empty()
            && let Some(owner) = self
                .exact_imports
                .get(head)
                .or_else(|| self.local_types.get(head))
                .cloned()
                .or_else(|| {
                    self.resolve_type_name(head, line, &HashSet::new())
                        .ok()
                        .map(|ty| ty.internal_name())
                })
        {
            let mut current = owner;
            let mut found = true;
            for segment in tail.split('.') {
                if let Some(next) = self.catalog.member_type(&current, segment) {
                    current = next;
                } else {
                    let candidate = format!("{current}${segment}");
                    if self.catalog.contains_internal_class(&candidate) {
                        current = candidate;
                    } else {
                        found = false;
                        break;
                    }
                }
            }
            if found {
                return Ok(Ty::class(current));
            }
        }

        Err(LowerError::UnknownType {
            name: name.to_string(),
            line,
        })
    }

    fn has_generic_enclosing_type(&self, owner: &str) -> bool {
        let mut owner = owner;
        loop {
            if !self.catalog.class_type_parameters(owner).is_empty() { return true; }
            if self.member_type_flags(&Ty::class(owner)) & crate::classfile::ACC_STATIC != 0 { return false; }
            let Some((outer, _)) = owner.rsplit_once('$') else { return false; };
            owner = outer;
        }
    }

    fn has_nonstatic_chain_to(&self, member: &str, ancestor: &str) -> bool {
        let mut cur = member;
        while let Some((outer, _)) = cur.rsplit_once('$') {
            if outer == ancestor || self.catalog.is_subtype(ancestor, outer) {
                return true;
            }
            if self.member_type_flags(&Ty::class(outer)) & crate::classfile::ACC_STATIC != 0 {
                return false;
            }
            cur = outer;
        }
        false
    }

    fn check_static_nested_type(&self, name: &str, line: u16) -> LowerResult<()> {
        let Some(mut owner) = self.current_class.as_deref() else { return Ok(()); };
        let mut static_only = false;
        loop {
            if let Some(member) = self.catalog.member_type(owner, name) {
                // Resolve.findType rejects a nonstatic member of a generic
                // enclosing type after lookup crosses a static class boundary,
                // unless an intermediate static qualifier shields it (e.g. G.M).
                if static_only && self.has_generic_enclosing_type(owner)
                    && self.member_type_flags(&Ty::class(&member)) & crate::classfile::ACC_STATIC == 0
                    && self.has_nonstatic_chain_to(&member, owner)
                    && member.rsplit_once('$').is_some_and(|(outer, _)| self.has_generic_enclosing_type(outer)) {
                    return Err(LowerError::Semantic {
                        message: format!("non-static member type {name} cannot be referenced from a static context"),
                        line, range: None,
                    });
                }
                return Ok(());
            }
            static_only |= self.member_type_flags(&Ty::class(owner)) & crate::classfile::ACC_STATIC != 0;
            let Some((outer, _)) = owner.rsplit_once('$') else { return Ok(()); };
            owner = outer;
        }
    }

    fn resolve_type_variable_member(&self, name: &str, tail: &str, bounds: &[Ty], line: u16) -> LowerResult<Ty> {
        fn collect(resolver: &TypeResolver, bounds: &[Ty], simple: &str,
            active: &mut HashSet<crate::ty::TypeVariableId>, result: &mut Vec<String>) {
            for bound in bounds {
                match bound {
                    Ty::TypeVar(variable, bounds) if active.insert(*variable) => {
                        let bounds = if bounds.is_empty() {
                            resolver.type_variable_bounds.get(variable).map(Vec::as_slice).unwrap_or(bounds)
                        } else { bounds };
                        collect(resolver, bounds, simple, active, result);
                        active.remove(variable);
                    }
                    Ty::Intersection(bounds) => collect(resolver, bounds, simple, active, result),
                    Ty::Class(_) | Ty::Applied(..) => {
                        for candidate in resolver.catalog.member_type_candidates(&bound.internal_name(), simple) {
                            if !result.contains(&candidate) { result.push(candidate); }
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut segments = tail.split('.');
        let simple = segments.next().unwrap();
        let mut declarations = Vec::new();
        collect(self, bounds, simple, &mut HashSet::new(), &mut declarations);
        let from_package = self.current_class_name().unwrap_or("").rsplit_once('/').map(|(package, _)| package);
        let candidates = declarations.iter().filter(|candidate| {
            let flags = self.catalog.inner_class(candidate).map(|info| info.access_flags)
                .unwrap_or_else(|| self.catalog.class_access_flags(candidate));
            flags & crate::classfile::ACC_PRIVATE == 0
                && (flags & (crate::classfile::ACC_PUBLIC | crate::classfile::ACC_PROTECTED) != 0
                    || candidate.rsplit_once('/').map(|(package, _)| package) == from_package)
        }).cloned().collect::<Vec<_>>();
        if candidates.is_empty() && !declarations.is_empty() {
            return Err(LowerError::Semantic {message: format!("member type {simple} is not inherited by the type variable"),line,range: None});
        }
        let unique = |mut candidates: Vec<String>, simple: &str| -> LowerResult<String> {
            if candidates.len() > 1 {
                return Err(LowerError::Semantic {message: format!("reference to {simple} is ambiguous: {}", candidates.join(", ")),line,range: None});
            }
            candidates.pop().ok_or_else(|| LowerError::UnknownType {name: name.to_owned(),line})
        };
        let mut owner = unique(candidates, simple)?;
        for next in segments { owner = unique(self.catalog.member_type_candidates(&owner, next), next)?; }
        Ok(Ty::class(owner))
    }

    fn scoped_class(&self, name: &str) -> Option<String> {
        if let Some((head, _)) = name.split_once('.')
            && self.visible_type_variable(head, false) { return None; }
        self.scoped_type(name).map(|candidate| candidate.internal_name)
    }

    fn scoped_type(&self, name: &str) -> Option<ScopedType> {
        let current = self.current_class.as_deref()?;
        let local = self.local_types.get(name);
        let local_owner = local.and_then(|name| name.rsplit_once('$').map(|(owner, _)| owner));
        let mut owner = current;
        loop {
            if Some(owner) == local_owner { return local.map(|name| ScopedType {
                internal_name: name.clone(), scope_owner: owner.to_owned(), local: true, declared: true,
            }); }
            if !(self.class_header && owner == current)
                && let Some(candidate) = self.catalog.member_type(owner, name) {
                let declaration_owner = self.catalog.inner_class(&candidate).and_then(|info| info.outer_name)
                    .or_else(|| candidate.rsplit_once('$').map(|(outer, _)| outer.to_owned()));
                let declared = declaration_owner.as_deref() == Some(owner);
                return Some(ScopedType { internal_name: candidate, scope_owner: owner.to_owned(), local: false, declared });
            }
            if let Some((outer, _)) = owner.rsplit_once('$') {
                owner = outer;
            } else {
                break;
            }
        }
        local.map(|name| ScopedType {
            internal_name: name.clone(), scope_owner: local_owner.unwrap_or(current).to_owned(), local: true, declared: true,
        })
    }
}

pub(super) fn lower_type(node: &JavaSyntaxNode, resolver: &TypeResolver) -> LowerResult<Ty> {
    lower_type_with_vars(node, &HashSet::new(), resolver)
}

pub(super) fn validate_type_access(
    node: &JavaSyntaxNode,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
) -> LowerResult<()> {
    if node.kind() == JavaSyntaxKind::Annotation { return Ok(()); }
    if node.kind() == JavaSyntaxKind::ClassType
        && let Some(name) = type_name_text(node)
        && let Some(from) = resolver.current_class_name()
    {
        let line = non_annotation_tokens(node).iter()
            .find(|token| token.kind() == JavaSyntaxKind::Ident)
            .map(token_source_line).unwrap_or(1);
        // Check source qualifiers as well as the final member type. A public
        // inherited type can be named through an accessible subclass even
        // when its declaring class cannot be named from this package.
        for end in name.match_indices('.').map(|(index, _)| index).chain([name.len()]) {
            if let Ok(ty) = resolver.resolve_type_name(&name[..end], line, type_vars)
                && !matches!(ty, Ty::TypeVar(..))
                && !resolver.catalog.type_accessible_from(&ty, from)
            {
                return Err(LowerError::Semantic {
                    message: format!("type {} is not accessible", &name[..end]),
                    line, range: Some(node.text_range()),
                });
            }
        }
    }
    for child in node.children() { validate_type_access(&child, type_vars, resolver)?; }
    Ok(())
}

pub(super) fn lower_type_with_vars(
    node: &JavaSyntaxNode,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
) -> LowerResult<Ty> {
    if node
        .descendants()
        .any(|n| n.kind() == JavaSyntaxKind::TypeArgList)
    {
        let vars = type_vars
            .iter()
            .chain(resolver.type_vars.keys())
            .map(ToString::to_string)
            .collect();
        let signature = crate::hir::lowering::signature::type_signature(node, &vars, resolver)?;
        let parsed =
            crate::ty::generic::type_signature(&signature).ok_or(LowerError::MissingType)?;
        let parsed = crate::ty::generic::with_variable_scope(&parsed, &resolver.type_variable_ids);
        let ty = hydrate_type_var_bounds(parsed, &resolver.type_variable_bounds);
        return Ok(if type_name_text(node).is_some_and(|name| !name.contains('.')) { resolver.with_lexical_enclosing(ty) } else { ty });
    }
    let mut base = lower_base_type(node, type_vars, resolver)?;
    for _ in 0..array_dimensions(node) {
        base = Ty::Array(Box::new(base));
    }
    Ok(if type_name_text(node).is_some_and(|name| !name.contains('.')) { resolver.with_lexical_enclosing(base) } else { base })
}

pub(super) fn is_var_type(node: &JavaSyntaxNode) -> bool {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .any(|token| token.kind() == JavaSyntaxKind::VarKw)
}

pub(super) fn class_type_from_name(
    name: &str,
    line: u16,
    resolver: &TypeResolver,
) -> LowerResult<Ty> {
    resolver.resolve_type_name(name, line, &HashSet::new())
}

fn lower_base_type(
    node: &JavaSyntaxNode,
    type_vars: &HashSet<Ustr>,
    resolver: &TypeResolver,
) -> LowerResult<Ty> {
    let tokens = non_annotation_tokens(node);
    let Some(token) = tokens.iter().find(|t| is_type_token(t)) else {
        return Err(LowerError::MissingType);
    };

    let ty = match token.kind() {
        JavaSyntaxKind::VoidKw => Ty::Void,
        JavaSyntaxKind::BooleanKw => Ty::Boolean,
        JavaSyntaxKind::ByteKw => Ty::Byte,
        JavaSyntaxKind::CharKw => Ty::Char,
        JavaSyntaxKind::ShortKw => Ty::Short,
        JavaSyntaxKind::IntKw => Ty::Int,
        JavaSyntaxKind::LongKw => Ty::Long,
        JavaSyntaxKind::FloatKw => Ty::Float,
        JavaSyntaxKind::DoubleKw => Ty::Double,
        JavaSyntaxKind::Ident => {
            let line = token_source_line(&token);
            let name = type_name_text(node).unwrap_or_else(|| token.text().to_string());
            resolver.resolve_type_name(&name, line, type_vars)?
        }
        JavaSyntaxKind::VarKw => return Err(LowerError::MissingType),
        _ => return Err(LowerError::MissingType),
    };
    Ok(ty)
}

fn is_type_token(token: &JavaSyntaxToken) -> bool {
    matches!(
        token.kind(),
        JavaSyntaxKind::VoidKw
            | JavaSyntaxKind::BooleanKw
            | JavaSyntaxKind::ByteKw
            | JavaSyntaxKind::CharKw
            | JavaSyntaxKind::ShortKw
            | JavaSyntaxKind::IntKw
            | JavaSyntaxKind::LongKw
            | JavaSyntaxKind::FloatKw
            | JavaSyntaxKind::DoubleKw
            | JavaSyntaxKind::Ident
            | JavaSyntaxKind::VarKw
    )
}

fn array_dimensions(node: &JavaSyntaxNode) -> usize {
    node.children_with_tokens()
        .filter_map(|element| element.into_token())
        .filter(|token| token.kind() == JavaSyntaxKind::LBrack)
        .count()
}

pub(super) fn non_annotation_tokens(node: &JavaSyntaxNode) -> Vec<JavaSyntaxToken> {
    fn visit(node: &JavaSyntaxNode, out: &mut Vec<JavaSyntaxToken>) {
        for child in node.children_with_tokens() {
            match child {
                rowan::NodeOrToken::Token(token) => out.push(token),
                rowan::NodeOrToken::Node(sub) => {
                    if sub.kind() != JavaSyntaxKind::Annotation {
                        visit(&sub, out);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    visit(node, &mut out);
    out
}

fn hydrate_type_var_bounds(ty: Ty, env: &HashMap<crate::ty::TypeVariableId, Vec<Ty>>) -> Ty {
    crate::ty::generic::hydrate(&ty, env)
}

fn type_name_text(node: &JavaSyntaxNode) -> Option<String> {
    let mut text = String::new();
    let mut has_ident = false;
    let mut angle_depth = 0usize;

    for token in non_annotation_tokens(node) {
        if angle_depth > 0 {
            match token.kind() {
                JavaSyntaxKind::Lt => angle_depth += 1,
                JavaSyntaxKind::Gt => angle_depth -= 1,
                JavaSyntaxKind::GtGt => angle_depth = angle_depth.saturating_sub(2),
                JavaSyntaxKind::GtGtGt => angle_depth = angle_depth.saturating_sub(3),
                _ => {}
            }
            continue;
        }
        match token.kind() {
            JavaSyntaxKind::Ident => {
                text.push_str(token.text());
                has_ident = true;
            }
            JavaSyntaxKind::Dot if has_ident => text.push('.'),
            JavaSyntaxKind::Lt => angle_depth += 1,
            JavaSyntaxKind::LBrack => break,
            JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment => {}
            _ if has_ident => break,
            _ => {}
        }
    }

    has_ident.then_some(text)
}
