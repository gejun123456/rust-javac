use crate::call_resolver::ClassCatalog;
use crate::hir::constant::ConstantValue;
use rust_asm::class_reader::{AttributeInfo, ClassFile, LocalVariable, read_class_file};
use rust_asm::class_writer::{ClassWriter as AsmClassWriter, FieldVisitor, MethodVisitor};
use rust_asm::constant_pool::{ConstantPoolBuilder, CpInfo};
pub use rust_asm::insn::Label;
use rust_asm::insn::LabelNode;
pub use rust_asm::insn::{BootstrapArgument, Handle};
use std::collections::HashMap;

pub struct ClassFileWriter {
    cw: AsmClassWriter,
    major_version: u16,
    catalog: ClassCatalog,
    class_signature: Option<String>,
    nest_host: Option<String>,
    nest_members: Vec<String>,
    permitted_subclasses: Option<Vec<String>>,
    is_record: bool,
    record_components: Vec<RecordComponentMetadata>,
    runtime_invisible_annotations: Vec<AnnotationMetadata>,
    method_metadata: Vec<MethodMetadata>,
    field_metadata: Vec<FieldMetadata>,
    annotation_attributes: Vec<DeclarationAnnotationAttribute>,
    declared_inner_classes: Vec<String>,
    enclosing_method: Option<(String, Option<(String, String)>)>,
    errors: Vec<String>,
    emitted_local_types: std::collections::HashSet<String>,
    emit_local_variables: bool,
    emit_parameter_names: bool,
    retained_class_references: std::collections::BTreeSet<String>,
}

impl ClassFileWriter {
    pub fn new() -> Self {
        Self::with_catalog(ClassCatalog::platform())
    }

    pub fn with_catalog(catalog: ClassCatalog) -> Self {
        Self {
            cw: AsmClassWriter::new(0),
            major_version: 52,
            catalog,
            class_signature: None,
            nest_host: None,
            nest_members: Vec::new(),
            permitted_subclasses: None,
            is_record: false,
            record_components: Vec::new(),
            runtime_invisible_annotations: Vec::new(),
            method_metadata: Vec::new(),
            field_metadata: Vec::new(),
            annotation_attributes: Vec::new(),
            declared_inner_classes: Vec::new(),
            enclosing_method: None,
            errors: Vec::new(),
            emitted_local_types: Default::default(),
            emit_local_variables: true,
            emit_parameter_names: false,
            retained_class_references: Default::default(),
        }
    }

    pub fn visit(
        &mut self,
        major_version: u16,
        access_flags: u16,
        name: &str,
        super_name: Option<&str>,
        interfaces: &[&str],
    ) {
        self.major_version = major_version;
        self.cw
            .visit(major_version, 0, access_flags, name, super_name, interfaces);
    }

    pub(crate) fn major_version(&self) -> u16 { self.major_version }

    pub(crate) fn retain_class_reference(&mut self, name: &str) {
        self.retained_class_references.insert(name.to_owned());
    }

    pub(crate) fn set_local_variable_debug(&mut self, enabled: bool) {
        self.emit_local_variables = enabled;
    }

    pub(crate) fn local_variable_debug(&self) -> bool { self.emit_local_variables }

    pub(crate) fn set_method_parameter_names(&mut self, enabled: bool) { self.emit_parameter_names = enabled; }
    pub(crate) fn method_parameter_names(&self) -> bool { self.emit_parameter_names }

    pub(crate) fn record_local_type(&mut self, name: &str) {
        self.emitted_local_types.insert(name.to_owned());
    }

    pub(crate) fn emitted_local_type(&self, name: &str) -> bool {
        self.emitted_local_types.contains(name)
    }

    pub(crate) fn omit_inner_types(&mut self, names: &std::collections::HashSet<String>) {
        self.nest_members.retain(|name| !names.contains(name));
        self.declared_inner_classes.retain(|name| !names.contains(name));
    }


    pub fn visit_method(
        &mut self,
        access_flags: u16,
        name: &str,
        descriptor: &str,
    ) -> MethodWriter {
        let mv = self.cw.visit_method(access_flags, name, descriptor);
        MethodWriter {
            inner: mv,
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            signature: None,
            exceptions: Vec::new(),
            local_variables: Vec::new(),
        }
    }

    pub fn visit_field(&mut self, access_flags: u16, name: &str, descriptor: &str) -> FieldWriter {
        let fv = self.cw.visit_field(access_flags, name, descriptor);
        FieldWriter {
            inner: fv,
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            signature: None,
            constant: None,
        }
    }

    pub fn visit_signature(&mut self, signature: &str) {
        self.class_signature = Some(signature.to_string());
    }

    pub fn visit_source_file(&mut self, name: &str) {
        self.cw.visit_source_file(name);
    }

    pub fn visit_nest_host(&mut self, host: &str) {
        self.nest_host = Some(host.to_string());
    }

