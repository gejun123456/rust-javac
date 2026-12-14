use crate::bytecode::codegen::{ClassMemberTables, CodegenCtx};
use crate::bytecode::error::BytecodeError;
use crate::bytecode::lambda::{self, LambdaTable};
use crate::bytecode::nest_bridges::{NestBridgeTable, build_synthetic_tag_writer};
use crate::call_resolver::ClassCatalog;
use crate::classfile::{
    AnnotationElementMetadata, AnnotationElementValueMetadata, AnnotationMetadata, ClassFileWriter,
};
use crate::hir::*;
use crate::ty::Ty;
use rust_asm::opcodes;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const OBJECT_CLASS: &str = "java/lang/Object";
const INIT_METHOD: &str = "<init>";
const CLINIT_METHOD: &str = "<clinit>";
const ASSERTIONS_DISABLED_FIELD: &str = "$assertionsDisabled";

pub struct GeneratedClass {
    pub internal_name: String,
    pub bytes: Vec<u8>,
}

fn classfile_major_version(java_version: u32) -> u16 {
    (44 + java_version.clamp(5, 25)) as u16
}

pub(crate) fn gen_package_info(
    unit: &CompilationUnit, catalog: &ClassCatalog, source_file: &str, java_version: u32,
) -> Result<Option<GeneratedClass>, BytecodeError> {
    // javac's default LEGACY policy emits package-info whenever the package
    // declaration has annotations, even when their retention is SOURCE.
    if unit.package_annotations.is_empty() { return Ok(None); }
    let Some(package) = &unit.package else { return Ok(None); };
    let owner = format!("{}/package-info", package.name.as_str().replace('.', "/"));
    let mut writer = ClassFileWriter::with_catalog(catalog.clone());
    writer.visit(classfile_major_version(java_version),
        crate::classfile::ACC_ABSTRACT | crate::classfile::ACC_INTERFACE | crate::classfile::ACC_SYNTHETIC,
        &owner, Some(OBJECT_CLASS), &[]);
    writer.visit_source_file(source_file);
    let annotations = pack_repeatable_annotations(&unit.package_annotations, catalog);
    for (retention, attribute) in [("RUNTIME", "RuntimeVisibleAnnotations"), ("CLASS", "RuntimeInvisibleAnnotations")] {
        let values = annotations.iter().filter(|annotation|
            catalog.annotation_retention(strip_class_descriptor(&annotation.descriptor)) == retention)
            .map(|annotation| annotation_metadata(annotation, catalog, &owner)).collect::<Vec<_>>();
        if !values.is_empty() {
            writer.visit_annotation_attribute(None, attribute,
                crate::classfile::writer::AnnotationAttributeData::Annotations(values));
        }
    }
    Ok(Some(GeneratedClass {internal_name: owner, bytes: writer.to_bytes().map_err(BytecodeError::new)?}))
}

pub fn gen_class(unit: &CompilationUnit) -> Result<Vec<u8>, BytecodeError> {
    let catalog = ClassCatalog::platform();
    gen_class_with_catalog(unit, &catalog)
}

pub fn gen_class_with_catalog(
    unit: &CompilationUnit,
    catalog: &ClassCatalog,
) -> Result<Vec<u8>, BytecodeError> {
    gen_class_with_source_file(unit, catalog, None)
}

pub fn gen_class_with_source_file(
    unit: &CompilationUnit,
    catalog: &ClassCatalog,
    source_file: Option<&str>,
) -> Result<Vec<u8>, BytecodeError> {
    gen_classes_with_source_file(unit, catalog, source_file)?
        .into_iter()
        .next()
        .map(|class| class.bytes)
        .ok_or_else(|| BytecodeError::new("no type declarations"))
}

pub fn gen_classes_with_source_file(
    unit: &CompilationUnit,
    catalog: &ClassCatalog,
    source_file: Option<&str>,
) -> Result<Vec<GeneratedClass>, BytecodeError> {
    gen_classes_with_source_file_and_version(unit, catalog, source_file, 21)
}

pub fn gen_classes_with_source_file_and_version(
    unit: &CompilationUnit,
    catalog: &ClassCatalog,
    source_file: Option<&str>,
    java_version: u32,
) -> Result<Vec<GeneratedClass>, BytecodeError> {
    gen_classes_with_source_file_version_and_debug(unit, catalog, source_file, java_version, false)
}

pub fn gen_classes_with_source_file_version_and_debug(
    unit: &CompilationUnit,
    catalog: &ClassCatalog,
    source_file: Option<&str>,
    java_version: u32,
    debug_locals: bool,
) -> Result<Vec<GeneratedClass>, BytecodeError> {
    gen_classes_with_source_file_options(unit, catalog, source_file, java_version, debug_locals, false)
}

pub fn gen_classes_with_source_file_options(
    unit: &CompilationUnit,
    catalog: &ClassCatalog,
    source_file: Option<&str>,
    java_version: u32,
    debug_locals: bool,
    emit_parameter_names: bool,
) -> Result<Vec<GeneratedClass>, BytecodeError> {
    if unit.type_decls.is_empty() {
        return Err(BytecodeError::new("no type declarations"));
    }

    let prepared = crate::bytecode::validation::prepare_anonymous_initializers(unit, catalog)?;
    let unit = prepared.as_ref().unwrap_or(unit);

    let major_version = classfile_major_version(java_version);
    let use_nests = java_version >= 11;
    let mut classes = Vec::new();
    for type_decl in &unit.type_decls {
        let profile = (type_decl.methods.len() >= 96 || type_decl.inner_types.len() >= 12)
            && std::env::var_os("RUSTY_JAVAC_PROFILE").is_some();
        let start = profile.then(std::time::Instant::now);
        validate_nested_types(type_decl, catalog, java_version)?;
        let validated = profile.then(std::time::Instant::now);
        let bridges = Rc::new(RefCell::new(NestBridgeTable::new(type_decl, !use_nests)));
        let mut writers = HashMap::new();
        let mut order = Vec::new();
        build_nest_writers(type_decl, catalog, source_file, major_version, debug_locals, emit_parameter_names, &bridges,
            type_decl.name.as_str(), &mut writers, &mut order)?;
        let omitted = nested_type_names(type_decl).into_iter()
            .filter(|name| !writers.contains_key(name)).collect();
        for writer in writers.values_mut() { writer.omit_inner_types(&omitted); }
        bridges.borrow().materialize(&mut writers);
        for tag_name in bridges.borrow().synthetic_helper_classes() {
            let tag_name = tag_name.as_str();
            let mut tag_catalog = catalog.clone();
            tag_catalog.insert_internal_class(tag_name);
            tag_catalog.insert_inner_class(crate::call_resolver::InnerClassMetadata {
                name: tag_name.to_owned(), outer_name: None, inner_name: None,
                access_flags: crate::classfile::ACC_STATIC | crate::classfile::ACC_SYNTHETIC,
            });
            let mut tag_writer = build_synthetic_tag_writer(tag_name, major_version, source_file, &tag_catalog);
            tag_writer.visit_inner_class(tag_name);
            if use_nests {
                tag_writer.visit_nest_host(type_decl.name.as_str());
                if let Some(host) = writers.get_mut(type_decl.name.as_str()) { host.visit_nest_member(tag_name); }
            }
            if let Some(host) = writers.get_mut(type_decl.name.as_str()) { host.visit_inner_class(tag_name); }
            bridges.borrow().emit_helper_members(&mut tag_writer, tag_name);
            writers.insert(tag_name.to_string(), tag_writer);
            order.push(tag_name.to_string());
        }
        let emitted = profile.then(std::time::Instant::now);
        for name in order {
            if let Some(mut writer) = writers.remove(&name) {
                writer.set_local_variable_debug(debug_locals);
                classes.push(GeneratedClass {
                    internal_name: name,
                    bytes: writer.to_bytes().map_err(BytecodeError::new)?,
                });
            }
        }
        if let (Some(start), Some(validated), Some(emitted)) = (start, validated, emitted) {
            eprintln!(
                "DETAIL\t{}\tvalidate={:.3}\temit_bridges={:.3}\tserialize_frames={:.3}",
                type_decl.name,
                (validated - start).as_secs_f64() * 1000.0,
                (emitted - validated).as_secs_f64() * 1000.0,
                emitted.elapsed().as_secs_f64() * 1000.0,
            );
        }
    }
    Ok(classes)
}

// Even declarations eliminated with constant branches must be type checked.
fn validate_nested_types(type_decl: &TypeDecl, catalog: &ClassCatalog, java_version: u32) -> Result<(), BytecodeError> {
    validate_declaration_source_version(type_decl, catalog, java_version)?;
    let bodies = type_decl.fields.iter().map(|field| &field.body)
        .chain(type_decl.methods.iter().map(|method| &method.body))
        .chain(type_decl.initializers.iter().map(|initializer| &initializer.body));
    for body in bodies {
        if java_version >= 14 && body.unqualified_yield_call {
            return Err(BytecodeError::new("unqualified calls to yield are not allowed in Java 14 or later").with_code("B0106"));
        }
        let switches = body.exprs.iter().filter_map(|(_, expr)| match expr { Expr::Switch { cases, .. } => Some(cases), _ => None })
            .chain(body.stmts.iter().filter_map(|(_, stmt)| match stmt { Stmt::Switch { cases, .. } => Some(cases), _ => None }));
        let enhanced = switches.into_iter().any(|cases| cases.iter().any(|case| matches!(case, SwitchCase::Case { is_pattern: true, .. })
            || matches!(case, SwitchCase::Case { pattern, .. } if matches!(body.exprs[*pattern], Expr::NullLiteral))));
        let required = body.minimum_source_version.max(if enhanced { 21 } else { 0 });
        if java_version < required { return Err(BytecodeError::new(format!("source feature requires Java {required} or later")).with_code("B0106")); }
    }
    crate::bytecode::validation::validate_type_decl(type_decl, catalog)?;
    crate::compiler::parallel::try_chunks(&type_decl.inner_types, 6, |types| {
        for inner in types {
            validate_nested_types(inner, catalog, java_version)?;
        }
        Ok(())
    }).map(|_| ())
}

