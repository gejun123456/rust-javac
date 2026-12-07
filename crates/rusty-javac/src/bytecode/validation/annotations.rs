use crate::bytecode::error::BytecodeError;
use crate::call_resolver::{ClassCatalog, FieldRef};
use crate::classfile::{ACC_ANNOTATION, ACC_ENUM};
use crate::hir::constant::{ConstantValue, evaluate};
use crate::hir::*;
use crate::ty::Ty;
use std::collections::{HashMap, HashSet};

type Result<T> = std::result::Result<T, BytecodeError>;

fn invalid(message: impl Into<String>) -> BytecodeError {
    BytecodeError::new(message).with_code("B0104")
}

pub(super) fn validate_decl(decl: &TypeDecl, catalog: &ClassCatalog) -> Result<()> {
    let owner = decl.name.as_str();
    if decl
        .annotations
        .iter()
        .any(|annotation| annotation.descriptor == "Ljava/lang/FunctionalInterface;")
        && (!matches!(decl.kind, TypeDeclKind::Interface)
            || catalog.functional_interface_method(owner).is_none())
    {
        return Err(invalid(
            "@FunctionalInterface requires a functional interface with one abstract method",
        ));
    }
    if matches!(decl.kind, TypeDeclKind::Annotation) {
        validate_cycles(owner, catalog)?;
        validate_repeatable_definition(owner, catalog)?;
        for method in &decl.methods {
            if method.name == "<clinit>" {
                continue;
            }
            if method.root_block.is_some()
                || method.access_flags
                    & (crate::classfile::ACC_STATIC | crate::classfile::ACC_PRIVATE)
                    != 0
            {
                return Err(invalid(
                    "annotation elements cannot have bodies or static/private modifiers",
                ));
            }
            if !method.params.is_empty()
                || !method.signature.type_params.is_empty()
                || !method.throws.is_empty()
            {
                return Err(invalid(
                    "annotation elements cannot have parameters, type parameters, or throws clauses",
                ));
            }
            if matches!(
                method.name.as_str(),
                "toString"
                    | "hashCode"
                    | "clone"
                    | "finalize"
                    | "getClass"
                    | "notify"
                    | "notifyAll"
                    | "wait"
            ) {
                return Err(invalid(format!(
                    "annotation element cannot override Object method {}",
                    method.name
                )));
            }
            validate_element_type(&method.signature.return_type, catalog, true)?;
        }
    }
    let top_loc = if matches!(decl.kind, TypeDeclKind::Annotation) {
        AnnotationLocation::AnnotationDecl
    } else {
        AnnotationLocation::TypeDecl
    };
    validate_annotation_group(&decl.annotations, top_loc, owner, catalog)?;
    for component in &decl.record_components {
        validate_annotation_group(&component.annotations, AnnotationLocation::RecordComponent, owner, catalog)?;
    }
    for field in &decl.fields {
        validate_annotation_group(
            &field.annotations,
            AnnotationLocation::Field,
            owner,
            catalog,
        )?;
    }
    for method in &decl.methods {
        if method.annotation_default.is_some() && decl.kind != TypeDeclKind::Annotation {
            return Err(invalid("default values are only allowed on annotation elements"));
        }
        let method_loc = if method.name == "<init>" {
            AnnotationLocation::Constructor
        } else if method.signature.return_type == Ty::Void {
            AnnotationLocation::VoidMethod
        } else {
            AnnotationLocation::Method
        };
        validate_annotation_group(&method.annotations, method_loc, owner, catalog)?;
        for param in &method.params {
            validate_annotation_group(
                &param.annotations,
                AnnotationLocation::Parameter,
                owner,
                catalog,
            )?;
        }
        if let Some(value) = &method.annotation_default {
            validate_value(value, &method.signature.return_type, owner, catalog)?;
        }
    }
    for group in &decl.scoped_annotation_groups {
        validate_annotation_group(&group.annotations, group.location, owner, catalog)?;
    }
    Ok(())
}

pub(crate) fn validate_package_annotations(
    annotations: &[AnnotationUse],
    catalog: &ClassCatalog,
) -> Result<()> {
    validate_annotation_group(annotations, AnnotationLocation::Package, "", catalog)
}