    pub fn visit_nest_member(&mut self, member: &str) {
        self.nest_members.push(member.to_string());
    }

    pub fn visit_permitted_subclasses(&mut self, permitted: Vec<String>) {
        self.permitted_subclasses = Some(permitted);
    }

    pub fn visit_record(&mut self) { self.is_record = true; }

    pub fn visit_record_component(
        &mut self,
        name: &str,
        descriptor: &str,
        signature: Option<&str>,
    ) {
        self.is_record = true;
        self.record_components.push(RecordComponentMetadata {
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            signature: signature.map(str::to_string),
            annotation_attributes: Vec::new(),
        });
    }

    pub fn visit_record_component_annotation_attribute(&mut self, name: &str, data: AnnotationAttributeData) {
        self.record_components.last_mut().expect("record component")
            .annotation_attributes.push((name.to_owned(), data));
    }

    pub fn visit_runtime_invisible_annotation(&mut self, annotation: AnnotationMetadata) {
        self.runtime_invisible_annotations.push(annotation);
    }

    pub fn visit_inner_class(&mut self, name: &str) {
        self.declared_inner_classes.push(name.to_owned());
    }

    pub fn visit_enclosing_method(&mut self, owner: &str, method: Option<(String, String)>) {
        self.enclosing_method = Some((owner.to_owned(), method));
    }

    pub fn visit_annotation_attribute(
        &mut self,
        member: Option<(bool, String, String)>,
        name: &str,
        data: AnnotationAttributeData,
    ) {
        self.annotation_attributes
            .push(DeclarationAnnotationAttribute {
                member,
                name: name.to_owned(),
                data,
            });
    }

    pub fn visit_error(&mut self, message: String) {
        self.errors.push(message);
    }

    pub fn to_bytes(self) -> Result<Vec<u8>, String> {
        if !self.errors.is_empty() {
            return Err(self.errors.join("\n"));
        }
        let mut class_node = self.cw.to_class_node().map_err(|e| e.to_string())?;
        // Constant folding can remove every instruction mentioning a constant's
        // qualifying type. Its symbolic class reference must still survive.
        if !self.retained_class_references.is_empty() {
            let mut constants = ConstantPoolBuilder::from_pool(class_node.constant_pool);
            for name in &self.retained_class_references {
                constants.class(name);
            }
            class_node.constant_pool = constants.into_pool();
        }
        add_extra_attributes(
            &mut class_node,
            ExtraAttributes {
                class_signature: self.class_signature.as_deref(),
                nest_host: self.nest_host.as_deref(),
                nest_members: &self.nest_members,
                permitted_subclasses: self.permitted_subclasses.as_deref(),
                is_record: self.is_record,
                record_components: &self.record_components,
                runtime_invisible_annotations: &self.runtime_invisible_annotations,
                field_metadata: &self.field_metadata,
                method_metadata: &self.method_metadata,
                annotation_attributes: &self.annotation_attributes,
            },
        );
        resolve_interface_method_refs(&mut class_node, &self.catalog);
        add_inner_class_attributes(
            &mut class_node,
            &self.catalog,
            &self.declared_inner_classes,
            self.enclosing_method.as_ref(),
        );

        let first_pass =
            AsmClassWriter::write_class_node(&class_node, rust_asm::class_writer::NORMALIZE_DEAD_CODE).map_err(|e| format!("{e:?}"))?;
        let parsed = read_class_file(&first_pass).map_err(|e| format!("{e:?}"))?;
        let mut cp_builder = ConstantPoolBuilder::from_pool(parsed.constant_pool.clone());
        let computed_frames =
            super::frames::compute_class_frames(&parsed, &self.catalog, &mut cp_builder)?;
        let code_lengths = method_code_lengths_from_file(&parsed)?;
        for (method, computed) in class_node.methods.iter_mut().zip(computed_frames) {
            if let Some(computed) = computed {
                method.max_stack = computed.max_stack;
                method.max_locals = computed.max_locals;
                method
                    .code_attributes
                    .retain(|attr| !matches!(attr, AttributeInfo::StackMapTable { .. }));
                if !computed.stack_map.is_empty() {
                    method.code_attributes.push(AttributeInfo::StackMapTable {
                        entries: computed.stack_map,
                    });
                }
            }
        }
        class_node.constant_pool = cp_builder.into_pool();
        if self.emit_local_variables {
            add_local_variables(&mut class_node, &self.method_metadata, &code_lengths);
        }

        AsmClassWriter::write_class_node(&class_node, rust_asm::class_writer::NORMALIZE_DEAD_CODE).map_err(|e| format!("{:?}", e))
    }
}

impl Default for ClassFileWriter {
    fn default() -> Self {
        Self::new()
    }
}

pub struct MethodWriter {
    inner: MethodVisitor,
    name: String,
    descriptor: String,
    signature: Option<String>,
    exceptions: Vec<String>,
    local_variables: Vec<LocalVariableSpec>,
}