fn validate_declaration_source_version(
    type_decl: &TypeDecl,
    catalog: &ClassCatalog,
    java_version: u32,
) -> Result<(), BytecodeError> {
    use crate::classfile::{ACC_FINAL, ACC_PRIVATE, ACC_STATIC};
    if java_version < 16
        && matches!(type_decl.kind, TypeDeclKind::Enum | TypeDeclKind::Interface)
        && type_decl.anonymous.as_ref().is_some_and(|info| !info.is_member && info.local_name.is_some())
    {
        return Err(BytecodeError::new("local enum and interface declarations require Java 16 or later").with_code("B0106"));
    }
    if java_version < 16 && type_decl.kind == TypeDeclKind::Record {
        return Err(BytecodeError::new("record declarations require Java 16 or later").with_code("B0106"));
    }
    if java_version < 17 && (type_decl.non_sealed
        || (type_decl.permitted_subclasses.is_some() && type_decl.kind != TypeDeclKind::Enum))
    {
        return Err(BytecodeError::new("sealed classes require Java 17 or later").with_code("B0106"));
    }
    if java_version < 9 && type_decl.anonymous.as_ref().is_some_and(|info| info.uses_diamond) {
        return Err(BytecodeError::new("diamond with anonymous classes requires Java 9 or later").with_code("B0106"));
    }
    if java_version < 9 && type_decl.kind == TypeDeclKind::Interface
        && type_decl.methods.iter().any(|method| method.access_flags & ACC_PRIVATE != 0)
    {
        return Err(BytecodeError::new("private interface methods require Java 9 or later").with_code("B0106"));
    }
    // A local class remains an inner class even when declared in a static
    // context and therefore lacking an enclosing-instance constructor slot.
    let is_inner = type_decl.kind == TypeDeclKind::Class
        && type_decl.access_flags & ACC_STATIC == 0
        && (type_decl.anonymous.is_some()
            || catalog.inner_class(type_decl.name.as_str()).is_some_and(|info|
                info.outer_name.is_some() && info.access_flags & ACC_STATIC == 0));
    if java_version < 16 && is_inner {
        let nonconstant_static_field = type_decl.fields.iter().any(|field| {
            field.access_flags & ACC_STATIC != 0
                && !(field.access_flags & ACC_FINAL != 0
                    && (field.ty.is_primitive() || field.ty == Ty::string())
                    && catalog.constant_value(type_decl.name.as_str(), field.name.as_str()).is_some())
        });
        let static_member_type = type_decl.inner_types.iter().any(|inner|
            inner.anonymous.as_ref().is_none_or(|info| info.is_member)
                && (inner.access_flags & ACC_STATIC != 0
                    || matches!(inner.kind, TypeDeclKind::Enum | TypeDeclKind::Record
                        | TypeDeclKind::Interface | TypeDeclKind::Annotation)));
        if nonconstant_static_field || static_member_type
            || type_decl.initializers.iter().any(|initializer| initializer.is_static)
            || type_decl.methods.iter().any(|method| method.access_flags & ACC_STATIC != 0)
        {
            return Err(BytecodeError::new("static declarations in inner classes require Java 16 or later").with_code("B0106"));
        }
    }
    Ok(())
}

fn retain_constant_qualifier_classes(
    writer: &mut ClassFileWriter,
    type_decl: &TypeDecl,
    catalog: &ClassCatalog,
) {
    // Inspect the attributed expressions before code generation folds whole
    // initializers or branches. ConstantValue fields may emit no code at all.
    let bodies = type_decl.fields.iter().map(|field| &field.body)
        .chain(type_decl.methods.iter().map(|method| &method.body))
        .chain(type_decl.initializers.iter().map(|initializer| &initializer.body));
    for body in bodies {
        for (_, expression) in body.exprs.iter() {
            if let Expr::FieldAccess { target, field } = expression
                && let Expr::ClassName(owner) = &body.exprs[*target]
                && catalog.constant_value(owner.as_str(), field.as_str()).is_some()
            {
                writer.retain_class_reference(owner.as_str());
            }
        }
    }
}

fn build_nest_writers(
    type_decl: &TypeDecl,
    catalog: &ClassCatalog,
    source_file: Option<&str>,
    major_version: u16,
    debug_locals: bool,
    emit_parameter_names: bool,
    bridges: &Rc<RefCell<NestBridgeTable>>,
    root_nest_host: &str,
    writers: &mut HashMap<String, ClassFileWriter>,
    order: &mut Vec<String>,
) -> Result<(), BytecodeError> {
    if major_version < 60 && type_decl.kind == TypeDeclKind::Record {
        return Err(BytecodeError::new("record declarations require Java 16 or later").with_code("B0106"));
    }
    if major_version < 61 && (type_decl.non_sealed || (type_decl.permitted_subclasses.is_some() && type_decl.kind != TypeDeclKind::Enum)) {
        return Err(BytecodeError::new("sealed classes require Java 17 or later").with_code("B0106"));
    }
    let mut writer = ClassFileWriter::with_catalog(catalog.clone());
    retain_constant_qualifier_classes(&mut writer, type_decl, catalog);
    writer.set_local_variable_debug(debug_locals);
    writer.set_method_parameter_names(emit_parameter_names);
    if major_version >= 61 && let Some(permitted) = &type_decl.permitted_subclasses {
        writer.visit_permitted_subclasses(permitted.iter().map(Ty::internal_name).collect());
    }
    if let Some(source_file) = source_file {
        writer.visit_source_file(source_file);
    }
    if major_version >= 55 {
        if type_decl.name.as_str() == root_nest_host {
            for member in nested_type_names(type_decl) { writer.visit_nest_member(&member); }
        } else { writer.visit_nest_host(root_nest_host); }
    }
    gen_type_decl(
        &mut writer,
        type_decl,
        catalog,
        major_version,
        Some(bridges),
    );
    let name = type_decl.name.to_string();
    let emitted_inner_types = type_decl.inner_types.iter()
        .filter(|inner| inner.anonymous.as_ref().is_none_or(|info| info.is_member)
            || writer.emitted_local_type(inner.name.as_str())).collect::<Vec<_>>();
    writers.insert(name.clone(), writer);
    order.push(name);
    for inner in emitted_inner_types {
        build_nest_writers(
            inner,
            catalog,
            source_file,
            major_version,
            debug_locals,
            emit_parameter_names,
            bridges,
            root_nest_host,
            writers,
            order,
        )?;
    }
    Ok(())
}

fn nested_type_names(type_decl: &TypeDecl) -> Vec<String> {
    let mut names = Vec::new();
    collect_nested_type_names(type_decl, &mut names);
    names
}

fn collect_nested_type_names(type_decl: &TypeDecl, names: &mut Vec<String>) {
    for inner in &type_decl.inner_types {
        names.push(inner.name.to_string());
        collect_nested_type_names(inner, names);
    }
}

