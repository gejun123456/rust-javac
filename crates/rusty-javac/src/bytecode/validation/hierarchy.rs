use super::ValidateResult;
use crate::bytecode::error::BytecodeError;
use crate::call_resolver::{ClassCatalog, MethodRef};
use crate::classfile::{
    ACC_ABSTRACT, ACC_BRIDGE, ACC_ENUM, ACC_FINAL, ACC_PRIVATE, ACC_PROTECTED, ACC_PUBLIC,
    ACC_STATIC, ACC_SYNTHETIC,
};
use crate::hir::*;
use crate::ty::Ty;
use std::collections::HashMap;

pub(super) fn validate_hierarchy(
    type_decl: &TypeDecl,
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    let owner = type_decl.name.as_str();
    if let Some(missing) = catalog.missing_hierarchy_class(owner) {
        return Err(BytecodeError::new(format!("cannot access {}: class file not found", missing.replace('/', "."))).with_code("B0106"));
    }
    validate_inheritance_cycles(owner, catalog)?;
    if type_decl.access_flags & crate::classfile::ACC_SYNCHRONIZED != 0 {
        return Err(BytecodeError::new("modifier synchronized not allowed on a class").with_code("B0106"));
    }
    let ancestors = catalog.lookup_order(owner);
    let mut field_names = std::collections::HashSet::new();
    for field in &type_decl.fields {
        if !field_names.insert(field.name) {
            return Err(
                BytecodeError::new(format!("field {} is already defined", field.name))
                    .with_code("B0106"),
            );
        }
        if field.access_flags & ACC_SYNTHETIC == 0
            && ancestors.iter().any(|ancestor| {
                ancestor.as_str() != owner
                    && catalog
                        .declared_field(ancestor.as_str(), field.name.as_str())
                        .is_some_and(|inherited| {
                            inherited.access_flags & ACC_SYNTHETIC != 0
                                && inherited.descriptor == field.ty.descriptor()
                        })
            })
        {
            return Err(
                BytecodeError::new(format!("synthetic name conflict: {}", field.name))
                    .with_code("B0106"),
            );
        }
    }
    if type_decl.access_flags & (ACC_ABSTRACT | ACC_FINAL) == (ACC_ABSTRACT | ACC_FINAL) {
        return Err(
            BytecodeError::new("illegal combination of modifiers: abstract and final")
                .with_code("B0106"),
        );
    }
    let mut enclosing = owner;
    let mut generic_context = !type_decl.type_params.is_empty();
    while !generic_context {
        let Some((outer, _)) = enclosing.rsplit_once('$') else {
            break;
        };
        let flags = catalog
            .inner_class(enclosing)
            .map(|info| info.access_flags)
            .unwrap_or_else(|| catalog.class_access_flags(enclosing));
        if flags & ACC_STATIC != 0 {
            break;
        }
        generic_context = !catalog.class_type_parameters(outer).is_empty();
        enclosing = outer;
    }
    if generic_context && catalog.is_subtype(owner, "java/lang/Throwable") {
        return Err(
            BytecodeError::new("a generic class may not extend java.lang.Throwable")
                .with_code("B0106"),
        );
    }
    if let Some(super_ty) = &type_decl.super_class {
        if matches!(super_ty, Ty::TypeVar(..)) || catalog.is_interface(&super_ty.internal_name()) {
            return Err(BytecodeError::new("class expected in extends clause").with_code("B0106"));
        }
        if matches!(super_ty.erasure(), Ty::Array(_)) {
            return Err(
                BytecodeError::new(format!("cannot inherit from array type {super_ty}"))
                    .with_code("B0106"),
            );
        }
        let super_name = super_ty.internal_name();
        if super_name == "java/lang/Enum" && type_decl.kind != TypeDeclKind::Enum {
            return Err(
                BytecodeError::new("classes cannot directly extend java.lang.Enum")
                    .with_code("B0106"),
            );
        }
        let super_flags = catalog.class_access_flags(&super_name);
        let enum_body = type_decl
            .anonymous
            .as_ref()
            .is_some_and(|info| info.local_name.is_none());
        if super_flags & ACC_ENUM != 0 && !enum_body {
            return Err(BytecodeError::new("classes cannot extend an enum type").with_code("B0106"));
        }
        if super_flags & ACC_FINAL != 0 && !(super_flags & ACC_ENUM != 0 && enum_body) {
            return Err(BytecodeError::new(format!(
                "cannot inherit from final {}",
                super_name.replace('/', ".")
            ))
            .with_code("B0106"));
        }
    }
    let mut seen_interfaces = std::collections::HashSet::new();
    for iface in &type_decl.interfaces {
        let name = iface.internal_name();
        if matches!(iface, Ty::TypeVar(..)) || !catalog.is_interface(&name) {
            return Err(
                BytecodeError::new(format!("interface expected here: {iface}")).with_code("B0106"),
            );
        }
        if !seen_interfaces.insert(name.clone()) {
            return Err(BytecodeError::new(format!(
                "repeated interface {}",
                name.replace('/', ".")
            ))
            .with_code("B0106"));
        }
    }
    validate_type_param_cycles(&type_decl.type_params)?;
    validate_bound_kinds(&type_decl.type_params, catalog)?;
    for method in &type_decl.methods {
        validate_type_param_cycles(&method.signature.type_params)?;
        validate_bound_kinds(&method.signature.type_params, catalog)?;
    }
    if matches!(type_decl.kind, TypeDeclKind::Enum)
        && type_decl
            .methods
            .iter()
            .any(|m| m.access_flags & ACC_ABSTRACT != 0)
        && !type_decl
            .fields
            .iter()
            .any(|f| f.access_flags & ACC_ENUM != 0)
    {
        return Err(BytecodeError::new(format!(
            "enum {} has abstract method and no enum constants",
            owner.replace('/', ".")
        ))
        .with_code("B0106"));
    }
    validate_inherited_type_arguments(type_decl, catalog)?;
    validate_overrides(type_decl, owner, &ancestors, catalog)?;
    validate_name_clashes(type_decl, owner, &ancestors, catalog)?;
    validate_specialized_inherited_methods(type_decl, &ancestors, catalog)?;
    validate_interface_defaults(type_decl, owner, &ancestors, catalog)?;
    validate_abstract_implementations(type_decl, owner, &ancestors, catalog)?;
    validate_sealing(type_decl, catalog)?;
    Ok(())
}

fn validate_inheritance_cycles(owner: &str, catalog: &ClassCatalog) -> ValidateResult<()> {
    let mut active = std::collections::HashSet::new();
    let mut complete = std::collections::HashSet::new();
    let mut work = vec![(owner.to_owned(), false)];
    while let Some((current, finish)) = work.pop() {
        if finish {
            active.remove(&current);
            complete.insert(current);
            continue;
        }
        if complete.contains(&current) { continue; }
        if !active.insert(current.clone()) {
            return Err(BytecodeError::new(format!("cyclic inheritance involving {}", current.replace('/', "."))).with_code("B0106"));
        }
        let mut dependencies = catalog.direct_parents(&current).into_iter()
            .map(|parent| parent.to_string()).collect::<Vec<_>>();
        dependencies.extend(catalog.header_dependencies(&current));
        // A member declaration also depends on completing its enclosing type.
        // This detects A extends A.Inner even when Inner does not extend A.
        if let Some(outer) = catalog.inner_class(&current).and_then(|info| info.outer_name) {
            dependencies.push(outer);
        } else if let Some(outer) = catalog.enclosing_instance(&current) {
            dependencies.push(outer.internal_name());
        }
        work.push((current, true));
        for dependency in dependencies {
            if !complete.contains(&dependency) { work.push((dependency, false)); }
        }
    }
    Ok(())
}