impl MethodWriter {
    pub fn visit_code(&mut self) {
        self.inner.visit_code();
    }

    pub fn visit_insn(&mut self, opcode: u8) {
        self.inner.visit_insn(opcode);
    }

    pub fn visit_var_insn(&mut self, opcode: u8, var_index: u16) {
        self.inner.visit_var_insn(opcode, var_index);
    }

    pub fn visit_type_insn(&mut self, opcode: u8, type_name: &str) {
        self.inner.visit_type_insn(opcode, type_name);
    }

    pub fn visit_new_array(&mut self, array_type: u8) {
        self.inner
            .visit_var_insn(rust_asm::opcodes::NEWARRAY, array_type as u16);
    }

    pub fn visit_jump_insn(&mut self, opcode: u8, target: Label) {
        self.inner.visit_jump_insn(opcode, target);
    }

    pub fn visit_lookup_switch(&mut self, default: Label, pairs: &[(i32, Label)]) {
        self.inner.visit_lookup_switch(default, pairs);
    }

    pub fn visit_label(&mut self, label: Label) {
        self.inner.visit_label(label);
    }

    pub fn visit_line_number(&mut self, line: u16, label: Label) {
        self.inner
            .visit_line_number(line, LabelNode::from_label(label));
    }

    pub fn visit_try_catch_block(
        &mut self,
        start: Label,
        end: Label,
        handler: Label,
        catch_type: Option<&str>,
    ) {
        self.inner
            .visit_try_catch_block(start, end, handler, catch_type);
    }

    pub fn visit_local_variable(&mut self, name: &str, descriptor: &str, index: u16) {
        self.local_variables.push(LocalVariableSpec {
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            index,
        });
    }

    pub fn visit_signature(&mut self, signature: &str) {
        self.signature = Some(signature.to_string());
    }

    pub fn visit_exception(&mut self, internal_name: &str) {
        self.exceptions.push(internal_name.to_string());
    }

    pub fn visit_field_insn(&mut self, opcode: u8, owner: &str, name: &str, descriptor: &str) {
        self.inner.visit_field_insn(opcode, owner, name, descriptor);
    }

    pub fn visit_method_insn(
        &mut self,
        opcode: u8,
        owner: &str,
        name: &str,
        descriptor: &str,
        is_interface: bool,
    ) {
        self.inner
            .visit_method_insn(opcode, owner, name, descriptor, is_interface);
    }

    pub fn visit_invoke_dynamic_insn(
        &mut self,
        name: &str,
        descriptor: &str,
        bootstrap_method: Handle,
        bootstrap_args: &[BootstrapArgument],
    ) {
        self.inner
            .visit_invokedynamic_insn(name, descriptor, bootstrap_method, bootstrap_args);
    }

    pub fn visit_ldc_insn_int(&mut self, value: i32) {
        self.inner
            .visit_ldc_insn(rust_asm::insn::LdcInsnNode::int(value));
    }

    pub fn visit_ldc_insn_float(&mut self, value: f32) {
        self.inner
            .visit_ldc_insn(rust_asm::insn::LdcInsnNode::float(value));
    }

    pub fn visit_ldc_insn_long(&mut self, value: i64) {
        self.inner
            .visit_ldc_insn(rust_asm::insn::LdcInsnNode::long(value));
    }

    pub fn visit_ldc_insn_double(&mut self, value: f64) {
        self.inner
            .visit_ldc_insn(rust_asm::insn::LdcInsnNode::double(value));
    }

    pub fn visit_ldc_insn_string(&mut self, value: &str) {
        self.inner
            .visit_ldc_insn(rust_asm::insn::LdcInsnNode::string(value));
    }

    pub fn visit_ldc_insn_string_units(&mut self, units: &[u16]) {
        self.inner
            .visit_ldc_insn(rust_asm::insn::LdcInsnNode::string_units(units.to_vec()));
    }

    pub fn visit_ldc_insn_type(&mut self, type_name: &str) {
        self.inner
            .visit_ldc_insn(rust_asm::insn::LdcInsnNode::typed(
                rust_asm::types::Type::get_object_type(type_name),
            ));
    }

    pub fn visit_iinc_insn(&mut self, var_index: u16, increment: i16) {
        self.inner.visit_iinc_insn(var_index, increment);
    }

    pub fn visit_maxs(&mut self, max_stack: u16, max_locals: u16) {
        self.inner.visit_maxs(max_stack, max_locals);
    }

    pub fn visit_end(self, cw: &mut ClassFileWriter) {
        cw.method_metadata.push(MethodMetadata {
            name: self.name.clone(),
            descriptor: self.descriptor.clone(),
            signature: self.signature.clone(),
            exceptions: self.exceptions.clone(),
            local_variables: self.local_variables.clone(),
        });
        self.inner.visit_end(&mut cw.cw);
    }
}

pub struct FieldWriter {
    inner: FieldVisitor,
    name: String,
    descriptor: String,
    signature: Option<String>,
    constant: Option<ConstantValue>,
}