fn validate_repeatable_definition(owner: &str, catalog: &ClassCatalog) -> Result<()> {
    let Some(container) = catalog.repeatable_container(owner) else {
        return Ok(());
    };
    let methods = catalog.declared_methods(&container);
    if catalog.class_access_flags(&container) & ACC_ANNOTATION == 0
        || !methods.iter().any(|m| {
            m.name == "value"
                && m.params.is_empty()
                && m.return_ty == Ty::Array(Box::new(Ty::class(owner)))
        })
    {
        return Err(invalid(
            "repeatable container must declare value() returning the repeated annotation array",
        ));
    }
    for method in &methods {
        if method.name != "value"
            && !method.name.starts_with('<')
            && !catalog.has_annotation_default(&container, &method.name)
        {
            return Err(invalid(format!(
                "repeatable container element {} must have a default",
                method.name
            )));
        }
    }
    for marker in [
        "Ljava/lang/annotation/Documented;",
        "Ljava/lang/annotation/Inherited;",
    ] {
        if catalog.has_declaration_annotation(owner, marker)
            && !catalog.has_declaration_annotation(&container, marker)
        {
            return Err(invalid(format!(
                "repeatable container must also have @{marker}"
            )));
        }
    }
    let retention_rank = |retention: String| match retention.as_str() {
        "RUNTIME" => 2,
        "CLASS" => 1,
        _ => 0,
    };
    if retention_rank(catalog.annotation_retention(&container))
        < retention_rank(catalog.annotation_retention(owner))
    {
        return Err(invalid(
            "repeatable container retention is shorter than the repeated annotation",
        ));
    }
    // An absent @Target means declaration contexts, excluding type parameters.
    let default_targets = || {
        [
            "ANNOTATION_TYPE",
            "TYPE",
            "CONSTRUCTOR",
            "FIELD",
            "LOCAL_VARIABLE",
            "METHOD",
            "PACKAGE",
            "PARAMETER",
            "MODULE",
            "RECORD_COMPONENT",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>()
    };
    let targets = catalog
        .annotation_targets(owner)
        .unwrap_or_else(default_targets);
    let container_targets = catalog
        .annotation_targets(&container)
        .unwrap_or_else(default_targets);
    for target in container_targets {
        let covered = targets.iter().any(|base| {
            base == &target
                || (target == "ANNOTATION_TYPE" && (base == "TYPE" || base == "TYPE_USE"))
                || (matches!(target.as_str(), "TYPE" | "TYPE_PARAMETER") && base == "TYPE_USE")
        });
        if !covered {
            return Err(invalid(
                "repeatable container has targets not covered by the repeated annotation",
            ));
        }
    }
    Ok(())
}

fn validate_element_type(ty: &Ty, catalog: &ClassCatalog, allow_array: bool) -> Result<()> {
    if let Ty::Array(element) = ty {
        if allow_array {
            return validate_element_type(element, catalog, false);
        }
        return Err(invalid(
            "annotation element cannot have a multidimensional array type",
        ));
    }
    if ty.is_primitive() && *ty != Ty::Void {
        return Ok(());
    }
    let name = ty.internal_name();
    if name == "java/lang/String"
        || name == "java/lang/Class"
        || catalog.class_access_flags(&name) & (ACC_ANNOTATION | ACC_ENUM) != 0
    {
        return Ok(());
    }
    Err(invalid(format!("invalid annotation element type: {ty}")))
}

fn validate_cycles(owner: &str, catalog: &ClassCatalog) -> Result<()> {
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    let mut work = vec![(owner.to_owned(), false)];
    while let Some((name, exiting)) = work.pop() {
        if exiting {
            active.remove(&name);
            done.insert(name);
            continue;
        }
        if done.contains(&name) {
            continue;
        }
        if !active.insert(name.clone()) {
            return Err(invalid(format!(
                "cyclic annotation element: {}",
                name.replace('/', ".")
            )));
        }
        work.push((name.clone(), true));
        for method in catalog.declared_methods(&name) {
            let mut ty = &method.return_ty;
            while let Ty::Array(element) = ty {
                ty = element;
            }
            let next = ty.internal_name();
            if catalog.class_access_flags(&next) & ACC_ANNOTATION != 0 {
                work.push((next, false));
            }
        }
    }
    Ok(())
}

fn target_allowed(targets: Option<&[String]>, location: AnnotationLocation) -> bool {
    match (targets, location) {
        (None, AnnotationLocation::TypeParameter | AnnotationLocation::TypeUse) => false,
        (None, _) => true,
        (Some(targets), _) => targets.iter().any(|target| match location {
            AnnotationLocation::TypeDecl => matches!(target.as_str(), "TYPE" | "TYPE_USE"),
            AnnotationLocation::AnnotationDecl => {
                matches!(target.as_str(), "ANNOTATION_TYPE" | "TYPE" | "TYPE_USE")
            }
            AnnotationLocation::Field => {
                matches!(target.as_str(), "FIELD" | "TYPE_USE")
            }
            AnnotationLocation::RecordComponent => matches!(target.as_str(),
                "RECORD_COMPONENT" | "FIELD" | "METHOD" | "PARAMETER" | "TYPE_USE"),
            AnnotationLocation::Method => matches!(target.as_str(), "METHOD" | "TYPE_USE"),
            AnnotationLocation::VoidMethod => target == "METHOD",
            AnnotationLocation::Constructor => {
                matches!(target.as_str(), "CONSTRUCTOR" | "TYPE_USE")
            }
            AnnotationLocation::Parameter => matches!(target.as_str(), "PARAMETER" | "TYPE_USE"),
            AnnotationLocation::LocalVariable => {
                matches!(target.as_str(), "LOCAL_VARIABLE" | "TYPE_USE")
            }
            AnnotationLocation::Package => target == "PACKAGE",
            AnnotationLocation::TypeParameter => {
                matches!(target.as_str(), "TYPE_PARAMETER" | "TYPE_USE")
            }
            AnnotationLocation::TypeUse => target == "TYPE_USE",
        }),
    }
}

fn validate_annotation_group(
    annotations: &[AnnotationUse],
    location: AnnotationLocation,
    owner: &str,
    catalog: &ClassCatalog,
) -> Result<()> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for annotation in annotations {
        validate_use(annotation, owner, catalog)?;
        let name = strip_class_descriptor(&annotation.descriptor);
        let targets = catalog.annotation_targets(name);
        if !target_allowed(targets.as_deref(), location) {
            return Err(invalid(format!(
                "annotation @{} not applicable in this type context",
                name.replace('/', ".")
            )));
        }
        *counts.entry(name.to_owned()).or_insert(0) += 1;
    }
    for (name, count) in &counts {
        if *count > 1 {
            let Some(container) = catalog.repeatable_container(&name) else {
                return Err(invalid(format!(
                    "{} is not a repeatable annotation interface",
                    name.replace('/', ".")
                )));
            };
            validate_repeatable_definition(name, catalog)?;
            if counts.contains_key(&container) {
                return Err(invalid(
                    "repeated annotation and its container cannot both be present",
                ));
            }
            let container_targets = catalog.annotation_targets(&container);
            if !target_allowed(container_targets.as_deref(), location) {
                return Err(invalid(format!(
                    "container annotation {} for @{} is not applicable in this context",
                    container.replace('/', "."),
                    name.replace('/', ".")
                )));
            }
        }
    }
    Ok(())
}