fn validate_inherited_type_arguments(
    decl: &TypeDecl,
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    validate_shared_type_arguments([decl.declared_ty_in(catalog)], catalog)
}

fn validate_shared_type_arguments(
    roots: impl IntoIterator<Item = Ty>,
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    let mut seen = HashMap::<String, Ty>::new();
    let mut variables = std::collections::HashSet::new();
    let mut queue = roots.into_iter().collect::<std::collections::VecDeque<_>>();
    while let Some(ty) = queue.pop_front() {
        if let Ty::TypeVar(name, bounds) = &ty {
            if variables.insert(*name) {
                queue.extend(bounds.iter().cloned());
            }
            continue;
        }
        if let Ty::Intersection(bounds) = ty {
            queue.extend(bounds);
            continue;
        }
        let owner = ty.internal_name();
        if let Some(previous) = seen.get(&owner) {
            // Type-variable bounds may be hydrated at different times; their
            // source names, rather than duplicated bound trees, identify them.
            if format!("{previous}") != format!("{ty}") {
                return Err(BytecodeError::new(format!(
                    "cannot inherit {owner} with different type arguments: {previous} and {ty}"
                ))
                .with_code("B0106"));
            }
            continue;
        }
        seen.insert(owner, ty.clone());
        queue.extend(catalog.instantiated_parent_types(&ty));
    }
    Ok(())
}

fn validate_bound_kinds(
    params: &[crate::ty::TypeParam],
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    for parameter in params {
        for (index, bound) in parameter.bounds.iter().enumerate() {
            if bound.is_primitive()
                || matches!(bound, Ty::Array(_))
                || (index > 0 && !catalog.is_interface(&bound.internal_name()))
            {
                return Err(BytecodeError::new(format!(
                    "interface expected in type parameter bound: {bound}"
                ))
                .with_code("B0106"));
            }
        }
        validate_shared_type_arguments(parameter.bounds.iter().cloned(), catalog)?;
        validate_bound_methods(&parameter.bounds, catalog)?;
    }
    Ok(())
}

fn validate_bound_methods(bounds: &[Ty], catalog: &ClassCatalog) -> ValidateResult<()> {
    if bounds.len() < 2 {
        return Ok(());
    }
    let mut groups: HashMap<(String, String), Vec<(MethodRef, Vec<crate::ty::TypeParam>)>> =
        HashMap::new();
    for (index, bound) in bounds.iter().enumerate() {
        let captured = catalog.capture_type(bound.clone(), usize::MAX - 2,
            crate::hir::ExprId::from_raw(la_arena::RawIdx::from_u32(index as u32)));
        let bound = &captured;
        for owner in catalog.lookup_order(&bound.internal_name()) {
            for method in catalog.declared_methods(owner.as_str()) {
                if method.name.starts_with('<')
                    || method.access_flags & (ACC_STATIC | ACC_PRIVATE | ACC_BRIDGE | ACC_SYNTHETIC)
                        != 0
                {
                    continue;
                }
                let parameters = catalog.function_type_parameters(bound, &method);
                let mut method = catalog.inherited_method_type(method, bound);
                if matches!(bound, Ty::Class(_))
                    && !catalog
                        .class_type_parameters(&bound.internal_name())
                        .is_empty()
                {
                    // A raw supertype contributes erased member types rather
                    // than unrelated declaration variables from each ancestor.
                    method.params = method.params.iter().map(Ty::erasure).collect();
                    method.return_ty = method.return_ty.erasure();
                }
                let key = (method.name.clone(), erased_params_desc(&method.params));
                let previous = groups.entry(key).or_default();
                for (other, other_parameters) in previous.iter() {
                    if method.owner == other.owner && method.descriptor == other.descriptor {
                        continue;
                    }
                    let normalize = |params: &[crate::ty::TypeParam]| {
                        params
                            .iter()
                            .enumerate()
                            .map(|(i, p)| {
                                (
                                    p.id,
                                    Ty::TypeVar(
                                        ustr::Ustr::from(&format!("$boundMethod{i}")).into(),
                                        vec![],
                                    ),
                                )
                            })
                            .collect::<HashMap<_, _>>()
                    };
                    let left = normalize(&parameters);
                    let right = normalize(other_parameters);
                    let conflicting_parameters = !parameters.is_empty()
                        && !other_parameters.is_empty()
                        && (parameters.len() != other_parameters.len()
                            || parameters.iter().zip(other_parameters).any(|(a, b)| {
                                let normalize_bounds =
                                    |bounds: &[Ty], bindings: &HashMap<crate::ty::TypeVariableId, Ty>| {
                                        if bounds.is_empty() {
                                            vec![Ty::object()]
                                        } else {
                                            bounds
                                                .iter()
                                                .map(|b| {
                                                    crate::ty::generic::substitute(b, bindings)
                                                })
                                                .collect()
                                        }
                                    };
                                let a = normalize_bounds(&a.bounds, &left);
                                let b = normalize_bounds(&b.bounds, &right);
                                a.len() != b.len() || !a.iter().all(|a| b.contains(a))
                            }));
                    let a = crate::ty::generic::substitute(&method.return_ty, &left);
                    let b = crate::ty::generic::substitute(&other.return_ty, &right);
                    let compatible = |a: &Ty, b: &Ty| {
                        a == b
                            || (!a.is_primitive()
                                && !b.is_primitive()
                                && catalog.is_reference_assignable(a, b)
                                && catalog.generic_arguments_assignable(a, b, false))
                    };
                    if conflicting_parameters || !(compatible(&a, &b) || compatible(&b, &a)) {
                        return Err(BytecodeError::new(format!(
                            "incompatible inherited methods in intersection bound: {}",
                            method.name
                        ))
                        .with_code("B0106"));
                    }
                }
                previous.push((method, parameters));
            }
        }
    }
    Ok(())
}