impl FieldWriter {
    pub fn visit_constant(&mut self, value: ConstantValue) {
        self.constant = Some(value);
    }

    pub fn visit_signature(&mut self, signature: &str) {
        self.signature = Some(signature.to_string());
    }

    pub fn visit_end(self, cw: &mut ClassFileWriter) {
        cw.field_metadata.push(FieldMetadata {
            name: self.name.clone(),
            descriptor: self.descriptor.clone(),
            signature: self.signature.clone(),
            constant: self.constant,
        });
        self.inner.visit_end(&mut cw.cw);
    }
}

#[derive(Debug, Clone)]
struct LocalVariableSpec {
    name: String,
    descriptor: String,
    index: u16,
}

#[derive(Debug, Clone)]
struct MethodMetadata {
    name: String,
    descriptor: String,
    signature: Option<String>,
    exceptions: Vec<String>,
    local_variables: Vec<LocalVariableSpec>,
}

#[derive(Debug, Clone)]
struct FieldMetadata {
    name: String,
    descriptor: String,
    signature: Option<String>,
    constant: Option<ConstantValue>,
}

#[derive(Debug, Clone)]
struct RecordComponentMetadata {
    name: String,
    descriptor: String,
    signature: Option<String>,
    annotation_attributes: Vec<(String, AnnotationAttributeData)>,
}

#[derive(Debug, Clone)]
pub struct AnnotationMetadata {
    pub descriptor: String,
    pub elements: Vec<AnnotationElementMetadata>,
}

#[derive(Debug, Clone)]
pub struct AnnotationElementMetadata {
    pub name: String,
    pub value: AnnotationElementValueMetadata,
}

#[derive(Debug, Clone)]
pub enum AnnotationElementValueMetadata {
    Primitive {
        tag: u8,
        value: ConstantValue,
    },
    String(String),
    Int(i64),
    Boolean(bool),
    Array(Vec<AnnotationElementValueMetadata>),
    Enum {
        descriptor: String,
        constant: String,
    },
    Class(String),
    Annotation(Box<AnnotationMetadata>),
}

#[derive(Debug, Clone)]
pub struct TypeAnnotationMetadata {
    pub target: u8,
    pub parameter: u16,
    pub array_depth: usize,
    pub path: Vec<(u8, u8)>,
    pub annotation: AnnotationMetadata,
}

#[derive(Debug, Clone)]
pub enum AnnotationAttributeData {
    TypeAnnotations(Vec<TypeAnnotationMetadata>),
    MethodParameters(Vec<(Option<String>, u16)>),
    Annotations(Vec<AnnotationMetadata>),
    Parameters(Vec<Vec<AnnotationMetadata>>),
    Default(AnnotationElementValueMetadata),
}

struct DeclarationAnnotationAttribute {
    member: Option<(bool, String, String)>,
    name: String,
    data: AnnotationAttributeData,
}

struct ExtraAttributes<'a> {
    class_signature: Option<&'a str>,
    nest_host: Option<&'a str>,
    nest_members: &'a [String],
    permitted_subclasses: Option<&'a [String]>,
    is_record: bool,
    record_components: &'a [RecordComponentMetadata],
    runtime_invisible_annotations: &'a [AnnotationMetadata],
    field_metadata: &'a [FieldMetadata],
    method_metadata: &'a [MethodMetadata],
    annotation_attributes: &'a [DeclarationAnnotationAttribute],
}

fn add_inner_class_attributes(
    node: &mut rust_asm::nodes::ClassNode,
    catalog: &ClassCatalog,
    declared: &[String],
    enclosing: Option<&(String, Option<(String, String)>)>,
) {
    let mut candidates = std::collections::BTreeSet::new();
    candidates.insert(node.name.clone());
    candidates.extend(declared.iter().cloned());
    for entry in &node.constant_pool {
        if let CpInfo::Utf8(text) = entry {
            if !text.contains('$') {
                continue;
            }
            candidates.insert(text.clone());
            for part in text.split('L').skip(1) {
                let name = part
                    .split([';', '<', '>', ':', '(', ')', '['])
                    .next()
                    .unwrap_or("");
                if name.contains('$') {
                    candidates.insert(name.to_owned());
                }
            }
        }
    }
    let mut records = std::collections::BTreeMap::new();
    for mut candidate in candidates {
        while let Some(info) = catalog.inner_class(&candidate) {
            let parent = info.outer_name.clone();
            records.insert(info.name.clone(), info);
            let Some(parent) = parent else { break };
            candidate = parent;
        }
    }
    let mut cp = ConstantPoolBuilder::from_pool(node.constant_pool.clone());
    if !records.is_empty() {
        cp.utf8("InnerClasses");
        let mut info = Vec::new();
        info.extend_from_slice(&(records.len() as u16).to_be_bytes());
        for record in records.values() {
            info.extend_from_slice(&cp.class(&record.name).to_be_bytes());
            info.extend_from_slice(
                &record
                    .outer_name
                    .as_ref()
                    .map_or(0, |name| cp.class(name))
                    .to_be_bytes(),
            );
            info.extend_from_slice(
                &record
                    .inner_name
                    .as_ref()
                    .map_or(0, |name| cp.utf8(name))
                    .to_be_bytes(),
            );
            info.extend_from_slice(&record.access_flags.to_be_bytes());
        }
        node.attributes.push(AttributeInfo::Unknown {
            name: "InnerClasses".to_owned(),
            info,
        });
    }
    if let Some((owner, method)) = enclosing {
        cp.utf8("EnclosingMethod");
        let mut info = cp.class(owner).to_be_bytes().to_vec();
        info.extend_from_slice(
            &method
                .as_ref()
                .map_or(0, |(name, desc)| cp.name_and_type(name, desc))
                .to_be_bytes(),
        );
        node.attributes.push(AttributeInfo::Unknown {
            name: "EnclosingMethod".to_owned(),
            info,
        });
    }
    node.constant_pool = cp.into_pool();
}