fn strip_class_descriptor(descriptor: &str) -> &str {
    descriptor
        .strip_prefix('L')
        .unwrap_or(descriptor)
        .strip_suffix(';')
        .unwrap_or(descriptor)
}

fn validate_use(annotation: &AnnotationUse, owner: &str, catalog: &ClassCatalog) -> Result<()> {
    let name = strip_class_descriptor(&annotation.descriptor);
    if catalog.class_access_flags(name) & ACC_ANNOTATION == 0 {
        return Err(invalid(format!(
            "not an annotation type: {}",
            name.replace('/', ".")
        )));
    }
    if let Some(targets) = catalog.annotation_targets(name) {
        for target in targets {
            if catalog.declared_field("java/lang/annotation/ElementType", &target).is_none() {
                return Err(invalid(format!("unrecognized annotation target: {}.{target}", name.replace('/', "."))));
            }
        }
    }
    let mut seen = HashSet::new();
    for element in &annotation.elements {
        if !seen.insert(element.name) {
            return Err(invalid(format!(
                "duplicate annotation element: {}",
                element.name
            )));
        }
        let method = catalog
            .declared_methods(name)
            .into_iter()
            .find(|method| method.name == element.name.as_str() && method.params.is_empty())
            .ok_or_else(|| {
                invalid(format!(
                    "unknown annotation element: {}.{}",
                    name.replace('/', "."),
                    element.name
                ))
            })?;
        validate_value(&element.value, &method.return_ty, owner, catalog)?;
        if name == "java/lang/annotation/Target" && element.name == "value"
            && let AnnotationValue::Array(values) = &element.value {
            let mut targets = HashSet::new();
            for value in values {
                if let Some(field) = enum_constant(value, &Ty::class("java/lang/annotation/ElementType"), catalog)
                    && !targets.insert((field.owner, field.name)) {
                    return Err(invalid("repeated annotation target"));
                }
            }
        }
    }
    for method in catalog.declared_methods(name) {
        if !method.name.starts_with('<')
            && !seen.iter().any(|provided| provided.as_str() == method.name)
            && !catalog.has_annotation_default(name, &method.name)
        {
            return Err(invalid(format!(
                "missing required annotation element: {}.{}",
                name.replace('/', "."),
                method.name
            )));
        }
    }
    Ok(())
}