fn gen_type_decl(
    writer: &mut ClassFileWriter,
    type_decl: &TypeDecl,
    catalog: &ClassCatalog,
    major_version: u16,
    bridges: Option<&Rc<RefCell<NestBridgeTable>>>,
) {
    let members = ClassMemberTables::new(type_decl);
    writer.visit_inner_class(type_decl.name.as_str());
    for inner in &type_decl.inner_types {
        writer.visit_inner_class(inner.name.as_str());
    }
    if let Some(anonymous) = &type_decl.anonymous
        && !anonymous.is_member
    {
        writer.visit_enclosing_method(
            anonymous.enclosing_class.as_str(),
            anonymous.enclosing_method.clone(),
        );
    }
    let access_flags = class_access_flags(type_decl);
    let super_name = super_name(type_decl);
    let interfaces = interface_names(type_decl);
    let interface_refs: Vec<_> = interfaces.iter().map(String::as_str).collect();

    writer.visit(
        major_version,
        access_flags,
        &type_decl.name,
        Some(super_name.as_str()),
        &interface_refs,
    );
    if let Some(signature) = &type_decl.generic_signature {
        writer.visit_signature(signature);
    }
    emit_annotations(
        writer,
        None,
        &type_decl.annotations,
        catalog,
        type_decl.name.as_str(),
    );
    emit_supertype_annotations(writer, type_decl, catalog);
    if type_decl.kind == TypeDeclKind::Record { writer.visit_record(); }
    for component in &type_decl.record_components {
        writer.visit_record_component(
            component.name.as_str(),
            &component.ty.erasure().descriptor(),
            component.generic_signature.as_deref(),
        );
        for (retention, declaration_attribute, type_attribute) in [
            ("RUNTIME", "RuntimeVisibleAnnotations", "RuntimeVisibleTypeAnnotations"),
            ("CLASS", "RuntimeInvisibleAnnotations", "RuntimeInvisibleTypeAnnotations"),
        ] {
            let annotations = pack_repeatable_annotations(&component.annotations, catalog).iter()
                .filter(|annotation| {
                    let name = strip_class_descriptor(&annotation.descriptor);
                    catalog.annotation_retention(name) == retention
                        && catalog.annotation_targets(name).is_none_or(|targets|
                            targets.iter().any(|target| target == "RECORD_COMPONENT"))
                })
                .map(|annotation| annotation_metadata(annotation, catalog, type_decl.name.as_str()))
                .collect::<Vec<_>>();
            if !annotations.is_empty() {
                writer.visit_record_component_annotation_attribute(declaration_attribute,
                    crate::classfile::writer::AnnotationAttributeData::Annotations(annotations));
            }
            let annotations = type_annotation_entries(&component.annotations, 0x13, 0,
                &component.ty, retention, catalog, type_decl.name.as_str());
            if !annotations.is_empty() {
                writer.visit_record_component_annotation_attribute(type_attribute,
                    crate::classfile::writer::AnnotationAttributeData::TypeAnnotations(annotations));
            }
        }
    }

    gen_fields(writer, type_decl, catalog);
    let uses_assertions = type_decl_uses_assertions(type_decl);
    if uses_assertions && !catalog.is_interface(type_decl.name.as_str()) {
        gen_assertions_disabled_field(writer);
    }
    let mut counter = 0u32;
    let mut initializer_lambdas = InitializerLambdas::default();
    for field in &type_decl.fields {
        initializer_lambdas
            .fields
            .push(lambda::emit_body_lambda_methods(
                writer,
                type_decl,
                &super_name,
                catalog,
                &field.body,
                if field.access_flags & crate::classfile::ACC_STATIC != 0 {
                    CLINIT_METHOD
                } else {
                    INIT_METHOD
                },
                &mut counter,
                bridges,
                &members,
            ));
    }
    for init in &type_decl.initializers {
        initializer_lambdas
            .blocks
            .push(lambda::emit_body_lambda_methods(
                writer,
                type_decl,
                &super_name,
                catalog,
                &init.body,
                if init.is_static {
                    CLINIT_METHOD
                } else {
                    INIT_METHOD
                },
                &mut counter,
                bridges,
                &members,
            ));
    }
    if !catalog.is_interface(type_decl.name.as_str()) { gen_static_initializer(
        writer,
        type_decl,
        catalog,
        bridges,
        uses_assertions,
        &initializer_lambdas,
        &members,
    ); }
    if matches!(type_decl.kind, TypeDeclKind::Enum) {
        gen_enum_values_helper(writer, type_decl);
    }
    if needs_default_constructor(type_decl) {
        gen_default_constructor(
            writer,
            type_decl,
            &super_name,
            catalog,
            bridges,
            &initializer_lambdas,
            &members,
        );
    }

    let mut serialization_lambdas: Vec<_> = initializer_lambdas
        .fields
        .iter()
        .chain(&initializer_lambdas.blocks)
        .flat_map(|table| table.values().filter(|info| info.serializable).cloned())
        .collect();
    for method in &type_decl.methods {
        let lambdas = lambda::emit_body_lambda_methods(
            writer,
            type_decl,
            &super_name,
            catalog,
            &method.body,
            method.name.as_str(),
            &mut counter,
            bridges,
            &members,
        );
        serialization_lambdas.extend(lambdas.values().filter(|info| info.serializable).cloned());
        gen_method(
            writer,
            type_decl,
            method,
            &super_name,
            catalog,
            &lambdas,
            bridges,
            &initializer_lambdas,
            &members,
        );
    }
    if catalog.is_interface(type_decl.name.as_str()) { gen_static_initializer(
        writer, type_decl, catalog, bridges, uses_assertions, &initializer_lambdas,
        &members,
    ); }
    if !serialization_lambdas.is_empty()
        && type_decl
            .methods
            .iter()
            .any(|method| method.name == "$deserializeLambda$")
    {
        writer.visit_error(
            "lambda deserialization method conflicts with a declared method".to_owned(),
        );
    } else {
        lambda::emit_deserializer(writer, serialization_lambdas);
    }
    let mut emitted_methods = gen_bridge_methods(writer, type_decl, &super_name, &interfaces, catalog);
    super::visibility_bridges::emit(writer, type_decl, catalog, &mut emitted_methods);
}

fn strip_class_descriptor(descriptor: &str) -> &str {
    descriptor
        .strip_prefix('L')
        .unwrap_or(descriptor)
        .strip_suffix(';')
        .unwrap_or(descriptor)
}

fn annotation_metadata(
    annotation: &AnnotationUse,
    catalog: &ClassCatalog,
    owner: &str,
) -> AnnotationMetadata {
    let annotation_owner = strip_class_descriptor(&annotation.descriptor);
    AnnotationMetadata {
        descriptor: annotation.descriptor.clone(),
        elements: annotation
            .elements
            .iter()
            .map(|element| {
                let ty = catalog
                    .methods_in_hierarchy(annotation_owner, element.name.as_str())
                    .into_iter()
                    .find(|method| method.params.is_empty())
                    .map(|method| method.return_ty);
                AnnotationElementMetadata {
                    name: element.name.to_string(),
                    value: annotation_value_metadata(&element.value, ty.as_ref(), catalog, owner),
                }
            })
            .collect(),
    }
}

fn annotation_value_metadata(
    value: &AnnotationValue,
    expected: Option<&Ty>,
    catalog: &ClassCatalog,
    owner: &str,
) -> AnnotationElementValueMetadata {
    use crate::hir::constant::ConstantValue as V;
    if let Some(Ty::Array(element)) = expected {
        let values = match value {
            AnnotationValue::Array(values) => values.iter().collect(),
            _ => vec![value],
        };
        return AnnotationElementValueMetadata::Array(
            values
                .into_iter()
                .map(|value| annotation_value_metadata(value, Some(element), catalog, owner))
                .collect(),
        );
    }
    if let Some(expected) = expected
        && let Some(field) =
            crate::bytecode::validation::annotation_enum_constant(value, expected, catalog)
    {
        return AnnotationElementValueMetadata::Enum {
            descriptor: field.ty.descriptor(),
            constant: field.name,
        };
    }
    let constant = match value {
        AnnotationValue::Expression { body, expr } => {
            crate::hir::constant::evaluate(body, *expr, &mut |class, name| match class {
                Some(class) => catalog.constant_value(class, name),
                None => catalog.constant_in_scope(owner, name),
            })
        }
        AnnotationValue::Enum {
            descriptor,
            constant,
        } => catalog.constant_value(strip_class_descriptor(descriptor), constant.as_str()),
        AnnotationValue::String(v) => Some(V::String(v.to_string())),
        AnnotationValue::StringUnits(v) => Some(V::StringUnits(v.to_vec())),
        AnnotationValue::Int(v) => Some(V::Int(*v as i32)),
        AnnotationValue::Boolean(v) => Some(V::Boolean(*v)),
        _ => None,
    };
    if let Some(mut value) = constant {
        if let Some(ty) = expected {
            value = value.cast(ty).expect("annotation constant conversion");
        }
        let tag = match (&value, expected) {
            (V::String(_) | V::StringUnits(_), _) => b's',
            (V::Boolean(_), _) => b'Z',
            (V::Char(_), _) => b'C',
            (V::Int(_), Some(Ty::Byte)) => b'B',
            (V::Int(_), Some(Ty::Short)) => b'S',
            (V::Int(_), _) => b'I',
            (V::Long(_), _) => b'J',
            (V::Float(_), _) => b'F',
            (V::Double(_), _) => b'D',
        };
        return AnnotationElementValueMetadata::Primitive { tag, value };
    }
    match value {
        AnnotationValue::Array(values) => AnnotationElementValueMetadata::Array(
            values
                .iter()
                .map(|v| annotation_value_metadata(v, None, catalog, owner))
                .collect(),
        ),
        AnnotationValue::Enum {
            descriptor,
            constant,
        } => AnnotationElementValueMetadata::Enum {
            descriptor: descriptor.clone(),
            constant: constant.to_string(),
        },
        AnnotationValue::Class(ty) => AnnotationElementValueMetadata::Class(ty.descriptor()),
        AnnotationValue::Annotation(annotation) => AnnotationElementValueMetadata::Annotation(
            Box::new(annotation_metadata(annotation, catalog, owner)),
        ),
        _ => panic!("unresolved annotation constant in {owner}"),
    }
}

// Repeated uses occupy one container entry in the class file. Emitting the
// repeated descriptors directly makes reflection fail with AnnotationFormatError.
fn pack_repeatable_annotations(
    annotations: &[AnnotationUse],
    catalog: &ClassCatalog,
) -> Vec<AnnotationUse> {
    let mut groups: HashMap<&str, Vec<&AnnotationUse>> = HashMap::new();
    for annotation in annotations {
        groups
            .entry(&annotation.descriptor)
            .or_default()
            .push(annotation);
    }
    let mut emitted = std::collections::HashSet::new();
    let mut result = Vec::with_capacity(annotations.len());
    for annotation in annotations {
        let group = &groups[annotation.descriptor.as_str()];
        if group.len() > 1
            && let Some(container) =
                catalog.repeatable_container(strip_class_descriptor(&annotation.descriptor))
        {
            if emitted.insert(annotation.descriptor.as_str()) {
                result.push(AnnotationUse {
                    descriptor: format!("L{container};"),
                    elements: vec![AnnotationElement {
                        name: ustr::Ustr::from("value"),
                        value: AnnotationValue::Array(
                            group
                                .iter()
                                .map(|a| AnnotationValue::Annotation(Box::new((*a).clone())))
                                .collect(),
                        ),
                    }],
                });
            }
        } else {
            result.push(annotation.clone());
        }
    }
    result
}