fn validate_abstract_implementations(
    decl: &TypeDecl,
    owner: &str,
    ancestors: &[ustr::Ustr],
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    if matches!(
        decl.kind,
        TypeDeclKind::Interface | TypeDeclKind::Annotation | TypeDeclKind::Enum
    ) || decl.access_flags & ACC_ABSTRACT != 0
    {
        return Ok(());
    }
    let owner_ty = decl.declared_ty_in(catalog);
    // Package access can prevent a method from being inherited without
    // discharging an abstract superclass's implementation requirement. Follow
    // actual overrides so an unrelated same-named method in another package
    // does not turn such a subclass into a concrete class.
    for ancestor in ancestors {
        for required in catalog.declared_methods_arc(ancestor.as_str()).iter() {
            if required.is_interface || required.access_flags & ACC_ABSTRACT == 0
                || is_method_inherited_by(catalog, owner, &required.owner, required.access_flags)
            { continue; }
            let mut chain = Vec::new();
            let mut current = owner.to_owned();
            while current != required.owner {
                chain.push(current.clone());
                let Some(parent) = catalog.super_class_of(&current) else { break; };
                current = parent.to_string();
            }
            if current != required.owner { continue; }
            let mut parameter_names = catalog.method_type_param_names(required);
            let mut active = catalog.inherited_method_type(required.clone(), &owner_ty);
            for descendant in chain.into_iter().rev() {
                if active.access_flags & (ACC_PUBLIC | ACC_PROTECTED) == 0
                    && package_name(&descendant) != package_name(&active.owner)
                { continue; }
                let Some(candidates) = catalog.methods_on_owner_arc(&descendant, &active.name) else {
                    continue;
                };
                for candidate in candidates.iter() {
                    if candidate.access_flags & (ACC_STATIC | ACC_PRIVATE | ACC_BRIDGE | ACC_SYNTHETIC) != 0
                    { continue; }
                    let names = catalog.method_type_param_names(candidate);
                    let candidate = catalog.inherited_method_type(candidate.clone(), &owner_ty);
                    if is_subsignature(&candidate.params, &names, &active.params, &parameter_names, catalog, &owner_ty) {
                        active = candidate; parameter_names = names; break;
                    }
                }
            }
            if active.access_flags & ACC_ABSTRACT != 0 {
                return Err(BytecodeError::new(format!(
                    "{} is not abstract and does not override abstract method {}",
                    owner.replace('/', "."), active.name
                )).with_code("B0106"));
            }
        }
    }
    let mut groups: HashMap<(String, String), Vec<MethodRef>> = HashMap::new();
    for ancestor in ancestors {
        for method in catalog.declared_methods_arc(ancestor.as_str()).iter() {
            let method = method.clone();
            if method.name.starts_with('<')
                || method.access_flags & (ACC_STATIC | ACC_PRIVATE | ACC_BRIDGE | ACC_SYNTHETIC)
                    != 0
                || (ancestor.as_str() != owner
                    && !is_method_inherited_by(
                        catalog,
                        owner,
                        ancestor.as_str(),
                        method.access_flags,
                    ))
            {
                continue;
            }
            let instantiated = catalog.inherited_method_type(method, &owner_ty);
            let key = (
                instantiated.name.clone(),
                erased_params_desc(&instantiated.params),
            );
            groups.entry(key).or_default().push(instantiated);
        }
    }
    for ((name, _), methods) in groups {
        if !methods.iter().any(|m| m.access_flags & ACC_ABSTRACT != 0) {
            continue;
        }
        // The nearest class declaration wins over interface defaults, including
        // when that class deliberately re-abstracts the inherited method.
        let class_method = methods.iter().find(|m| !m.is_interface);
        let implemented = if let Some(method) = class_method {
            methods.iter().filter(|m| m.owner == method.owner).any(|m| {
                m.access_flags & ACC_ABSTRACT == 0
                    && (m.access_flags & ACC_PUBLIC != 0 || !methods.iter().any(|m| m.is_interface))
                    && methods.iter().filter(|required| required.access_flags & ACC_ABSTRACT != 0).all(|required| {
                        is_subsignature(&m.params, &catalog.method_type_param_names(m),
                            &required.params, &catalog.method_type_param_names(required), catalog, &owner_ty)
                    })
            })
        } else {
            methods
                .iter()
                .filter(|candidate| {
                    !methods.iter().any(|other| {
                        other.owner != candidate.owner
                            && catalog.is_subtype(&other.owner, &candidate.owner)
                    })
                })
                .any(|m| m.access_flags & ACC_ABSTRACT == 0)
        };
        // A raw subclass also inherits bridges supplied by its generic parent.
        // Those source bridges are generated later, so compare the parent's
        // declaration variables rather than requiring its erased method here.
        let inherited_bridge = !implemented
            && methods.iter().filter(|m| m.is_interface).any(|required| {
                // The group holds the raw receiver view. A parent bridge is
                // proved against the original generic interface declaration.
                let Some(required) = catalog.declared_methods(&required.owner).into_iter()
                    .find(|declaration| declaration.name == required.name
                        && declaration.descriptor == required.descriptor) else { return false; };
                ancestors
                    .iter()
                    .filter(|ancestor| ancestor.as_str() != owner)
                    .any(|ancestor| {
                        catalog
                            .declared_methods(ancestor.as_str())
                            .iter()
                            .any(|candidate| {
                                if candidate.is_interface
                                    || candidate.name != required.name
                                    || candidate.access_flags & (ACC_STATIC | ACC_ABSTRACT) != 0
                                    || candidate.access_flags & ACC_PUBLIC == 0
                                    || !catalog.is_subtype(&candidate.owner, &required.owner)
                                {
                                    return false;
                                }
                                let expected = catalog.inherited_method_type(
                                    required.clone(),
                                    &catalog.symbolic_type(&candidate.owner),
                                );
                                candidate.params.len() == expected.params.len()
                                    && candidate.params.iter().zip(&expected.params).all(
                                        |(a, b)| match (a, b) {
                                            (Ty::TypeVar(a, _), Ty::TypeVar(b, _)) => a == b,
                                            _ => a.erasure() == b.erasure(),
                                        },
                                    )
                            })
                    })
            });
        if !implemented && !inherited_bridge {
            return Err(BytecodeError::new(format!(
                "{} is not abstract and does not override abstract method {name}",
                owner.replace('/', ".")
            ))
            .with_code("B0106"));
        }
    }
    Ok(())
}

pub(super) fn is_unchecked_exception(catalog: &ClassCatalog, ty: &Ty) -> bool {
    if let Ty::TypeVar(_, bounds) = ty {
        if bounds.is_empty() {
            return false;
        }
        return bounds
            .iter()
            .any(|bound| is_unchecked_exception(catalog, bound));
    }
    let name = ty.internal_name();
    catalog.is_subtype(&name, "java/lang/RuntimeException")
        || catalog.is_subtype(&name, "java/lang/Error")
}

pub(super) fn erased_params_desc(params: &[Ty]) -> String {
    params.iter().map(|p| p.erasure().descriptor()).collect()
}

fn validate_type_param_cycles(type_params: &[crate::ty::TypeParam]) -> ValidateResult<()> {
    if type_params.is_empty() {
        return Ok(());
    }
    let edges: HashMap<crate::ty::TypeVariableId, Vec<crate::ty::TypeVariableId>> = type_params
        .iter()
        .map(|tp| {
            let deps = tp
                .bounds
                .iter()
                .filter_map(|b| match b {
                    Ty::TypeVar(name, _) => Some(*name),
                    _ => None,
                })
                .collect();
            (tp.id, deps)
        })
        .collect();
    let mut state: HashMap<crate::ty::TypeVariableId, u8> = HashMap::new();
    for tp in type_params {
        if dfs_type_param_cycle(tp.id, &edges, &mut state) {
            return Err(
                BytecodeError::new(format!("cyclic inheritance involving {}", tp.id))
                    .with_code("B0106"),
            );
        }
    }
    Ok(())
}