fn add_extra_attributes(class_node: &mut rust_asm::nodes::ClassNode, extras: ExtraAttributes<'_>) {
    let mut cp = ConstantPoolBuilder::from_pool(class_node.constant_pool.clone());
    if extras.class_signature.is_some()
        || extras
            .field_metadata
            .iter()
            .any(|metadata| metadata.signature.is_some())
        || extras
            .method_metadata
            .iter()
            .any(|metadata| metadata.signature.is_some())
    {
        cp.utf8("Signature");
    }
    if extras
        .method_metadata
        .iter()
        .any(|metadata| !metadata.exceptions.is_empty())
    {
        cp.utf8("Exceptions");
    }
    if extras.nest_host.is_some() {
        cp.utf8("NestHost");
    }
    if !extras.nest_members.is_empty() {
        cp.utf8("NestMembers");
    }
    if extras.permitted_subclasses.is_some() { cp.utf8("PermittedSubclasses"); }
    if extras.is_record {
        cp.utf8("Record");
    }
    if !extras.runtime_invisible_annotations.is_empty() {
        cp.utf8("RuntimeInvisibleAnnotations");
    }
    for metadata in extras.field_metadata {
        cp.utf8(&metadata.name);
        cp.utf8(&metadata.descriptor);
    }
    for component in extras.record_components {
        cp.utf8(&component.name);
        cp.utf8(&component.descriptor);
        if let Some(signature) = &component.signature {
            cp.utf8("Signature");
            cp.utf8(signature);
        }
    }
    for annotation in extras.runtime_invisible_annotations {
        cp.utf8(&annotation.descriptor);
        for element in &annotation.elements {
            cp.utf8(&element.name);
            match &element.value {
                AnnotationElementValueMetadata::String(value) => {
                    cp.utf8(value);
                }
                AnnotationElementValueMetadata::Int(value) => {
                    cp.integer(*value as i32);
                }
                AnnotationElementValueMetadata::Boolean(value) => {
                    cp.integer(i32::from(*value));
                }
                other => write_annotation_value(&mut Vec::new(), &mut cp, other),
            }
        }
    }
    for metadata in extras.method_metadata {
        cp.utf8(&metadata.name);
        cp.utf8(&metadata.descriptor);
    }

    if let Some(signature) = extras.class_signature {
        add_signature_attribute(&mut class_node.attributes, &mut cp, signature);
    }
    if let Some(host) = extras.nest_host {
        add_nest_host_attribute(&mut class_node.attributes, &mut cp, host);
    }
    if !extras.nest_members.is_empty() {
        add_nest_members_attribute(&mut class_node.attributes, &mut cp, extras.nest_members);
    }
    if let Some(permitted) = extras.permitted_subclasses {
        let mut info = (permitted.len() as u16).to_be_bytes().to_vec();
        for name in permitted { info.extend_from_slice(&cp.class(name).to_be_bytes()); }
        class_node.attributes.push(AttributeInfo::Unknown { name: "PermittedSubclasses".to_owned(), info });
    }
    if extras.is_record {
        add_record_attribute(
            &mut class_node.attributes,
            &mut cp,
            extras.record_components,
        );
    }
    if !extras.runtime_invisible_annotations.is_empty() {
        add_runtime_invisible_annotations_attribute(
            &mut class_node.attributes,
            &mut cp,
            extras.runtime_invisible_annotations,
        );
    }

    for (field, metadata) in class_node.fields.iter_mut().zip(extras.field_metadata) {
        if let Some(value) = &metadata.constant {
            cp.utf8("ConstantValue");
            let constantvalue_index = match value {
                ConstantValue::Int(v) => cp.integer(*v),
                ConstantValue::Boolean(v) => cp.integer(i32::from(*v)),
                ConstantValue::Char(v) => cp.integer(*v as i32),
                ConstantValue::Long(v) => cp.long(*v),
                ConstantValue::Float(v) => cp.float(*v),
                ConstantValue::Double(v) => cp.double(*v),
                ConstantValue::String(v) => cp.string(v),
                ConstantValue::StringUnits(v) => cp.string_units(v),
            };
            field.attributes.push(AttributeInfo::ConstantValue {
                constantvalue_index,
            });
        }
        if field.name == metadata.name
            && field.descriptor == metadata.descriptor
            && let Some(signature) = metadata.signature.as_deref()
        {
            add_signature_attribute(&mut field.attributes, &mut cp, signature);
        }
    }

    for (method, metadata) in class_node.methods.iter_mut().zip(extras.method_metadata) {
        if method.name == metadata.name
            && method.descriptor == metadata.descriptor
            && let Some(signature) = metadata.signature.as_deref()
        {
            add_signature_attribute(&mut method.attributes, &mut cp, signature);
        }
        if method.name == metadata.name
            && method.descriptor == metadata.descriptor
            && !metadata.exceptions.is_empty()
        {
            add_exceptions_attribute(&mut method.attributes, &mut cp, &metadata.exceptions);
        }
    }

    for attribute in extras.annotation_attributes {
        cp.utf8(&attribute.name);
        let mut info = Vec::new();
        write_annotation_attribute_data(&mut info, &mut cp, &attribute.data);
        let attributes = match &attribute.member {
            None => &mut class_node.attributes,
            Some((true, name, desc)) => {
                &mut class_node
                    .fields
                    .iter_mut()
                    .find(|f| f.name == *name && f.descriptor == *desc)
                    .expect("annotation field")
                    .attributes
            }
            Some((false, name, desc)) => {
                &mut class_node
                    .methods
                    .iter_mut()
                    .find(|m| m.name == *name && m.descriptor == *desc)
                    .expect("annotation method")
                    .attributes
            }
        };
        attributes.push(AttributeInfo::Unknown {
            name: attribute.name.clone(),
            info,
        });
    }
    class_node.constant_pool = cp.into_pool();
}