fn emit_annotations(
    writer: &mut ClassFileWriter,
    member: Option<(bool, String, String)>,
    annotations: &[AnnotationUse],
    catalog: &ClassCatalog,
    owner: &str,
) {
    use crate::classfile::writer::AnnotationAttributeData;
    let annotations = pack_repeatable_annotations(annotations, catalog);
    for (retention, attribute) in [
        ("RUNTIME", "RuntimeVisibleAnnotations"),
        ("CLASS", "RuntimeInvisibleAnnotations"),
    ] {
        let values = annotations
            .iter()
            .filter(|annotation| {
                catalog.annotation_retention(strip_class_descriptor(&annotation.descriptor))
                    == retention
            })
            .filter(|annotation| {
                let targets =
                    catalog.annotation_targets(strip_class_descriptor(&annotation.descriptor));
                targets.is_none_or(|targets| {
                    targets.iter().any(|target| match &member {
                        None => matches!(target.as_str(), "TYPE" | "ANNOTATION_TYPE" | "TYPE_USE"),
                        Some((true, _, _)) => target == "FIELD",
                        Some((false, name, _)) => {
                            target
                                == if name == INIT_METHOD {
                                    "CONSTRUCTOR"
                                } else {
                                    "METHOD"
                                }
                        }
                    })
                })
            })
            .map(|annotation| annotation_metadata(annotation, catalog, owner))
            .collect::<Vec<_>>();
        if !values.is_empty() {
            writer.visit_annotation_attribute(
                member.clone(),
                attribute,
                AnnotationAttributeData::Annotations(values),
            );
        }
    }
}

fn emit_supertype_annotations(writer: &mut ClassFileWriter, declaration: &TypeDecl, catalog: &ClassCatalog) {
    use crate::classfile::writer::{AnnotationAttributeData, TypeAnnotationMetadata};
    for (retention, attribute) in [("RUNTIME", "RuntimeVisibleTypeAnnotations"), ("CLASS", "RuntimeInvisibleTypeAnnotations")] {
        let mut values = Vec::new();
        for group in &declaration.scoped_annotation_groups {
            let Some(target) = &group.supertype_target else { continue; };
            for annotation in pack_repeatable_annotations(&group.annotations, catalog) {
                let name = strip_class_descriptor(&annotation.descriptor);
                let is_type_use_or_param = target.target == 0x10
                    || (matches!(target.target, 0x00 | 0x01)
                        && catalog.annotation_targets(name).is_some_and(|targets| {
                            targets
                                .iter()
                                .any(|t| t == "TYPE_PARAMETER" || t == "TYPE_USE")
                        }))
                    || catalog
                        .annotation_targets(name)
                        .is_some_and(|targets| targets.iter().any(|t| t == "TYPE_USE"));
                if catalog.annotation_retention(name) == retention && is_type_use_or_param {
                    values.push(TypeAnnotationMetadata {
                        target: target.target,
                        parameter: target.index,
                        array_depth: 0,
                        path: target.path.clone(),
                        annotation: annotation_metadata(&annotation, catalog, declaration.name.as_str()),
                    });
                }
            }
        }
        if !values.is_empty() {
            writer.visit_annotation_attribute(None, attribute, AnnotationAttributeData::TypeAnnotations(values));
        }
    }
}

fn type_annotation_entries(
    annotations: &[AnnotationUse],
    target: u8,
    parameter: u8,
    ty: &Ty,
    retention: &str,
    catalog: &ClassCatalog,
    owner: &str,
) -> Vec<crate::classfile::writer::TypeAnnotationMetadata> {
    let annotations = pack_repeatable_annotations(annotations, catalog);
    let mut array_depth = 0;
    let mut element = ty;
    while let Ty::Array(next) = element {
        array_depth += 1;
        element = next;
    }
    annotations
        .iter()
        .filter(|annotation| {
            let name = strip_class_descriptor(&annotation.descriptor);
            catalog.annotation_retention(name) == retention
                && catalog
                    .annotation_targets(name)
                    .is_some_and(|targets| targets.iter().any(|target| target == "TYPE_USE"))
        })
        .map(
            |annotation| crate::classfile::writer::TypeAnnotationMetadata {
                target,
                parameter: parameter as u16,
                array_depth,
                path: Vec::new(),
                annotation: annotation_metadata(annotation, catalog, owner),
            },
        )
        .collect()
}

fn gen_fields(writer: &mut ClassFileWriter, type_decl: &TypeDecl, catalog: &ClassCatalog) {
    for field in &type_decl.fields {
        emit_annotations(
            writer,
            Some((true, field.name.to_string(), field.ty.descriptor())),
            &field.annotations,
            catalog,
            type_decl.name.as_str(),
        );
        for (retention, attribute) in [
            ("RUNTIME", "RuntimeVisibleTypeAnnotations"),
            ("CLASS", "RuntimeInvisibleTypeAnnotations"),
        ] {
            let values = type_annotation_entries(
                &field.annotations,
                0x13,
                0,
                &field.ty,
                retention,
                catalog,
                type_decl.name.as_str(),
            );
            if !values.is_empty() {
                writer.visit_annotation_attribute(
                    Some((true, field.name.to_string(), field.ty.descriptor())),
                    attribute,
                    crate::classfile::writer::AnnotationAttributeData::TypeAnnotations(values),
                );
            }
        }
        let descriptor = field.ty.descriptor();
        let mut fw = writer.visit_field(field.access_flags, &field.name, &descriptor);
        if let Some(value) = catalog.constant_value(type_decl.name.as_str(), field.name.as_str()) {
            fw.visit_constant(value);
        }
        if let Some(signature) = &field.generic_signature {
            fw.visit_signature(signature);
        }
        fw.visit_end(writer);
    }
}

pub(super) fn gen_assertions_disabled_field(writer: &mut ClassFileWriter) {
    let fw = writer.visit_field(
        crate::classfile::ACC_STATIC
            | crate::classfile::ACC_FINAL
            | crate::classfile::ACC_SYNTHETIC,
        ASSERTIONS_DISABLED_FIELD,
        "Z",
    );
    fw.visit_end(writer);
}

pub(super) fn emit_assertions_disabled_init(mw: &mut crate::classfile::MethodWriter, owner: &str, status_owner: &str) {
    mw.visit_ldc_insn_type(status_owner);
    mw.visit_method_insn(
        opcodes::INVOKEVIRTUAL,
        "java/lang/Class",
        "desiredAssertionStatus",
        "()Z",
        false,
    );
    let enabled_label = crate::classfile::Label::new();
    let end_label = crate::classfile::Label::new();
    mw.visit_jump_insn(opcodes::IFNE, enabled_label);
    mw.visit_insn(opcodes::ICONST_1);
    mw.visit_jump_insn(opcodes::GOTO, end_label);
    mw.visit_label(enabled_label);
    mw.visit_insn(opcodes::ICONST_0);
    mw.visit_label(end_label);
    mw.visit_field_insn(
        opcodes::PUTSTATIC,
        owner,
        ASSERTIONS_DISABLED_FIELD,
        "Z",
    );
}

fn type_decl_uses_assertions(type_decl: &TypeDecl) -> bool {
    type_decl
        .methods
        .iter()
        .any(|method| body_uses_assertions(&method.body))
        || type_decl
            .initializers
            .iter()
            .any(|init| body_uses_assertions(&init.body))
        || type_decl
            .fields
            .iter()
            .any(|field| body_uses_assertions(&field.body))
}

fn body_uses_assertions(body: &Body) -> bool {
    body.stmts
        .iter()
        .any(|(_, stmt)| matches!(stmt, Stmt::Assert { .. }))
}

#[derive(Default)]
struct InitializerLambdas {
    fields: Vec<LambdaTable>,
    blocks: Vec<LambdaTable>,
}

fn enclosing_parameter_depth(catalog: &ClassCatalog, owner: &str) -> usize {
    let mut owner = owner.to_owned();
    let mut depth = 0usize;
    let mut seen = HashSet::new();
    while seen.insert(owner.clone()) {
        let Some(outer) = catalog.type_enclosing_instance(&owner) else { break; };
        depth += 1;
        owner = outer.internal_name();
    }
    depth.saturating_sub(1)
}

fn emit_method_parameters(writer: &mut ClassFileWriter, declaration: &TypeDecl,
    method: &MethodDecl, catalog: &ClassCatalog) {
    if writer.major_version() < 52 || method.params.is_empty() { return; }
    // Java 8 runtimes reject unnamed MethodParameters entries. Match javac 8's
    // omission without -parameters; named entries remain valid on both JDKs.
    if writer.major_version() == 52 && !writer.method_parameter_names() { return; }
    let constructor = method.name == INIT_METHOD;
    let canonical = constructor && declaration.kind == TypeDeclKind::Record
        && method.signature.params.iter().map(Ty::descriptor)
            .eq(declaration.record_components.iter().map(|component| component.ty.descriptor()));
    let enum_value_of = declaration.kind == TypeDeclKind::Enum && method.name == "valueOf"
        && method.params.len() == 1 && method.params[0].ty == Ty::string()
        && method.signature.return_type.internal_name() == declaration.name.as_str();
    if !writer.method_parameter_names() && !constructor && !enum_value_of { return; }
    let named = writer.method_parameter_names() || canonical;
    let parameters = method.params.iter().enumerate().map(|(index, parameter)| {
        let mut name = parameter.metadata_name.unwrap_or(parameter.name).to_string();
        let mut flags = parameter.metadata_flags | if parameter.is_final { 0x0010 } else { 0 };
        if constructor && declaration.kind == TypeDeclKind::Enum && index < 2 {
            flags |= 0x1000;
            name = if index == 0 { "$enum$name" } else { "$enum$ordinal" }.to_owned();
        } else if enum_value_of {
            flags |= 0x8000;
        } else if constructor && let Some(info) = &declaration.anonymous {
            if let Some(outer) = &info.outer_this && outer.field_name == parameter.name {
                let captured_outer = outer.ty.internal_name() != info.enclosing_class.as_str();
                flags |= 0x0010 | if captured_outer || info.is_member
                    && declaration.access_flags & crate::classfile::ACC_PRIVATE != 0 { 0x1000 } else { 0x8000 };
                if parameter.metadata_name.is_none() {
                    let depth = enclosing_parameter_depth(catalog,
                        if captured_outer { info.enclosing_class.as_str() } else { declaration.name.as_str() });
                    name = format!("{}this${depth}", if captured_outer { "val$" } else { "" });
                }
            } else if let Some(capture) = info.captured_locals.iter().find(|capture| capture.name == parameter.name) {
                flags |= 0x1010;
                if parameter.metadata_name.is_none() && capture.source_name.is_none() {
                    name = format!("val${name}");
                }
            }
        }
        (named.then_some(name), flags)
    }).collect::<Vec<_>>();
    if named || parameters.iter().any(|(_, flags)| flags & 0x9000 != 0) {
        writer.visit_annotation_attribute(Some((false, method.name.to_string(), method.signature.descriptor())),
            "MethodParameters", crate::classfile::writer::AnnotationAttributeData::MethodParameters(parameters));
    }
}