fn dfs_type_param_cycle(
    node: crate::ty::TypeVariableId,
    edges: &HashMap<crate::ty::TypeVariableId, Vec<crate::ty::TypeVariableId>>,
    state: &mut HashMap<crate::ty::TypeVariableId, u8>,
) -> bool {
    match state.get(&node).copied() {
        Some(1) => return true,
        Some(2) => return false,
        _ => {}
    }
    state.insert(node, 1);
    if let Some(deps) = edges.get(&node) {
        for &next in deps {
            if edges.contains_key(&next) && dfs_type_param_cycle(next, edges, state) {
                return true;
            }
        }
    }
    state.insert(node, 2);
    false
}

fn validate_overrides(
    type_decl: &TypeDecl,
    owner: &str,
    ancestors: &[ustr::Ustr],
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    for method in &type_decl.methods {
        if method.name == "<init>"
            || method.name == "<clinit>"
            || method.access_flags & (ACC_SYNTHETIC | ACC_BRIDGE) != 0
        {
            continue;
        }
        let param_desc = erased_params_desc(&method.signature.params);
        let m_is_static = method.access_flags & ACC_STATIC != 0;
        if method.annotations.iter().any(|annotation| {
            annotation.descriptor == "Ljava/lang/Override;"
        }) || (type_decl.anonymous.as_ref().is_some_and(|info| info.uses_diamond)
            && method.access_flags & ACC_PRIVATE == 0) {
            let type_params: Vec<_> = method.signature.type_params.iter().map(|tp| tp.id).collect();
            let record_accessor = matches!(type_decl.kind, TypeDeclKind::Record)
                && method.signature.params.is_empty()
                && type_decl.record_components.iter().any(|component| component.name == method.name);
            let owner_ty = type_decl.declared_ty_in(catalog);
            let overrides = !m_is_static && (record_accessor || ancestors.iter().map(|name| name.as_str())
                .chain(std::iter::once("java/lang/Object"))
                .filter(|ancestor| *ancestor != owner)
                .any(|ancestor| catalog.methods_on_owner_arc(ancestor, method.name.as_str()).is_some_and(|methods| methods.iter().any(|parent| {
                    parent.access_flags & (ACC_STATIC | ACC_PRIVATE | ACC_BRIDGE | ACC_SYNTHETIC) == 0
                        && is_method_inherited_by(catalog, owner, ancestor, parent.access_flags)
                        && (!matches!(type_decl.kind, TypeDeclKind::Interface)
                            || ancestor != "java/lang/Object" || parent.access_flags & ACC_PUBLIC != 0)
                        && {
                            let instantiated = catalog.inherited_method_type(parent.clone(), &owner_ty);
                            is_subsignature(&method.signature.params, &type_params,
                                &instantiated.params, &catalog.method_type_param_names(parent), catalog, &owner_ty)
                        }
                }))));
            if !overrides {
                return Err(BytecodeError::at_line(
                    format!("method {} does not override or implement a method from a supertype", method.name),
                    method.source_line,
                ).with_code("B0106"));
            }
        }
        for ancestor in ancestors {
            if ancestor.as_str() == owner {
                continue;
            }
            let Some(parent_methods) = catalog.methods_on_owner_arc(ancestor.as_str(), method.name.as_str()) else {
                continue;
            };
            for parent_m in parent_methods.iter() {
                if parent_m.access_flags & ACC_PRIVATE != 0
                    || erased_params_desc(&parent_m.params) != param_desc
                    || (parent_m.access_flags & (ACC_PUBLIC | ACC_PROTECTED) == 0
                        && package_name(owner) != package_name(&parent_m.owner))
                {
                    continue;
                }
                let p_is_static = parent_m.access_flags & ACC_STATIC != 0;
                if p_is_static && !parent_m.is_interface && !m_is_static {
                    return Err(BytecodeError::at_line(
                        format!(
                            "{} cannot override {} in {}; overridden method is static",
                            method.name,
                            method.name,
                            parent_m.owner.replace('/', ".")
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
                if !p_is_static && m_is_static && !parent_m.is_interface {
                    return Err(BytecodeError::at_line(
                        format!(
                            "{} cannot override {} in {}; overriding method is static",
                            method.name,
                            method.name,
                            parent_m.owner.replace('/', ".")
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
                if p_is_static && parent_m.is_interface {
                    continue;
                }
                if parent_m.access_flags & ACC_FINAL != 0 {
                    return Err(BytecodeError::at_line(
                        format!(
                            "{} in {} cannot override {} in {}: overridden method is final",
                            method.name,
                            owner.replace('/', "."),
                            parent_m.name,
                            parent_m.owner.replace('/', ".")
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
                if weaker_access(method.access_flags, parent_m.access_flags) {
                    return Err(BytecodeError::at_line(
                        format!(
                            "{} in {} cannot override {} in {}: attempting to assign weaker access privileges",
                            method.name,
                            owner.replace('/', "."),
                            parent_m.name,
                            parent_m.owner.replace('/', ".")
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
                let owner_ty = type_decl.declared_ty_in(catalog);
                let mut parent_return = catalog.overriding_method_return(
                    &parent_m,
                    &owner_ty,
                    &method.signature.type_params,
                );
                if method.signature.type_params.is_empty()
                    && !catalog
                        .function_type_parameters(&owner_ty, &parent_m)
                        .is_empty()
                {
                    parent_return = parent_return.erasure();
                }
                if !compatible_return(&method.signature.return_type, &parent_return, catalog) {
                    return Err(BytecodeError::at_line(
                        format!(
                            "{} in {} cannot override {} in {}: return type {} is not compatible with {}",
                            method.name,
                            owner.replace('/', "."),
                            parent_m.name,
                            parent_m.owner.replace('/', "."),
                            method.signature.return_type,
                            parent_return
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
                let parent_throws = catalog.overriding_method_throws(
                    &parent_m,
                    &owner_ty,
                    &method.signature.type_params,
                );
                for thrown in &method.throws {
                    if is_unchecked_exception(catalog, thrown) {
                        continue;
                    }
                    if !parent_throws
                        .iter()
                        .any(|allowed| catalog.is_reference_assignable(thrown, allowed))
                    {
                        return Err(BytecodeError::at_line(
                            format!(
                                "{} in {} cannot override {} in {}: overridden method does not throw {thrown}",
                                method.name,
                                owner.replace('/', "."),
                                parent_m.name,
                                parent_m.owner.replace('/', ".")
                            ),
                            method.source_line,
                        )
                        .with_code("B0106"));
                    }
                }
            }
        }
        if matches!(type_decl.kind, TypeDeclKind::Interface) && !m_is_static {
            for obj_m in catalog.declared_methods("java/lang/Object") {
                if method.access_flags & (ACC_ABSTRACT | ACC_PRIVATE) == 0
                    && obj_m.access_flags & ACC_PRIVATE == 0
                    && obj_m.name == method.name.as_str()
                    && erased_params_desc(&obj_m.params) == param_desc
                {
                    return Err(BytecodeError::at_line(
                        format!(
                            "default method {} overrides a member of java.lang.Object",
                            method.name
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
                if obj_m.name != method.name.as_str()
                    || obj_m.access_flags & ACC_PUBLIC == 0
                    || obj_m.access_flags & ACC_STATIC != 0
                    || erased_params_desc(&obj_m.params) != param_desc
                {
                    continue;
                }
                if obj_m.access_flags & ACC_FINAL != 0 {
                    return Err(BytecodeError::at_line(
                        format!(
                            "{} in {} cannot override {} in java.lang.Object: overridden method is final",
                            method.name,
                            owner.replace('/', "."),
                            obj_m.name,
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
                if !compatible_return(&method.signature.return_type, &obj_m.return_ty, catalog) {
                    return Err(BytecodeError::at_line(
                        format!(
                            "{} in {} cannot override {} in java.lang.Object: return type {} is not compatible with {}",
                            method.name,
                            owner.replace('/', "."),
                            obj_m.name,
                            method.signature.return_type,
                            obj_m.return_ty
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
                let parent_throws =
                    catalog.instantiated_method_throws(&obj_m, Some(&Ty::object()), &[]);
                for thrown in &method.throws {
                    if is_unchecked_exception(catalog, thrown) {
                        continue;
                    }
                    if !parent_throws
                        .iter()
                        .any(|allowed| catalog.is_reference_assignable(thrown, allowed))
                    {
                        return Err(BytecodeError::at_line(
                            format!(
                                "{} in {} cannot override {} in java.lang.Object: overridden method does not throw {thrown}",
                                method.name,
                                owner.replace('/', "."),
                                obj_m.name,
                            ),
                            method.source_line,
                        )
                        .with_code("B0106"));
                    }
                }
            }
        }
    }
    if !matches!(type_decl.kind, TypeDeclKind::Interface) {
        let mut covered: std::collections::HashSet<(String, String)> = type_decl
            .methods
            .iter()
            .filter(|m| {
                m.name != "<init>" && m.name != "<clinit>" && m.access_flags & ACC_STATIC == 0
            })
            .map(|m| (m.name.to_string(), erased_params_desc(&m.signature.params)))
            .collect();
        let owner_ty = type_decl.declared_ty_in(catalog);
        let mut super_cur = catalog.super_class_of(owner).map(str::to_owned);
        let mut visited_supers = std::collections::HashSet::new();
        while let Some(sup) = super_cur {
            if !visited_supers.insert(sup.clone()) {
                break;
            }
            let iface_ancestors: Vec<&str> = ancestors
                .iter()
                .map(|a| a.as_str())
                .filter(|a| *a != owner && catalog.is_interface(a))
                .collect();
            if iface_ancestors.is_empty() {
                break;
            }
            for class_m in catalog.declared_methods_arc(&sup).iter() {
                if class_m.name.starts_with('<')
                    || class_m.access_flags
                        & (ACC_PRIVATE | ACC_STATIC | ACC_SYNTHETIC | ACC_BRIDGE)
                        != 0
                    || !is_method_inherited_by(catalog, owner, &sup, class_m.access_flags)
                {
                    continue;
                }
                let p_desc = erased_params_desc(&class_m.params);
                if !covered.insert((class_m.name.to_string(), p_desc.clone())) {
                    continue;
                }
                if class_m.access_flags & ACC_ABSTRACT != 0 {
                    continue;
                }
                let mut class_cached: Option<(MethodRef, Vec<Ty>, Vec<crate::ty::TypeVariableId>)> = None;
                for &anc in &iface_ancestors {
                    let Some(iface_methods) = catalog.methods_on_owner_arc(anc, &class_m.name) else {
                        continue;
                    };
                    for iface_m in iface_methods.iter() {
                        if iface_m.access_flags & (ACC_PRIVATE | ACC_STATIC) != 0
                            || erased_params_desc(&iface_m.params) != p_desc
                        {
                            continue;
                        }
                        let (class_inst, class_throws, class_tps) = class_cached.get_or_insert_with(|| {
                            (
                                catalog.inherited_method_type(class_m.clone(), &owner_ty),
                                catalog.instantiated_method_throws(class_m, Some(&owner_ty), &[]),
                                catalog.method_type_param_names(class_m),
                            )
                        });
                        let iface_inst = catalog.inherited_method_type(iface_m.clone(), &owner_ty);
                        let iface_tps = catalog.method_type_param_names(iface_m);
                        if !is_subsignature(
                            &class_inst.params,
                            class_tps,
                            &iface_inst.params,
                            &iface_tps,
                         catalog, &owner_ty) {
                            continue;
                        }
                        let iface_throws =
                            catalog.instantiated_method_throws(iface_m, Some(&owner_ty), &[]);
                        for thrown in class_throws.iter() {
                            if is_unchecked_exception(catalog, thrown) {
                                continue;
                            }
                            if !iface_throws
                                .iter()
                                .any(|allowed| catalog.is_reference_assignable(thrown, allowed))
                            {
                                return Err(BytecodeError::new(format!(
                                    "{} in {} cannot implement {} in {}: overridden method does not throw {thrown}",
                                    class_m.name,
                                    class_m.owner.replace('/', "."),
                                    iface_m.name,
                                    iface_m.owner.replace('/', ".")
                                ))
                                .with_code("B0106"));
                            }
                        }
                    }
                }
            }
            super_cur = catalog.super_class_of(&sup).map(str::to_owned);
        }
    }
    Ok(())
}

fn canonical_wildcard(ty: Ty) -> Ty {
    match ty {
        Ty::Wildcard(Some(bound)) => {
            let bound = canonical_wildcard(*bound);
            if bound == Ty::object() {
                Ty::Wildcard(None)
            } else {
                Ty::Wildcard(Some(Box::new(bound)))
            }
        }
        Ty::WildcardSuper(bound) => Ty::WildcardSuper(Box::new(canonical_wildcard(*bound))),
        Ty::Applied(name, args) => Ty::Applied(name, args.into_iter().map(canonical_wildcard).collect()),
        Ty::Enclosed(outer, member) => Ty::Enclosed(
            Box::new(canonical_wildcard(*outer)),
            Box::new(canonical_wildcard(*member)),
        ),
        Ty::Array(elem) => Ty::Array(Box::new(canonical_wildcard(*elem))),
        Ty::TypeVar(id, bounds) => Ty::TypeVar(id, bounds.into_iter().map(canonical_wildcard).collect()),
        Ty::Intersection(bounds) => Ty::Intersection(bounds.into_iter().map(canonical_wildcard).collect()),
        other => other,
    }
}

fn normalize_method_params(params: &[Ty], tp_names: &[crate::ty::TypeVariableId]) -> Vec<Ty> {
    if tp_names.is_empty() {
        return params.iter().cloned().map(canonical_wildcard).collect();
    }
    let rename: HashMap<crate::ty::TypeVariableId, Ty> = tp_names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            (
                *name,
                Ty::TypeVar(crate::ty::TypeVariableId::alpha(i as u16, name.source_name()), vec![]),
            )
        })
        .collect();
    params
        .iter()
        .map(|ty| canonical_wildcard(crate::ty::generic::substitute(ty, &rename)))
        .collect()
}

fn is_subsignature(
    sub_params: &[Ty],
    sub_tp_names: &[crate::ty::TypeVariableId],
    sup_params: &[Ty],
    sup_tp_names: &[crate::ty::TypeVariableId],
    catalog: &ClassCatalog,
    receiver: &Ty,
) -> bool {
    let sub_variables = sub_tp_names.iter().filter_map(|id|
        catalog.declaration_variable_bounds_at(*id, receiver).map(|bounds| (*id, bounds))).collect::<Vec<_>>();
    let sup_variables = sup_tp_names.iter().filter_map(|id|
        catalog.declaration_variable_bounds_at(*id, receiver).map(|bounds| (*id, bounds))).collect::<Vec<_>>();
    let sub_tp_names = sub_variables.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let sup_tp_names = sup_variables.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let sub_tp_names = sub_tp_names.as_slice();
    let sup_tp_names = sup_tp_names.as_slice();
    let sub_norm = normalize_method_params(sub_params, sub_tp_names);
    let sup_norm = normalize_method_params(sup_params, sup_tp_names);
    if sub_tp_names.len() == sup_tp_names.len() && sub_norm == sup_norm {
        let normalized_bounds = |variables: &[(crate::ty::TypeVariableId, Vec<Ty>)]| {
            let rename = variables.iter().enumerate().map(|(index, (id, _))| (*id,
                Ty::TypeVar(crate::ty::TypeVariableId::alpha(index as u16, id.source_name()), vec![]))).collect();
            variables.iter().map(|(_, bounds)| {
                if bounds.is_empty() { vec![Ty::object()] } else {
                    bounds.iter().map(|bound| crate::ty::generic::substitute(bound, &rename)).collect()
                }
            }).collect::<Vec<Vec<Ty>>>()
        };
        let left = normalized_bounds(&sub_variables);
        let right = normalized_bounds(&sup_variables);
        return left.iter().zip(&right).all(|(left, right)| left.len() == right.len() && left.iter().all(|bound| right.contains(bound)));
    }
    if sub_tp_names.is_empty() {
        let sup_erased: Vec<Ty> = sup_norm.iter().map(Ty::erasure).collect();
        return sub_norm == sup_erased;
    }
    false
}

fn package_name(internal: &str) -> &str {
    internal.rsplit_once('/').map(|(pkg, _)| pkg).unwrap_or("")
}

fn is_method_inherited_by(catalog: &ClassCatalog, sub: &str, sup: &str, flags: u16) -> bool {
    if catalog.is_interface(sup) && flags & (ACC_PRIVATE | ACC_STATIC) != 0 {
        return false;
    }
    if flags & (ACC_PUBLIC | ACC_PROTECTED) != 0 {
        return true;
    }
    if flags & ACC_PRIVATE != 0 {
        return false;
    }
    if catalog.is_interface(sup) {
        return true;
    }
    let sup_pkg = package_name(sup);
    let mut current = Some(sub.to_string());
    let mut visited = std::collections::HashSet::new();
    while let Some(cls) = current {
        if package_name(&cls) != sup_pkg {
            return false;
        }
        if cls == sup {
            return true;
        }
        if !visited.insert(cls.clone()) {
            return false;
        }
        current = catalog.super_class_of(&cls).map(|s| s.to_string());
    }
    false
}

fn validate_name_clashes(
    type_decl: &TypeDecl,
    owner: &str,
    ancestors: &[ustr::Ustr],
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    let own_methods: Vec<&MethodDecl> = type_decl
        .methods
        .iter()
        .filter(|m| {
            m.name != "<init>"
                && m.name != "<clinit>"
                && m.access_flags & (ACC_SYNTHETIC | ACC_BRIDGE) == 0
        })
        .collect();
    for (i, a) in own_methods.iter().enumerate() {
        let a_desc = erased_params_desc(&a.signature.params);
        for b in &own_methods[i + 1..] {
            let same_generic_signature = !a.signature.type_params.is_empty()
                && a.signature.type_params.len() == b.signature.type_params.len()
                && {
                    let a_names: Vec<_> = a.signature.type_params.iter().map(|p| p.id).collect();
                    let b_names: Vec<_> = b.signature.type_params.iter().map(|p| p.id).collect();
                    normalize_method_params(&a.signature.params, &a_names)
                        == normalize_method_params(&b.signature.params, &b_names)
                        && a.signature.type_params.iter().zip(&b.signature.type_params).all(|(a,b)| {
                            let a = normalize_method_params(&a.bounds, &a_names);
                            let b = normalize_method_params(&b.bounds, &b_names);
                            a.len() == b.len() && a.iter().all(|bound| b.contains(bound))
                        })
                };
            if a.name == b.name && (erased_params_desc(&b.signature.params) == a_desc || same_generic_signature) {
                return Err(BytecodeError::at_line(
                    format!(
                        "name clash: {} in {} is already defined with the same erasure",
                        a.name,
                        owner.replace('/', ".")
                    ),
                    b.source_line,
                )
                .with_code("B0106"));
            }
        }
    }

    let owner_ty = type_decl.declared_ty_in(catalog);
    for method in &own_methods {
        if method.access_flags & ACC_PRIVATE != 0 {
            continue;
        }
        let m_raw_desc = erased_params_desc(&method.signature.params);
        let m_tp_names: Vec<crate::ty::TypeVariableId> = method
            .signature
            .type_params
            .iter()
            .map(|p| p.id)
            .collect();
        let m_is_static = method.access_flags & ACC_STATIC != 0;
        for ancestor in ancestors {
            if ancestor.as_str() == owner {
                continue;
            }
            let Some(parent_methods) = catalog.methods_on_owner_arc(ancestor.as_str(), method.name.as_str()) else {
                continue;
            };
            for parent_m in parent_methods.iter() {
                if parent_m.access_flags & (ACC_PRIVATE | ACC_SYNTHETIC | ACC_BRIDGE) != 0
                    || erased_params_desc(&parent_m.params) != m_raw_desc
                {
                    continue;
                }
                let p_is_static = parent_m.access_flags & ACC_STATIC != 0;
                if m_is_static != p_is_static {
                    continue;
                }
                if !is_method_inherited_by(catalog, owner, ancestor.as_str(), parent_m.access_flags)
                {
                    continue;
                }
                let parent_inst = catalog.inherited_method_type(parent_m.clone(), &owner_ty);
                let parent_tp_names = catalog.method_type_param_names(&parent_m);
                if !is_subsignature(
                    &method.signature.params,
                    &m_tp_names,
                    &parent_inst.params,
                    &parent_tp_names,
                 catalog, &owner_ty) {
                    return Err(BytecodeError::at_line(
                        format!(
                            "name clash: {} in {} and {} in {} have the same erasure, yet neither overrides the other",
                            method.name,
                            owner.replace('/', "."),
                            parent_m.name,
                            parent_m.owner.replace('/', ".")
                        ),
                        method.source_line,
                    )
                    .with_code("B0106"));
                }
            }
        }
    }

    let inherited: Vec<MethodRef> = ancestors
        .iter()
        .filter(|a| a.as_str() != owner)
        .flat_map(|a| catalog.declared_methods(a.as_str()))
        .filter(|m| {
            !m.name.starts_with('<')
                && is_method_inherited_by(catalog, owner, &m.owner, m.access_flags)
                && m.access_flags & (ACC_PRIVATE | ACC_SYNTHETIC | ACC_BRIDGE) == 0
                && !(m.is_interface && m.access_flags & ACC_STATIC != 0)
        })
        .collect();
    for (i, a) in inherited.iter().enumerate() {
        let a_desc = erased_params_desc(&a.params);
        for b in &inherited[i + 1..] {
            if a.owner == b.owner
                || a.name != b.name
                || erased_params_desc(&b.params) != a_desc
                || catalog.is_subtype(&a.owner, &b.owner)
                || catalog.is_subtype(&b.owner, &a.owner)
            {
                continue;
            }
            let a_inst = catalog.inherited_method_type(a.clone(), &owner_ty);
            let b_inst = catalog.inherited_method_type(b.clone(), &owner_ty);
            let a_tps = catalog.method_type_param_names(a);
            let b_tps = catalog.method_type_param_names(b);
            let overridden_by_own = own_methods.iter().any(|own| {
                let own_tps: Vec<crate::ty::TypeVariableId> =
                    own.signature.type_params.iter().map(|p| p.id).collect();
                own.name == a.name.as_str()
                    && (own.access_flags & ACC_STATIC == 0)
                    && (a.access_flags & ACC_STATIC == 0)
                    && (b.access_flags & ACC_STATIC == 0)
                    && erased_params_desc(&own.signature.params) == a_desc
                    && is_subsignature(&own.signature.params, &own_tps, &a_inst.params, &a_tps, catalog, &owner_ty)
                    && is_subsignature(&own.signature.params, &own_tps, &b_inst.params, &b_tps, catalog, &owner_ty)
            });
            if !overridden_by_own
                && !is_subsignature(&a_inst.params, &a_tps, &b_inst.params, &b_tps, catalog, &owner_ty)
                && !is_subsignature(&b_inst.params, &b_tps, &a_inst.params, &a_tps, catalog, &owner_ty)
            {
                return Err(BytecodeError::new(format!(
                    "name clash: {} in {} and {} in {} have the same erasure, yet neither overrides the other",
                    a.name,
                    a.owner.replace('/', "."),
                    b.name,
                    b.owner.replace('/', ".")
                ))
                .with_code("B0106"));
            }
        }
    }
    Ok(())
}

// Specialization can make declarations with different original erasures
// override-equivalent. Check those inherited signatures even in abstract classes.
fn validate_specialized_inherited_methods(
    decl: &TypeDecl,
    ancestors: &[ustr::Ustr],
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    let receiver = decl.declared_ty_in(catalog);
    let owner = decl.name.as_str();
    let mut groups: HashMap<(String, String), Vec<(MethodRef, MethodRef)>> = HashMap::new();
    for ancestor in ancestors.iter().filter(|a| a.as_str() != owner) {
        let has_class_tps = catalog.has_all_class_type_parameters(ancestor.as_str());
        for raw in catalog.declared_methods_arc(ancestor.as_str()).iter() {
            if raw.name.starts_with('<')
                || raw.access_flags & (ACC_PRIVATE | ACC_STATIC | ACC_BRIDGE | ACC_SYNTHETIC) != 0
                || !is_method_inherited_by(catalog, owner, &raw.owner, raw.access_flags)
            {
                continue;
            }
            let method = if has_class_tps {
                catalog.inherited_method_type(raw.clone(), &receiver)
            } else {
                raw.clone()
            };
            groups
                .entry((method.name.clone(), erased_params_desc(&method.params)))
                .or_default()
                .push((raw.clone(), method));
        }
    }
    for ((name, _), methods) in groups {
        for (index, (a_raw, a)) in methods.iter().enumerate() {
            for (b_raw, b) in &methods[index + 1..] {
                if a.owner == b.owner && a.descriptor == b.descriptor {
                    continue;
                }
                let a_params = catalog.method_type_param_names(a_raw);
                let b_params = catalog.method_type_param_names(b_raw);
                if !is_subsignature(&a.params, &a_params, &b.params, &b_params, catalog, &receiver)
                    && !is_subsignature(&b.params, &b_params, &a.params, &a_params, catalog, &receiver)
                {
                    continue;
                }
                let own_override = decl.methods.iter().any(|m| {
                    let parameters = m
                        .signature
                        .type_params
                        .iter()
                        .map(|p| p.id)
                        .collect::<Vec<_>>();
                    m.name.as_str() == name
                        && m.access_flags & (ACC_PRIVATE | ACC_STATIC) == 0
                        && is_subsignature(&m.signature.params, &parameters, &a.params, &a_params, catalog, &receiver)
                        && is_subsignature(&m.signature.params, &parameters, &b.params, &b_params, catalog, &receiver)
                        && compatible_return(&m.signature.return_type, &a.return_ty, catalog)
                        && compatible_return(&m.signature.return_type, &b.return_ty, catalog)
                });
                let inherited_override = methods.iter().any(|(raw, c)| {
                    c.owner != a.owner
                        && c.owner != b.owner
                        && catalog.is_subtype(&c.owner, &a.owner)
                        && catalog.is_subtype(&c.owner, &b.owner)
                        && is_subsignature(
                            &c.params,
                            &catalog.method_type_param_names(raw),
                            &a.params,
                            &a_params,
                         catalog, &receiver)
                        && is_subsignature(
                            &c.params,
                            &catalog.method_type_param_names(raw),
                            &b.params,
                            &b_params,
                         catalog, &receiver)
                        && compatible_return(&c.return_ty, &a.return_ty, catalog)
                        && compatible_return(&c.return_ty, &b.return_ty, catalog)
                });
                if own_override || inherited_override {
                    continue;
                }
                let a_variables = catalog.function_type_parameters(&receiver, a_raw);
                let b_variables = catalog.function_type_parameters(&receiver, b_raw);
                if !a_variables.is_empty() && !b_variables.is_empty() {
                    let normalize = |variables: &[crate::ty::TypeParam]| {
                        let rename = variables
                            .iter()
                            .enumerate()
                            .map(|(i, p)| {
                                (
                                    p.id,
                                    Ty::TypeVar(
                                        crate::ty::TypeVariableId::alpha(i as u16, p.name),
                                        vec![],
                                    ),
                                )
                            })
                            .collect();
                        variables
                            .iter()
                            .map(|p| {
                                if p.bounds.is_empty() {
                                    vec![Ty::object()]
                                } else {
                                    p.bounds
                                        .iter()
                                        .map(|b| crate::ty::generic::substitute(b, &rename))
                                        .collect::<Vec<_>>()
                                }
                            })
                            .collect::<Vec<_>>()
                    };
                    let left = normalize(&a_variables);
                    let right = normalize(&b_variables);
                    if left.len() != right.len()
                        || left
                            .iter()
                            .zip(&right)
                            .any(|(a, b)| a.len() != b.len() || !a.iter().all(|a| b.contains(a)))
                    {
                        return Err(BytecodeError::new(format!("incompatible inherited methods with different type parameter bounds: {name}")).with_code("B0106"));
                    }
                }
                let b_return = catalog.overriding_method_return(b_raw, &receiver, &a_variables);
                if !compatible_return(&a.return_ty, &b_return, catalog)
                    && !compatible_return(&b_return, &a.return_ty, catalog)
                    && !methods.iter().any(|(raw, c)| {
                        let parameters = catalog.method_type_param_names(raw);
                        is_subsignature(&c.params, &parameters, &a.params, &a_params, catalog, &receiver)
                            && is_subsignature(&c.params, &parameters, &b.params, &b_params, catalog, &receiver)
                            && compatible_return(&c.return_ty, &a.return_ty, catalog)
                            && compatible_return(&c.return_ty, &b.return_ty, catalog)
                    })
                {
                    return Err(BytecodeError::new(format!("incompatible inherited methods after type substitution: {name} returns {} and {}",a.return_ty,b.return_ty)).with_code("B0106"));
                }
                // A declaration in a nearer class must already override the
                // farther declaration in its own declaration context.
                let (near, far) = if a.owner != b.owner && catalog.is_subtype(&a.owner, &b.owner) {
                    (a_raw, b_raw)
                } else if a.owner != b.owner && catalog.is_subtype(&b.owner, &a.owner) {
                    (b_raw, a_raw)
                } else {
                    continue;
                };
                let symbolic = catalog.symbolic_type(&near.owner);
                let far_decl = catalog.inherited_method_type(far.clone(), &symbolic);
                let near_params = catalog.method_type_param_names(near);
                let far_params = catalog.method_type_param_names(far);
                if !is_subsignature(&near.params, &near_params, &far_decl.params, &far_params, catalog, &symbolic) {
                    return Err(BytecodeError::new(format!(
                        "name clash after type substitution: {name}"
                    ))
                    .with_code("B0106"));
                }
            }
        }
    }
    Ok(())
}

fn weaker_access(child_flags: u16, parent_flags: u16) -> bool {
    if parent_flags & ACC_PUBLIC != 0 {
        return child_flags & ACC_PUBLIC == 0;
    }
    if parent_flags & ACC_PROTECTED != 0 {
        return child_flags & (ACC_PUBLIC | ACC_PROTECTED) == 0;
    }
    child_flags & ACC_PRIVATE != 0
}

fn compatible_return(child: &Ty, parent: &Ty, catalog: &ClassCatalog) -> bool {
    catalog.return_type_substitutable(child, parent)
}

fn validate_interface_defaults(
    type_decl: &TypeDecl,
    owner: &str,
    ancestors: &[ustr::Ustr],
    catalog: &ClassCatalog,
) -> ValidateResult<()> {
    if !ancestors
        .iter()
        .any(|a| a.as_str() != owner && catalog.is_interface(a.as_str()))
    {
        return Ok(());
    }
    let own_keys: std::collections::HashSet<(String, String)> = type_decl
        .methods
        .iter()
        .filter(|m| m.access_flags & (ACC_STATIC | ACC_PRIVATE) == 0)
        .map(|m| (m.name.to_string(), erased_params_desc(&m.signature.params)))
        .collect();

    let mut concrete_class_keys = std::collections::HashSet::new();
    let mut iface_methods: HashMap<(String, String), Vec<MethodRef>> = HashMap::new();

    for ancestor in ancestors {
        if ancestor.as_str() == owner {
            continue;
        }
        let is_iface = catalog.is_interface(ancestor.as_str());
        for method in catalog.declared_methods_arc(ancestor.as_str()).iter() {
            let method = method.clone();
            if method.name.starts_with('<')
                || method.access_flags & (ACC_STATIC | ACC_PRIVATE | ACC_SYNTHETIC | ACC_BRIDGE)
                    != 0
            {
                continue;
            }
            let key = (method.name.clone(), erased_params_desc(&method.params));
            if !is_iface {
                if method.access_flags & ACC_ABSTRACT == 0 {
                    concrete_class_keys.insert(key);
                }
            } else {
                iface_methods.entry(key).or_default().push(method);
            }
        }
    }

    for ((name, _desc), candidates) in iface_methods {
        let key = (name.clone(), _desc);
        if own_keys.contains(&key) || concrete_class_keys.contains(&key) || candidates.len() < 2 {
            continue;
        }
        let maximal: Vec<&MethodRef> = candidates
            .iter()
            .filter(|cand| {
                !candidates.iter().any(|other| {
                    other.owner != cand.owner && catalog.is_subtype(&other.owner, &cand.owner)
                })
            })
            .collect();
        if maximal.len() >= 2 && maximal.iter().any(|m| m.access_flags & ACC_ABSTRACT == 0) {
            return Err(BytecodeError::new(format!(
                "class {} inherits unrelated defaults for {} from types {} and {}",
                owner.replace('/', "."),
                name,
                maximal[0].owner.replace('/', "."),
                maximal[1].owner.replace('/', ".")
            ))
            .with_code("B0106"));
        }
    }
    Ok(())
}

fn validate_sealing(decl: &TypeDecl, catalog: &ClassCatalog) -> ValidateResult<()> {
    let owner = decl.name.as_str();
    let fail = |message: String| BytecodeError::new(message).with_code("B0106");
    if decl.non_sealed && decl.access_flags & ACC_FINAL != 0 {
        return Err(fail("illegal combination of non-sealed and final modifiers".to_owned()));
    }
    if let Some(permitted) = &decl.permitted_subclasses {
        if decl.non_sealed || decl.access_flags & ACC_FINAL != 0 {
            return Err(fail("illegal combination of sealed, non-sealed or final modifiers".to_owned()));
        }
        if permitted.is_empty() { return Err(fail("sealed declaration has no permitted subclasses".to_owned())); }
        if decl.anonymous.as_ref().is_some_and(|info| !info.is_member) {
            return Err(fail("local classes cannot be sealed".to_owned()));
        }
        let mut seen = std::collections::HashSet::new();
        for ty in permitted {
            let child = ty.internal_name();
            if !matches!(ty, Ty::Class(_)) || !seen.insert(child.clone()) {
                return Err(fail("invalid or duplicate permitted subclass".to_owned()));
            }
            if !catalog.direct_parents(&child).iter().any(|parent| parent.as_str() == owner) {
                return Err(fail(format!("permitted subclass {child} must directly extend or implement {owner}")));
            }
            if child.rsplit_once('/').map(|(package, _)| package) != owner.rsplit_once('/').map(|(package, _)| package) {
                return Err(fail("permitted subclass must be in the same package in the unnamed module".to_owned()));
            }
            if decl.kind != TypeDeclKind::Enum && catalog.inner_class(&child).is_some_and(|info| info.outer_name.is_none()) {
                return Err(fail("anonymous and local classes cannot be permitted subclasses".to_owned()));
            }
        }
    }
    let parents = decl.super_class.iter().chain(&decl.interfaces);
    let mut has_sealed_parent = false;
    for parent in parents {
        let Some(permitted) = catalog.permitted_subclasses(&parent.internal_name()) else { continue; };
        has_sealed_parent = true;
        if !permitted.iter().any(|child| child == owner) {
            return Err(fail(format!("{owner} is not a permitted subclass of {}", parent.internal_name())));
        }
    }
    if decl.non_sealed && !has_sealed_parent {
        return Err(fail("non-sealed declaration requires a sealed direct superclass or superinterface".to_owned()));
    }
    if has_sealed_parent && decl.access_flags & ACC_FINAL == 0 && decl.permitted_subclasses.is_none() && !decl.non_sealed {
        return Err(fail("subclass of a sealed declaration must be final, sealed or non-sealed".to_owned()));
    }
    Ok(())
}