fn write_annotation_attribute_data(info: &mut Vec<u8>, cp: &mut ConstantPoolBuilder, data: &AnnotationAttributeData) {
        match data {
            AnnotationAttributeData::TypeAnnotations(annotations) => {
                info.extend_from_slice(&(annotations.len() as u16).to_be_bytes());
                for value in annotations {
                    info.push(value.target);
                    if value.target == 0x16 || matches!(value.target, 0x00 | 0x01) {
                        info.push(value.parameter as u8);
                    } else if value.target == 0x10 {
                        info.extend_from_slice(&value.parameter.to_be_bytes());
                    } else if matches!(value.target, 0x11 | 0x12) {
                        info.push((value.parameter >> 8) as u8);
                        info.push((value.parameter & 0xff) as u8);
                    }
                    info.push((value.array_depth + value.path.len()) as u8);
                    for (kind, argument) in &value.path {
                        info.extend_from_slice(&[*kind, *argument]);
                    }
                    for _ in 0..value.array_depth {
                        info.extend_from_slice(&[0, 0]);
                    }
                    // A type annotation uses the same annotation body, without
                    // the num_annotations prefix of a declaration attribute.
                    let mut body = Vec::new();
                    write_annotations(&mut body, cp, std::slice::from_ref(&value.annotation));
                    info.extend_from_slice(&body[2..]);
                }
            }
            AnnotationAttributeData::MethodParameters(parameters) => {
                info.push(parameters.len() as u8);
                for (name, flags) in parameters {
                    info.extend_from_slice(
                        &name.as_ref().map_or(0, |name| cp.utf8(name)).to_be_bytes(),
                    );
                    info.extend_from_slice(&flags.to_be_bytes());
                }
            }
            AnnotationAttributeData::Annotations(annotations) => {
                write_annotations(info, cp, annotations)
            }
            AnnotationAttributeData::Parameters(parameters) => {
                info.push(parameters.len() as u8);
                for annotations in parameters {
                    write_annotations(info, cp, annotations);
                }
            }
            AnnotationAttributeData::Default(value) => {
                write_annotation_value(info, cp, value)
            }
        }
}

fn write_annotations(
    info: &mut Vec<u8>,
    cp: &mut ConstantPoolBuilder,
    annotations: &[AnnotationMetadata],
) {
    info.extend_from_slice(&(annotations.len() as u16).to_be_bytes());
    for annotation in annotations {
        info.extend_from_slice(&cp.utf8(&annotation.descriptor).to_be_bytes());
        info.extend_from_slice(&(annotation.elements.len() as u16).to_be_bytes());
        for element in &annotation.elements {
            info.extend_from_slice(&cp.utf8(&element.name).to_be_bytes());
            write_annotation_value(info, cp, &element.value);
        }
    }
}