fn gen_method(
    writer: &mut ClassFileWriter,
    type_decl: &TypeDecl,
    method: &MethodDecl,
    super_name: &str,
    catalog: &ClassCatalog,
    lambdas: &LambdaTable,
    bridges: Option<&Rc<RefCell<NestBridgeTable>>>,
    initializer_lambdas: &InitializerLambdas,
    members: &ClassMemberTables<'_>,
) {
    let descriptor = method.signature.descriptor();
    let member = Some((false, method.name.to_string(), descriptor.clone()));
    emit_annotations(
        writer,
        member.clone(),
        &method.annotations,
        catalog,
        type_decl.name.as_str(),
    );
    use crate::classfile::writer::AnnotationAttributeData;
    emit_method_parameters(writer, type_decl, method, catalog);
    for (retention, attribute) in [
        ("RUNTIME", "RuntimeVisibleParameterAnnotations"),
        ("CLASS", "RuntimeInvisibleParameterAnnotations"),
    ] {
        let parameters = method
            .params
            .iter()
            .map(|param| {
                pack_repeatable_annotations(&param.annotations, catalog)
                    .iter()
                    .filter(|annotation| {
                        catalog.annotation_retention(strip_class_descriptor(&annotation.descriptor))
                            == retention
                    })
                    .filter(|annotation| {
                        catalog
                            .annotation_targets(strip_class_descriptor(&annotation.descriptor))
                            .is_none_or(|targets| {
                                targets.iter().any(|target| target == "PARAMETER")
                            })
                    })
                    .map(|annotation| {
                        annotation_metadata(annotation, catalog, type_decl.name.as_str())
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        if parameters.iter().any(|annotations| !annotations.is_empty()) {
            writer.visit_annotation_attribute(
                member.clone(),
                attribute,
                AnnotationAttributeData::Parameters(parameters),
            );
        }
    }
    for (retention, attribute) in [
        ("RUNTIME", "RuntimeVisibleTypeAnnotations"),
        ("CLASS", "RuntimeInvisibleTypeAnnotations"),
    ] {
        let mut values = if method.signature.return_type != Ty::Void {
            type_annotation_entries(
                &method.annotations,
                0x14,
                0,
                &method.signature.return_type,
                retention,
                catalog,
                type_decl.name.as_str(),
            )
        } else {
            Vec::new()
        };
        for entry in &method.type_annotations {
            for annotation in pack_repeatable_annotations(&entry.annotations, catalog) {
                let name = strip_class_descriptor(&annotation.descriptor);
                let allowed_target = if matches!(entry.target, 0x00 | 0x01) {
                    catalog.annotation_targets(name).is_some_and(|targets| {
                        targets
                            .iter()
                            .any(|t| t == "TYPE_PARAMETER" || t == "TYPE_USE")
                    })
                } else {
                    catalog
                        .annotation_targets(name)
                        .is_some_and(|targets| targets.iter().any(|t| t == "TYPE_USE"))
                };
                if catalog.annotation_retention(name) == retention && allowed_target {
                    values.push(crate::classfile::writer::TypeAnnotationMetadata {
                        target: entry.target,
                        parameter: entry.parameter,
                        array_depth: 0,
                        path: entry.path.clone(),
                        annotation: annotation_metadata(
                            &annotation,
                            catalog,
                            type_decl.name.as_str(),
                        ),
                    });
                }
            }
        }
        for (index, param) in method.params.iter().enumerate() {
            values.extend(type_annotation_entries(
                &param.annotations,
                0x16,
                index as u8,
                &param.ty,
                retention,
                catalog,
                type_decl.name.as_str(),
            ));
            for (path, annotations) in &param.type_annotations {
                for annotation in pack_repeatable_annotations(annotations, catalog) {
                    let name = strip_class_descriptor(&annotation.descriptor);
                    if catalog.annotation_retention(name) == retention
                        && catalog
                            .annotation_targets(name)
                            .is_some_and(|targets| targets.iter().any(|t| t == "TYPE_USE"))
                    {
                        values.push(crate::classfile::writer::TypeAnnotationMetadata {
                            target: 0x16,
                            parameter: index as u16,
                            array_depth: 0,
                            path: path.clone(),
                            annotation: annotation_metadata(
                                &annotation,
                                catalog,
                                type_decl.name.as_str(),
                            ),
                        });
                    }
                }
            }
        }
        if !values.is_empty() {
            writer.visit_annotation_attribute(
                member.clone(),
                attribute,
                AnnotationAttributeData::TypeAnnotations(values),
            );
        }
    }
    if let Some(value) = &method.annotation_default {
        writer.visit_annotation_attribute(
            member,
            "AnnotationDefault",
            AnnotationAttributeData::Default(annotation_value_metadata(
                value,
                Some(&method.signature.return_type),
                catalog,
                type_decl.name.as_str(),
            )),
        );
    }
    let mut mw = writer.visit_method(method.access_flags, &method.name, &descriptor);
    if let Some(signature) = &method.generic_signature {
        mw.visit_signature(signature);
    }
    for exception in &method.throws {
        mw.visit_exception(&exception.internal_name());
    }

    if matches!(type_decl.kind, TypeDeclKind::Record)
        && method.source_line.is_none()
        && method.root_block.is_none()
        && matches!(method.name.as_str(), "equals" | "hashCode" | "toString")
    {
        gen_record_object_method(&mut mw, type_decl, method);
    } else if matches!(type_decl.kind, TypeDeclKind::Enum)
        && method.name == "values"
        && method.root_block.is_none()
    {
        gen_enum_values_method(&mut mw, type_decl);
    } else if matches!(type_decl.kind, TypeDeclKind::Enum)
        && method.name == "valueOf"
        && method.root_block.is_none()
    {
        gen_enum_value_of_method(&mut mw, type_decl);
    } else if method_has_code(method)
        && let Some(block) = &method.root_block
    {
        mw.visit_code();
        if method.name == INIT_METHOD && let Some(line) = method.source_line.or(type_decl.source_line) {
            let start = crate::classfile::Label::new();
            mw.visit_label(start);
            mw.visit_line_number(line, start);
        }
        let mut ctx = CodegenCtx::with_class_members(writer, type_decl.name, catalog, members);
        ctx.set_super_name(ustr::Ustr::from(super_name));
        ctx.set_anonymous_info(type_decl.anonymous.as_ref());
        ctx.lambdas = lambdas.clone();
        ctx.bridges = bridges.cloned();
        ctx.begin_method(method);
        declare_method_locals(&mut mw, type_decl, method);
        let explicit = if method.name == INIT_METHOD {
            block
                .stmts
                .first()
                .and_then(|stmt| match method.body.stmts[*stmt] {
                    Stmt::Expr(expr) => match &method.body.exprs[expr] {
                        Expr::ConstructorCall { owner, .. } => Some((expr, owner.clone())),
                        _ => None,
                    },
                    _ => None,
                })
        } else {
            None
        };
        if method.name == INIT_METHOD {
            gen_capture_field_initializers(&mut mw, &ctx, method);
        }
        if let Some((expr, owner)) = explicit {
            crate::bytecode::expr_gen::gen_expr(&mut mw, &mut ctx, &method.body, expr);
            let completes = owner.internal_name() == type_decl.name.as_str()
                || emit_instance_field_initializers(&mut mw, &mut ctx, type_decl, initializer_lambdas);
            let remaining = Block {
                stmts: block.stmts[1..].to_vec(),
            };
            if completes { crate::bytecode::method_gen::gen_method_body(
                &mut mw,
                &mut ctx,
                &method.body,
                &remaining,
            ); }
        } else {
            gen_constructor_prelude(&mut mw, &mut ctx, method);
            let completes = method.name != INIT_METHOD
                || emit_instance_field_initializers(&mut mw, &mut ctx, type_decl, initializer_lambdas);
            if completes {
                crate::bytecode::method_gen::gen_method_body(&mut mw, &mut ctx, &method.body, block);
            }
        }
        mw.visit_maxs(0, 0);
    }

    mw.visit_end(writer);
}

fn gen_record_object_method(
    mw: &mut crate::classfile::MethodWriter,
    decl: &TypeDecl,
    method: &MethodDecl,
) {
    use crate::classfile::writer::{BootstrapArgument, Handle};
    let mut arguments = vec![
        BootstrapArgument::Class(decl.name.to_string()),
        BootstrapArgument::String(
            decl.record_components
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(";"),
        ),
    ];
    arguments.extend(decl.record_components.iter().map(|component| {
        BootstrapArgument::Handle(Handle {
            reference_kind: rust_asm::constants::REF_GET_FIELD,
            owner: decl.name.to_string(),
            name: component.name.to_string(),
            descriptor: component.ty.descriptor(),
            is_interface: false,
        })
    }));
    let bootstrap = Handle {
        reference_kind: rust_asm::constants::REF_INVOKE_STATIC,
        owner: "java/lang/runtime/ObjectMethods".to_owned(),
        name: "bootstrap".to_owned(),
        descriptor: "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/TypeDescriptor;Ljava/lang/Class;Ljava/lang/String;[Ljava/lang/invoke/MethodHandle;)Ljava/lang/Object;".to_owned(),
        is_interface: false,
    };
    mw.visit_code();
    mw.visit_var_insn(rust_asm::opcodes::ALOAD, 0);
    if method.name == "equals" {
        mw.visit_var_insn(rust_asm::opcodes::ALOAD, 1);
    }
    let descriptor = method.signature.descriptor();
    let dynamic_descriptor = format!("(L{};{}", decl.name, &descriptor[1..]);
    mw.visit_invoke_dynamic_insn(
        method.name.as_str(),
        &dynamic_descriptor,
        bootstrap,
        &arguments,
    );
    mw.visit_insn(crate::bytecode::local_var::return_opcode(
        &method.signature.return_type,
    ));
    mw.visit_maxs(0, 0);
}

fn gen_static_initializer(
    writer: &mut ClassFileWriter,
    type_decl: &TypeDecl,
    catalog: &ClassCatalog,
    bridges: Option<&Rc<RefCell<NestBridgeTable>>>,
    uses_assertions: bool,
    initializer_lambdas: &InitializerLambdas,
    members: &ClassMemberTables<'_>,
) {
    if !has_static_field_initializers(type_decl, catalog)
        && !matches!(type_decl.kind, TypeDeclKind::Enum)
        && !uses_assertions
        && !type_decl.initializers.iter().any(|init| init.is_static)
    {
        return;
    }

    let mut mw = writer.visit_method(crate::classfile::ACC_STATIC, CLINIT_METHOD, "()V");
    mw.visit_code();
    let mut ctx = CodegenCtx::with_class_members(writer, type_decl.name, catalog, members);
    ctx.set_anonymous_info(type_decl.anonymous.as_ref());
    ctx.bridges = bridges.cloned();
    if uses_assertions {
        let owner = bridges.map(|bridges| bridges.borrow_mut().assertions_owner(catalog, type_decl.name.as_str()))
            .unwrap_or_else(|| type_decl.name.to_string());
        if owner != type_decl.name.as_str() {
            mw.visit_field_insn(opcodes::GETSTATIC, &owner, ASSERTIONS_DISABLED_FIELD, "Z");
            mw.visit_insn(opcodes::POP);
        } else {
            let status_owner = bridges.map(|bridges| bridges.borrow().assertion_status_owner().to_owned())
                .unwrap_or_else(|| owner.clone());
            emit_assertions_disabled_init(&mut mw, &owner, &status_owner);
        }
    }
    if emit_field_initializers(&mut mw, &mut ctx, type_decl, true, initializer_lambdas) {
        mw.visit_insn(opcodes::RETURN);
    }
    mw.visit_maxs(0, 0);
    mw.visit_end(writer);
}

fn gen_enum_values_method(mw: &mut crate::classfile::MethodWriter, type_decl: &TypeDecl) {
    mw.visit_code();
    let array_descriptor = enum_array_descriptor(type_decl);
    mw.visit_field_insn(
        opcodes::GETSTATIC,
        type_decl.name.as_str(),
        enum_values_field_name(type_decl),
        &array_descriptor,
    );
    mw.visit_method_insn(
        opcodes::INVOKEVIRTUAL,
        &array_descriptor,
        "clone",
        "()Ljava/lang/Object;",
        false,
    );
    mw.visit_type_insn(opcodes::CHECKCAST, &array_descriptor);
    mw.visit_insn(opcodes::ARETURN);
    mw.visit_maxs(0, 0);
}

fn gen_enum_value_of_method(mw: &mut crate::classfile::MethodWriter, type_decl: &TypeDecl) {
    mw.visit_code();
    mw.visit_ldc_insn_type(type_decl.name.as_str());
    mw.visit_var_insn(opcodes::ALOAD, 0);
    mw.visit_method_insn(
        opcodes::INVOKESTATIC,
        "java/lang/Enum",
        "valueOf",
        "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;",
        false,
    );
    mw.visit_type_insn(opcodes::CHECKCAST, type_decl.name.as_str());
    mw.visit_insn(opcodes::ARETURN);
    mw.visit_maxs(0, 0);
}

fn emit_enum_values_initializer(mw: &mut crate::classfile::MethodWriter, type_decl: &TypeDecl) {
    mw.visit_method_insn(
        opcodes::INVOKESTATIC,
        type_decl.name.as_str(),
        &enum_values_helper_name(type_decl),
        &format!("(){}", enum_array_descriptor(type_decl)),
        false,
    );
    mw.visit_field_insn(
        opcodes::PUTSTATIC,
        type_decl.name.as_str(),
        enum_values_field_name(type_decl),
        &enum_array_descriptor(type_decl),
    );
}

fn enum_values_field_name(decl: &TypeDecl) -> &str {
    decl.fields
        .iter()
        .find(|field| {
            field.access_flags & crate::classfile::ACC_SYNTHETIC != 0
                && field.ty == Ty::Array(Box::new(Ty::Class(decl.name)))
        })
        .map(|field| field.name.as_str())
        .unwrap_or("$VALUES")
}

fn enum_values_helper_name(type_decl: &TypeDecl) -> String {
    let mut name = "$values".to_string();
    while type_decl
        .methods
        .iter()
        .any(|method| method.name.as_str() == name && method.params.is_empty())
    {
        name.push('$');
    }
    name
}

fn gen_enum_values_helper(writer: &mut ClassFileWriter, type_decl: &TypeDecl) {
    let mut mw = writer.visit_method(
        crate::classfile::ACC_PRIVATE
            | crate::classfile::ACC_STATIC
            | crate::classfile::ACC_SYNTHETIC,
        &enum_values_helper_name(type_decl),
        &format!("(){}", enum_array_descriptor(type_decl)),
    );
    mw.visit_code();
    let constants = enum_constant_fields(type_decl);
    mw.visit_ldc_insn_int(constants.len() as i32);
    mw.visit_type_insn(opcodes::ANEWARRAY, type_decl.name.as_str());
    for (index, field) in constants.iter().enumerate() {
        mw.visit_insn(opcodes::DUP);
        mw.visit_ldc_insn_int(index as i32);
        mw.visit_field_insn(
            opcodes::GETSTATIC,
            type_decl.name.as_str(),
            field.name.as_str(),
            &field.ty.descriptor(),
        );
        mw.visit_insn(opcodes::AASTORE);
    }
    mw.visit_insn(opcodes::ARETURN);
    mw.visit_maxs(0, 0);
    mw.visit_end(writer);
}

fn enum_constant_fields(type_decl: &TypeDecl) -> Vec<&FieldDecl> {
    type_decl
        .fields
        .iter()
        .filter(|field| field.access_flags & crate::classfile::ACC_ENUM != 0)
        .collect()
}

fn enum_array_descriptor(type_decl: &TypeDecl) -> String {
    format!("[L{};", type_decl.name)
}

fn declare_method_locals(
    mw: &mut crate::classfile::MethodWriter,
    type_decl: &TypeDecl,
    method: &MethodDecl,
) {
    let mut slot = 0;
    if method.access_flags & crate::classfile::ACC_STATIC == 0 {
        mw.visit_local_variable("this", &type_decl.declared_ty().descriptor(), slot);
        slot += 1;
    }

    for param in &method.params {
        mw.visit_local_variable(param.name.as_str(), &param.ty.erasure().descriptor(), slot);
        slot += param.ty.size() as u16;
    }
}

fn gen_constructor_prelude(
    mw: &mut crate::classfile::MethodWriter,
    ctx: &mut CodegenCtx,
    method: &MethodDecl,
) {
    if method.name != INIT_METHOD {
        return;
    }
    let mut body = Body::default();
    let (owner, args) = if let Some(call) = &method.constructor_call {
        let args = method
            .params
            .iter()
            .skip(call.arg_offset)
            .take(call.params.len())
            .map(|param| {
                let id = body.exprs.alloc(Expr::Ident(param.name));
                body.expr_types.insert(id, param.ty.clone());
                id
            })
            .collect();
        (call.owner.clone(), args)
    } else {
        (Ty::Class(ctx.super_name), vec![])
    };
    let enclosing_instance = method.constructor_call.as_ref().and_then(|call| {
        let param = method.params.iter().take(call.arg_offset)
            .find(|param| param.name.as_str() == "$superOuter")?;
        let expr = body.exprs.alloc(Expr::Ident(param.name));
        body.expr_types.insert(expr, param.ty.clone());
        Some(expr)
    });
    let expr = body.exprs.alloc(Expr::ConstructorCall {
        owner,
        args,
        enclosing_instance,
    });
    crate::bytecode::expr_gen::gen_expr(mw, ctx, &body, expr);
}

fn gen_capture_field_initializers(
    mw: &mut crate::classfile::MethodWriter,
    ctx: &CodegenCtx,
    method: &MethodDecl,
) {
    if let Some(outer_this) = &ctx.outer_this {
        let index = method.params.iter().position(|param| param.name == outer_this.field_name)
            .expect("enclosing instance constructor parameter");
        let slot = 1 + method.params[..index].iter().map(|param| param.ty.size() as u16).sum::<u16>();
        mw.visit_var_insn(opcodes::ALOAD, 0);
        mw.visit_var_insn(opcodes::ALOAD, slot);
        mw.visit_field_insn(
            opcodes::PUTFIELD,
            ctx.class_name.as_str(),
            outer_this.field_name.as_str(),
            &outer_this.ty.descriptor(),
        );
    }
    let mut slot = 1u16;
    for param in &method.params {
        if ctx
            .captured_locals
            .iter()
            .any(|capture| capture.name == param.name)
        {
            mw.visit_var_insn(opcodes::ALOAD, 0);
            mw.visit_var_insn(crate::bytecode::local_var::load_opcode(&param.ty), slot);
            mw.visit_field_insn(
                opcodes::PUTFIELD,
                ctx.class_name.as_str(),
                param.name.as_str(),
                &param.ty.descriptor(),
            );
        }
        slot += param.ty.size() as u16;
    }
}

fn method_has_code(method: &MethodDecl) -> bool {
    method.access_flags & (crate::classfile::ACC_ABSTRACT | crate::classfile::ACC_NATIVE) == 0
}

fn class_access_flags(type_decl: &TypeDecl) -> u16 {
    let mut access = type_decl.access_flags
        & !(crate::classfile::ACC_PRIVATE
            | crate::classfile::ACC_PROTECTED
            | crate::classfile::ACC_STATIC);
    // JVM class access has no protected level. The original source access is
    // retained by InnerClasses, while subclasses in other packages must still
    // be able to link to a protected member type.
    if type_decl.access_flags & crate::classfile::ACC_PROTECTED != 0 {
        access |= crate::classfile::ACC_PUBLIC;
    }
    if matches!(
        type_decl.kind,
        TypeDeclKind::Class | TypeDeclKind::Record | TypeDeclKind::Enum
    ) {
        access | crate::classfile::ACC_SUPER
    } else {
        access
    }
}

fn super_name(type_decl: &TypeDecl) -> String {
    type_decl
        .super_class
        .as_ref()
        .map(|ty| ty.internal_name())
        .unwrap_or_else(|| OBJECT_CLASS.to_string())
}

fn interface_names(type_decl: &TypeDecl) -> Vec<String> {
    type_decl
        .interfaces
        .iter()
        .map(|ty| ty.internal_name())
        .collect()
}

fn needs_default_constructor(type_decl: &TypeDecl) -> bool {
    matches!(type_decl.kind, TypeDeclKind::Class)
        && !type_decl
            .methods
            .iter()
            .any(|method| method.name == INIT_METHOD)
}

fn has_static_field_initializers(type_decl: &TypeDecl, catalog: &ClassCatalog) -> bool {
    type_decl.fields.iter().any(|field| {
        field.access_flags & crate::classfile::ACC_STATIC != 0
            && field.initializer.is_some()
            && catalog
                .constant_value(type_decl.name.as_str(), field.name.as_str())
                .is_none()
    })
}

fn gen_default_constructor(
    writer: &mut ClassFileWriter,
    type_decl: &TypeDecl,
    super_name: &str,
    catalog: &ClassCatalog,
    bridges: Option<&Rc<RefCell<NestBridgeTable>>>,
    initializer_lambdas: &InitializerLambdas,
    members: &ClassMemberTables<'_>,
) {
    // The default constructor has the same access level as its class (JLS 8.8.9).
    let access = crate::classfile::AccessLevel::from_flags(type_decl.access_flags).flags();
    let mut mw = writer.visit_method(access, INIT_METHOD, "()V");
    mw.visit_code();
    if let Some(line) = type_decl.source_line {
        let start = crate::classfile::Label::new();
        mw.visit_label(start);
        mw.visit_line_number(line, start);
    }
    mw.visit_local_variable("this", &type_decl.declared_ty().descriptor(), 0);
    let mut ctx = CodegenCtx::with_class_members(writer, type_decl.name, catalog, members);
    ctx.next_local = 1;
    ctx.set_super_name(ustr::Ustr::from(super_name));
    ctx.set_anonymous_info(type_decl.anonymous.as_ref());
    ctx.bridges = bridges.cloned();
    mw.visit_var_insn(opcodes::ALOAD, 0);
    ctx.emit_constructor_invoke(&mut mw, super_name, "()V");
    if emit_instance_field_initializers(&mut mw, &mut ctx, type_decl, initializer_lambdas) {
        mw.visit_insn(opcodes::RETURN);
    }
    mw.visit_maxs(0, 0);
    mw.visit_end(writer);
}

fn emit_instance_field_initializers(
    mw: &mut crate::classfile::MethodWriter,
    ctx: &mut CodegenCtx,
    decl: &TypeDecl,
    initializer_lambdas: &InitializerLambdas,
) -> bool {
    emit_field_initializers(mw, ctx, decl, false, initializer_lambdas)
}

fn emit_field_initializers(
    mw: &mut crate::classfile::MethodWriter,
    ctx: &mut CodegenCtx,
    decl: &TypeDecl,
    is_static: bool,
    initializer_lambdas: &InitializerLambdas,
) -> bool {
    let mut enum_values_done = !is_static || !matches!(decl.kind, TypeDeclKind::Enum);
    for index in 0..=decl.fields.len() {
        // javac initializes the synthetic enum array before user static members.
        if !enum_values_done
            && decl
                .fields
                .get(index)
                .is_none_or(|field| field.access_flags & crate::classfile::ACC_ENUM == 0)
        {
            emit_enum_values_initializer(mw, decl);
            enum_values_done = true;
        }
        for (init_index, init) in decl
            .initializers
            .iter()
            .enumerate()
            .filter(|(_, init)| init.before_field == index && init.is_static == is_static)
        {
            let lambdas = std::mem::replace(
                &mut ctx.lambdas,
                initializer_lambdas.blocks[init_index].clone(),
            );
            let locals = ctx.locals.clone();
            let types = ctx.local_types.clone();
            let constants = ctx.local_constants.clone();
            let mut completes = true;
            for stmt in &init.block.stmts {
                crate::bytecode::stmt_gen::gen_stmt(mw, ctx, &init.body, *stmt);
                if crate::bytecode::stmt_gen::stmt_definitely_exits(ctx, &init.body, *stmt) {
                    completes = false;
                    break;
                }
            }
            ctx.locals = locals;
            ctx.local_types = types;
            ctx.local_constants = constants;
            ctx.lambdas = lambdas;
            if !completes { return false; }
        }
        let Some(field) = decl.fields.get(index) else {
            continue;
        };
        if (field.access_flags & crate::classfile::ACC_STATIC != 0) != is_static {
            continue;
        }
        let Some(initializer) = field.initializer else {
            continue;
        };
        if is_static
            && ctx
                .catalog
                .constant_value(ctx.class_name.as_str(), field.name.as_str())
                .is_some()
        {
            continue;
        }
        let spill_receiver =
            !is_static && crate::bytecode::expr_gen::contains_switch(&field.body, initializer);
        if !is_static && !spill_receiver {
            mw.visit_var_insn(opcodes::ALOAD, 0);
        }
        let lambdas =
            std::mem::replace(&mut ctx.lambdas, initializer_lambdas.fields[index].clone());
        crate::bytecode::expr_gen::gen_expr_as(mw, ctx, &field.body, initializer, &field.ty);
        ctx.lambdas = lambdas;
        if spill_receiver {
            let slot = ctx.alloc_temp(&field.ty);
            mw.visit_var_insn(crate::bytecode::local_var::store_opcode(&field.ty), slot);
            mw.visit_var_insn(opcodes::ALOAD, 0);
            mw.visit_var_insn(crate::bytecode::local_var::load_opcode(&field.ty), slot);
        }
        mw.visit_field_insn(
            if is_static {
                opcodes::PUTSTATIC
            } else {
                opcodes::PUTFIELD
            },
            ctx.class_name.as_str(),
            field.name.as_str(),
            &field.ty.descriptor(),
        );
    }
    true
}

fn gen_bridge_methods(
    writer: &mut ClassFileWriter,
    type_decl: &TypeDecl,
    super_name: &str,
    interfaces: &[String],
    catalog: &ClassCatalog,
) -> std::collections::HashSet<(String, String)> {
    let mut existing: std::collections::HashSet<(String, String)> = type_decl
        .methods
        .iter()
        .map(|m| (m.name.to_string(), m.signature.descriptor()))
        .collect();
    let mut parents = vec![super_name.to_string()];
    parents.extend(interfaces.iter().cloned());

    for method in &type_decl.methods {
        if method.name == INIT_METHOD
            || method.name == CLINIT_METHOD
            || method.access_flags & (crate::classfile::ACC_STATIC | crate::classfile::ACC_PRIVATE)
                != 0
        {
            continue;
        }
        if method.access_flags & crate::classfile::ACC_ABSTRACT != 0
            && type_decl.kind != TypeDeclKind::Interface
        {
            continue;
        }
        let own_desc = method.signature.descriptor();
        let own_params: Vec<Ty> = method.params.iter().map(|p| p.ty.erasure()).collect();
        let own_ret = method.signature.return_type.erasure();

        for parent in &parents {
            for super_m in catalog.methods_in_hierarchy(parent, method.name.as_str()) {
                if super_m.access_flags & crate::classfile::ACC_STATIC != 0
                    || super_m.descriptor == own_desc
                    || existing.contains(&(method.name.to_string(), super_m.descriptor.clone()))
                {
                    continue;
                }
                let owner_ty = type_decl.declared_ty_in(catalog);
                let inherited =
                    catalog.instantiate(super_m.clone(), Some(&owner_ty), &[]);
                let reordered = generic_override_equivalent(
                    method,
                    &super_m,
                    &owner_ty,
                    catalog,
                );
                if !reordered
                    && !inherited
                        .params
                        .iter()
                        .map(Ty::erasure)
                        .eq(own_params.iter().cloned())
                {
                    continue;
                }
                let Some(super_sig) = crate::ty::descriptor::method_descriptor_to_sig(
                    method.name.as_str(),
                    &super_m.descriptor,
                ) else {
                    continue;
                };
                if !reordered
                    && !is_bridge_compatible(
                        catalog,
                        &own_params,
                        &own_ret,
                        &super_sig.params,
                        &super_sig.return_type,
                    )
                {
                    continue;
                }
                existing.insert((method.name.to_string(), super_m.descriptor.clone()));
                emit_bridge_method(
                    writer,
                    type_decl.name.as_str(),
                    method.name.as_str(),
                    &own_desc,
                    &own_params,
                    &method.params.iter().map(|parameter| (
                        Some(parameter.metadata_name.unwrap_or(parameter.name)),
                        parameter.metadata_flags | if parameter.is_final { 0x0010 } else { 0 },
                    )).collect::<Vec<_>>(),
                    &super_sig.params,
                    &super_sig.return_type,
                    &super_m.descriptor,
                    type_decl.kind == TypeDeclKind::Interface,
                    catalog,
                );
            }
        }
    }
    if type_decl.kind == TypeDeclKind::Interface {
        return existing;
    }
    let owner_ty = type_decl.declared_ty_in(catalog);
    let hierarchy = catalog
        .lookup_order(type_decl.name.as_str())
        .into_iter()
        .flat_map(|owner| catalog.declared_methods(owner.as_str()))
        .collect::<Vec<_>>();
    for required in hierarchy.iter().filter(|m| {
        (m.is_interface || m.access_flags & crate::classfile::ACC_ABSTRACT != 0)
            && m.access_flags
                & (crate::classfile::ACC_STATIC
                    | crate::classfile::ACC_PRIVATE
                    | crate::classfile::ACC_BRIDGE)
                == 0
    }) {
        if existing.contains(&(required.name.clone(), required.descriptor.clone())) {
            continue;
        }
        if hierarchy.iter().any(|inherited| {
            !inherited.is_interface
                && inherited.name == required.name
                && inherited.descriptor == required.descriptor
                && inherited.access_flags & crate::classfile::ACC_PUBLIC != 0
                && inherited.access_flags
                    & (crate::classfile::ACC_ABSTRACT | crate::classfile::ACC_STATIC)
                    == 0
        }) {
            // The binary parent already supplies this exact descriptor.
            // Re-emitting it changes getDeclaredMethods() unnecessarily.
            continue;
        }
        let expected = catalog.instantiate(required.clone(), Some(&owner_ty), &[]);
        let Some(implementation) = hierarchy
            .iter()
            .filter(|m| {
                !m.is_interface
                    && m.name == required.name
                    && m.access_flags & crate::classfile::ACC_PUBLIC != 0
                    && m.access_flags
                        & (crate::classfile::ACC_STATIC
                            | crate::classfile::ACC_ABSTRACT
                            | crate::classfile::ACC_BRIDGE)
                        == 0
            })
            .find(|m| {
                let actual = catalog.instantiate((*m).clone(), Some(&owner_ty), &[]);
                actual
                    .params
                    .iter()
                    .map(Ty::erasure)
                    .eq(expected.params.iter().map(Ty::erasure))
                    && is_erased_subtype(
                        catalog,
                        &actual.return_ty.erasure(),
                        &expected.return_ty.erasure(),
                    )
            })
        else {
            continue;
        };
        if implementation.descriptor == required.descriptor {
            continue;
        }
        let Some(actual) = crate::ty::descriptor::method_descriptor_to_sig(
            &implementation.name,
            &implementation.descriptor,
        ) else {
            continue;
        };
        let Some(expected) =
            crate::ty::descriptor::method_descriptor_to_sig(&required.name, &required.descriptor)
        else {
            continue;
        };
        existing.insert((required.name.clone(), required.descriptor.clone()));
        emit_bridge_method(
            writer,
            type_decl.name.as_str(),
            &required.name,
            &implementation.descriptor,
            &actual.params,
            &catalog.method_parameter_metadata(implementation),
            &expected.params,
            &expected.return_type,
            &required.descriptor,
            false,
            catalog,
        );
    }
    existing
}

fn generic_override_equivalent(
    method: &MethodDecl,
    inherited: &crate::call_resolver::MethodRef,
    receiver: &Ty,
    catalog: &ClassCatalog,
) -> bool {
    let own = &method.signature.type_params;
    let parent = catalog.function_type_parameters(receiver, inherited);
    if own.is_empty() || own.len() != parent.len() {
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
    let left = rename(own);
    let right = rename(&parent);
    let actual = catalog.instantiate(inherited.clone(), Some(receiver), &[]);
    if !method
        .signature
        .params
        .iter()
        .map(|p| crate::ty::generic::substitute(p, &left))
        .eq(actual
            .params
            .iter()
            .map(|p| crate::ty::generic::substitute(p, &right)))
    {
        return false;
    }
    own.iter().zip(&parent).all(|(a, b)| {
        let normalized = |bounds: &[Ty], rename: &HashMap<crate::ty::TypeVariableId, Ty>| {
            if bounds.is_empty() {
                vec![Ty::object()]
            } else {
                bounds
                    .iter()
                    .map(|t| crate::ty::generic::substitute(t, rename))
                    .collect::<Vec<_>>()
            }
        };
        let a = normalized(&a.bounds, &left);
        let b = normalized(&b.bounds, &right);
        a.len() == b.len() && a.iter().all(|t| b.contains(t))
    })
}

fn is_bridge_compatible(
    catalog: &ClassCatalog,
    own_params: &[Ty],
    own_ret: &Ty,
    super_params: &[Ty],
    super_ret: &Ty,
) -> bool {
    if own_params.len() != super_params.len() {
        return false;
    }
    if !is_erased_subtype(catalog, own_ret, super_ret) {
        return false;
    }
    own_params
        .iter()
        .zip(super_params)
        .all(|(own_p, super_p)| is_erased_subtype(catalog, own_p, super_p))
}

fn is_erased_subtype(catalog: &ClassCatalog, sub: &Ty, sup: &Ty) -> bool {
    if sub == sup {
        return true;
    }
    match (sub, sup) {
        (Ty::Class(sub_name), Ty::Class(sup_name)) => {
            catalog.is_subtype(sub_name.as_str(), sup_name.as_str())
        }
        (Ty::Array(_), Ty::Class(sup_name)) => sup_name.as_str() == OBJECT_CLASS,
        (Ty::Array(sub_elem), Ty::Array(sup_elem)) => {
            is_erased_subtype(catalog, sub_elem, sup_elem)
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_bridge_method(
    writer: &mut ClassFileWriter,
    owner: &str,
    name: &str,
    own_desc: &str,
    own_params: &[Ty],
    parameter_metadata: &[(Option<ustr::Ustr>, u16)],
    super_params: &[Ty],
    super_ret: &Ty,
    super_desc: &str,
    is_interface: bool,
    catalog: &ClassCatalog,
) {
    if (writer.major_version() > 52 || writer.major_version() == 52 && writer.method_parameter_names())
        && !super_params.is_empty() {
        let named = writer.method_parameter_names();
        let parameters = super_params.iter().enumerate().map(|(index, _)| {
            let metadata = parameter_metadata.get(index);
            let name = metadata.and_then(|(name, _)| *name).map(|name| name.to_string())
                .unwrap_or_else(|| format!("arg{index}"));
            let flags = 0x1000 | metadata.map_or(0, |(_, flags)| *flags);
            (named.then_some(name), flags)
        }).collect();
        writer.visit_annotation_attribute(Some((false, name.to_owned(), super_desc.to_owned())),
            "MethodParameters", crate::classfile::writer::AnnotationAttributeData::MethodParameters(parameters));
    }
    let mut mw = writer.visit_method(
        crate::classfile::ACC_PUBLIC
            | crate::classfile::ACC_BRIDGE
            | crate::classfile::ACC_SYNTHETIC,
        name,
        super_desc,
    );
    mw.visit_code();
    mw.visit_var_insn(opcodes::ALOAD, 0);
    let mut slot = 1u16;
    for (super_p, own_p) in super_params.iter().zip(own_params) {
        mw.visit_var_insn(crate::bytecode::local_var::load_opcode(super_p), slot);
        if super_p != own_p && matches!(own_p, Ty::Class(_) | Ty::Array(_)) {
            mw.visit_type_insn(opcodes::CHECKCAST, &own_p.internal_name());
        }
        slot += super_p.size() as u16;
    }
    mw.visit_method_insn(
        if is_interface {
            opcodes::INVOKEINTERFACE
        } else {
            opcodes::INVOKEVIRTUAL
        },
        owner,
        name,
        own_desc,
        is_interface,
    );
    if let Some(actual) = crate::ty::descriptor::method_descriptor_to_sig(name, own_desc)
        && actual.return_type != Ty::Void
        && !is_erased_subtype(catalog, &actual.return_type, super_ret)
    {
        crate::bytecode::expr_gen::cast(&mut mw, &actual.return_type, super_ret);
    }
    mw.visit_insn(crate::bytecode::local_var::return_opcode(super_ret));
    mw.visit_maxs(0, 0);
    mw.visit_end(writer);
}