pub(crate) fn enum_constant(
    value: &AnnotationValue,
    expected: &Ty,
    catalog: &ClassCatalog,
) -> Option<FieldRef> {
    let name = expected.internal_name();
    if catalog.class_access_flags(&name) & ACC_ENUM == 0 {
        return None;
    }
    fn expression(
        body: &Body,
        id: ExprId,
        expected: &Ty,
        catalog: &ClassCatalog,
    ) -> Option<FieldRef> {
        match &body.exprs[id] {
            Expr::Parens(inner) => expression(body, *inner, expected, catalog),
            Expr::FieldAccess { target, field } => {
                let Expr::ClassName(owner) = &body.exprs[*target] else {
                    return None;
                };
                catalog.resolve_field(&Ty::Class(*owner), field.as_str())
            }
            _ => None,
        }
    }
    let field = match value {
        AnnotationValue::Expression { body, expr } => expression(body, *expr, expected, catalog),
        AnnotationValue::Enum {
            descriptor,
            constant,
        } => catalog.resolve_field(
            &Ty::class(strip_class_descriptor(descriptor)),
            constant.as_str(),
        ),
        _ => None,
    }?;
    (field.access_flags & ACC_ENUM != 0 && field.ty.erasure() == expected.erasure())
        .then_some(field)
}

fn validate_value(
    value: &AnnotationValue,
    expected: &Ty,
    owner: &str,
    catalog: &ClassCatalog,
) -> Result<()> {
    if let Ty::Array(element) = expected {
        if let AnnotationValue::Array(values) = value {
            for value in values {
                validate_value(value, element, owner, catalog)?;
            }
            return Ok(());
        }
        return validate_value(value, element, owner, catalog);
    }
    if enum_constant(value, expected, catalog).is_some() {
        return Ok(());
    }
    match value {
        AnnotationValue::Class(_) if expected.internal_name() == "java/lang/Class" => return Ok(()),
        AnnotationValue::Annotation(nested) if nested.descriptor == expected.descriptor() => {
            return validate_use(nested, owner, catalog);
        }
        _ => {}
    }
    let constant = match value {
        AnnotationValue::Expression { body, expr } => {
            evaluate(body, *expr, &mut |class, field| match class {
                Some(class) => catalog.constant_value(class, field),
                None => catalog.constant_in_scope(owner, field),
            })
        }
        AnnotationValue::Enum {
            descriptor,
            constant,
        } => catalog.constant_value(strip_class_descriptor(descriptor), constant.as_str()),
        AnnotationValue::String(value) => Some(ConstantValue::String(value.to_string())),
        AnnotationValue::StringUnits(units) => Some(ConstantValue::StringUnits(units.to_vec())),
        AnnotationValue::Int(value) => Some(ConstantValue::Int(*value as i32)),
        AnnotationValue::Boolean(value) => Some(ConstantValue::Boolean(*value)),
        _ => None,
    };
    if constant
        .as_ref()
        .is_some_and(|value| compatible(value, expected))
    {
        return Ok(());
    }
    Err(invalid(format!(
        "annotation value must be a compatible constant expression, class literal, enum constant or annotation; expected {expected}"
    )))
}

fn compatible(value: &ConstantValue, expected: &Ty) -> bool {
    use ConstantValue as V;
    let small_integer = match value {
        V::Int(v) => Some(*v as i64),
        V::Char(v) => Some(*v as i64),
        _ => None,
    };
    match expected {
        Ty::Boolean => matches!(value, V::Boolean(_)),
        Ty::Byte => small_integer.is_some_and(|v| (-128..=127).contains(&v)),
        Ty::Short => small_integer.is_some_and(|v| (-32768..=32767).contains(&v)),
        Ty::Char => small_integer.is_some_and(|v| (0..=65535).contains(&v)),
        Ty::Int => small_integer.is_some(),
        Ty::Long => small_integer.is_some() || matches!(value, V::Long(_)),
        Ty::Float => small_integer.is_some() || matches!(value, V::Long(_) | V::Float(_)),
        Ty::Double => {
            small_integer.is_some() || matches!(value, V::Long(_) | V::Float(_) | V::Double(_))
        }
        Ty::Class(name) if name.as_str() == "java/lang/String" => {
            matches!(value, V::String(_) | V::StringUnits(_))
        }
        _ => false,
    }
}