fn add_runtime_invisible_annotations_attribute(
    attributes: &mut Vec<AttributeInfo>,
    cp: &mut ConstantPoolBuilder,
    annotations: &[AnnotationMetadata],
) {
    attributes.retain(
        |attr| !matches!(attr, AttributeInfo::Unknown { name, .. } if name == "RuntimeInvisibleAnnotations"),
    );
    let mut info = Vec::new();
    info.extend_from_slice(&(annotations.len() as u16).to_be_bytes());
    for annotation in annotations {
        info.extend_from_slice(&cp.utf8(&annotation.descriptor).to_be_bytes());
        info.extend_from_slice(&(annotation.elements.len() as u16).to_be_bytes());
        for element in &annotation.elements {
            info.extend_from_slice(&cp.utf8(&element.name).to_be_bytes());
            write_annotation_value(&mut info, cp, &element.value);
        }
    }
    attributes.push(AttributeInfo::Unknown {
        name: "RuntimeInvisibleAnnotations".to_string(),
        info,
    });
}

fn write_annotation_value(
    info: &mut Vec<u8>,
    cp: &mut ConstantPoolBuilder,
    value: &AnnotationElementValueMetadata,
) {
    match value {
        AnnotationElementValueMetadata::Primitive { tag, value } => {
            info.push(*tag);
            let index = match value {
                ConstantValue::Int(v) => cp.integer(*v),
                ConstantValue::Long(v) => cp.long(*v),
                ConstantValue::Boolean(v) => cp.integer(i32::from(*v)),
                ConstantValue::Char(v) => cp.integer(*v as i32),
                ConstantValue::Float(v) => cp.float(*v),
                ConstantValue::Double(v) => cp.double(*v),
                ConstantValue::String(v) => cp.utf8(v),
                ConstantValue::StringUnits(v) => cp.utf8_units(v),
            };
            info.extend_from_slice(&index.to_be_bytes());
        }
        AnnotationElementValueMetadata::String(value) => {
            info.push(b's');
            info.extend_from_slice(&cp.utf8(value).to_be_bytes());
        }
        AnnotationElementValueMetadata::Int(value) => {
            info.push(b'I');
            info.extend_from_slice(&cp.integer(*value as i32).to_be_bytes());
        }
        AnnotationElementValueMetadata::Boolean(value) => {
            info.push(b'Z');
            info.extend_from_slice(&cp.integer(i32::from(*value)).to_be_bytes());
        }
        AnnotationElementValueMetadata::Array(values) => {
            info.push(b'[');
            info.extend_from_slice(&(values.len() as u16).to_be_bytes());
            for value in values {
                write_annotation_value(info, cp, value);
            }
        }
        AnnotationElementValueMetadata::Enum {
            descriptor,
            constant,
        } => {
            info.push(b'e');
            info.extend_from_slice(&cp.utf8(descriptor).to_be_bytes());
            info.extend_from_slice(&cp.utf8(constant).to_be_bytes());
        }
        AnnotationElementValueMetadata::Class(descriptor) => {
            info.push(b'c');
            info.extend_from_slice(&cp.utf8(descriptor).to_be_bytes());
        }
        AnnotationElementValueMetadata::Annotation(annotation) => {
            info.push(b'@');
            info.extend_from_slice(&cp.utf8(&annotation.descriptor).to_be_bytes());
            info.extend_from_slice(&(annotation.elements.len() as u16).to_be_bytes());
            for element in &annotation.elements {
                info.extend_from_slice(&cp.utf8(&element.name).to_be_bytes());
                write_annotation_value(info, cp, &element.value);
            }
        }
    }
}

fn add_record_attribute(
    attributes: &mut Vec<AttributeInfo>,
    cp: &mut ConstantPoolBuilder,
    components: &[RecordComponentMetadata],
) {
    attributes
        .retain(|attr| !matches!(attr, AttributeInfo::Unknown { name, .. } if name == "Record"));
    let mut info = Vec::new();
    info.extend_from_slice(&(components.len() as u16).to_be_bytes());
    for component in components {
        info.extend_from_slice(&cp.utf8(&component.name).to_be_bytes());
        info.extend_from_slice(&cp.utf8(&component.descriptor).to_be_bytes());
        let count = component.annotation_attributes.len() + usize::from(component.signature.is_some());
        info.extend_from_slice(&(count as u16).to_be_bytes());
        if let Some(signature) = &component.signature {
            info.extend_from_slice(&cp.utf8("Signature").to_be_bytes());
            info.extend_from_slice(&2u32.to_be_bytes());
            info.extend_from_slice(&cp.utf8(signature).to_be_bytes());
        }
        for (name, data) in &component.annotation_attributes {
            let mut body = Vec::new();
            write_annotation_attribute_data(&mut body, cp, data);
            info.extend_from_slice(&cp.utf8(name).to_be_bytes());
            info.extend_from_slice(&(body.len() as u32).to_be_bytes());
            info.extend_from_slice(&body);
        }
    }
    attributes.push(AttributeInfo::Unknown {
        name: "Record".to_string(),
        info,
    });
}

fn add_nest_host_attribute(
    attributes: &mut Vec<AttributeInfo>,
    cp: &mut ConstantPoolBuilder,
    host: &str,
) {
    attributes
        .retain(|attr| !matches!(attr, AttributeInfo::Unknown { name, .. } if name == "NestHost"));
    attributes.push(AttributeInfo::Unknown {
        name: "NestHost".to_string(),
        info: cp.class(host).to_be_bytes().to_vec(),
    });
}

fn add_nest_members_attribute(
    attributes: &mut Vec<AttributeInfo>,
    cp: &mut ConstantPoolBuilder,
    members: &[String],
) {
    attributes.retain(
        |attr| !matches!(attr, AttributeInfo::Unknown { name, .. } if name == "NestMembers"),
    );
    let mut info = Vec::new();
    info.extend_from_slice(&(members.len() as u16).to_be_bytes());
    for member in members {
        info.extend_from_slice(&cp.class(member).to_be_bytes());
    }
    attributes.push(AttributeInfo::Unknown {
        name: "NestMembers".to_string(),
        info,
    });
}

fn add_signature_attribute(
    attributes: &mut Vec<AttributeInfo>,
    cp: &mut ConstantPoolBuilder,
    signature: &str,
) {
    attributes.retain(|attr| !matches!(attr, AttributeInfo::Signature { .. }));
    let signature_index = cp.utf8(signature);
    attributes.push(AttributeInfo::Signature { signature_index });
}

fn add_exceptions_attribute(
    attributes: &mut Vec<AttributeInfo>,
    cp: &mut ConstantPoolBuilder,
    exceptions: &[String],
) {
    attributes.retain(|attr| !matches!(attr, AttributeInfo::Exceptions { .. }));
    let exception_index_table = exceptions
        .iter()
        .map(|exception| cp.class(exception))
        .collect();
    attributes.push(AttributeInfo::Exceptions {
        exception_index_table,
    });
}

fn add_local_variables(
    class_node: &mut rust_asm::nodes::ClassNode,
    method_metadata: &[MethodMetadata],
    code_lengths: &HashMap<(String, String), u16>,
) {
    let mut cp = ConstantPoolBuilder::from_pool(class_node.constant_pool.clone());
    cp.utf8("LocalVariableTable");

    for (method, metadata) in class_node.methods.iter_mut().zip(method_metadata) {
        if method.name != metadata.name || method.descriptor != metadata.descriptor {
            continue;
        }
        let Some(length) = code_lengths
            .get(&(metadata.name.clone(), metadata.descriptor.clone()))
            .copied()
            .filter(|length| *length > 0)
        else {
            continue;
        };

        method.local_variables.clear();
        for variable in &metadata.local_variables {
            let width: u16 = if matches!(variable.descriptor.as_str(), "J" | "D") {
                2
            } else {
                1
            };
            method.max_locals = method.max_locals.max(variable.index + width);
            method.local_variables.push(LocalVariable {
                start_pc: 0,
                length,
                name_index: cp.utf8(&variable.name),
                descriptor_index: cp.utf8(&variable.descriptor),
                index: variable.index,
            });
        }
    }

    class_node.constant_pool = cp.into_pool();
}

fn method_code_lengths_from_file(
    class_file: &ClassFile,
) -> Result<HashMap<(String, String), u16>, String> {
    let mut lengths = HashMap::new();

    for method in &class_file.methods {
        let name = cp_utf8(&class_file.constant_pool, method.name_index)?.to_string();
        let descriptor = cp_utf8(&class_file.constant_pool, method.descriptor_index)?.to_string();
        let length = method
            .attributes
            .iter()
            .find_map(|attr| match attr {
                AttributeInfo::Code(code) => Some(code.code.len().min(u16::MAX as usize) as u16),
                _ => None,
            })
            .unwrap_or(0);
        lengths.insert((name, descriptor), length);
    }

    Ok(lengths)
}

fn cp_utf8(pool: &[CpInfo], index: u16) -> Result<&str, String> {
    match pool.get(index as usize) {
        Some(CpInfo::Utf8(value)) => Ok(value.as_str()),
        _ => Err(format!("invalid UTF-8 constant pool index {index}")),
    }
}

fn resolve_interface_method_refs(
    class_node: &mut rust_asm::nodes::ClassNode,
    catalog: &ClassCatalog,
) {
    let cp_snapshot = class_node.constant_pool.clone();
    for entry in &mut class_node.constant_pool {
        if let CpInfo::Methodref {
            class_index,
            name_and_type_index,
        } = *entry
            && let Some(CpInfo::Class { name_index }) = cp_snapshot.get(class_index as usize)
            && let Ok(owner) = cp_utf8(&cp_snapshot, *name_index)
            && catalog.is_interface(owner)
        {
            *entry = CpInfo::InterfaceMethodref {
                class_index,
                name_and_type_index,
            };
        }
    }
}
