use crate::call_resolver::LoadedClassMetadata;
use crate::hir::constant::ConstantValue;
use crate::ty::descriptor::{descriptor_to_ty, method_descriptor_to_sig};
use crate::ty::generic::{method_signature, type_parameters};
use std::borrow::Cow;

const ACC_INTERFACE: u16 = 0x0200;

#[derive(Clone, Copy)]
enum CpEntry<'a> {
    Empty,
    Utf8(&'a [u8]),
    Class(u16),
    String(u16),
    Int(i32),
    Float(f32),
    Long(i64),
    Double(f64),
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        let byte = *self
            .data
            .get(self.pos)
            .ok_or_else(|| "unexpected EOF reading u8".to_string())?;
        self.pos += 1;
        Ok(byte)
    }

    fn read_u16(&mut self) -> Result<u16, String> {
        let slice = self
            .data
            .get(self.pos..self.pos + 2)
            .ok_or_else(|| "unexpected EOF reading u16".to_string())?;
        self.pos += 2;
        Ok(u16::from_be_bytes([slice[0], slice[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let slice = self
            .data
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "unexpected EOF reading u32".to_string())?;
        self.pos += 4;
        Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "integer overflow reading bytes".to_string())?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| "unexpected EOF reading bytes".to_string())?;
        self.pos = end;
        Ok(slice)
    }

    fn skip(&mut self, len: usize) -> Result<(), String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "integer overflow skipping bytes".to_string())?;
        if end > self.data.len() {
            return Err("unexpected EOF skipping bytes".to_string());
        }
        self.pos = end;
        Ok(())
    }
}

fn decode_mutf8_units(raw: &[u8]) -> Result<Vec<u16>, String> {
    // Modified UTF-8 fallback (handles 0xC0 0x80 and CESU-8 surrogate pairs/lone surrogates).
    let mut units = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let b0 = raw[i];
        if b0 < 0x80 {
            units.push(b0 as u16);
            i += 1;
        } else if (b0 & 0xE0) == 0xC0 && i + 1 < raw.len() {
            let b1 = raw[i + 1];
            units.push((((b0 & 0x1F) as u16) << 6) | ((b1 & 0x3F) as u16));
            i += 2;
        } else if (b0 & 0xF0) == 0xE0 && i + 2 < raw.len() {
            let b1 = raw[i + 1];
            let b2 = raw[i + 2];
            units.push(
                (((b0 & 0x0F) as u16) << 12) | (((b1 & 0x3F) as u16) << 6) | ((b2 & 0x3F) as u16),
            );
            i += 3;
        } else {
            return Err("invalid modified UTF-8 in constant pool".to_string());
        }
    }
    Ok(units)
}

fn decode_utf8(raw: &[u8]) -> Result<Cow<'_, str>, String> {
    if let Ok(s) = std::str::from_utf8(raw) {
        return Ok(Cow::Borrowed(s));
    }
    let units = decode_mutf8_units(raw)?;
    Ok(Cow::Owned(String::from_utf16_lossy(&units)))
}

fn cp_constant_string(cp: &[CpEntry<'_>], index: u16) -> Result<ConstantValue, String> {
    match cp.get(index as usize) {
        Some(CpEntry::Utf8(bytes)) => {
            if let Ok(s) = std::str::from_utf8(bytes) {
                return Ok(ConstantValue::String(s.to_owned()));
            }
            let units = decode_mutf8_units(bytes)?;
            Ok(match String::from_utf16(&units) {
                Ok(s) => ConstantValue::String(s),
                Err(_) => ConstantValue::StringUnits(units),
            })
        }
        _ => Err(format!("constant pool entry {index} is not Utf8")),
    }
}

fn cp_utf8<'a>(cp: &[CpEntry<'a>], index: u16) -> Result<Cow<'a, str>, String> {
    match cp.get(index as usize) {
        Some(CpEntry::Utf8(bytes)) => decode_utf8(bytes),
        _ => Err(format!("constant pool entry {index} is not Utf8")),
    }
}

fn cp_class_name<'a>(cp: &[CpEntry<'a>], index: u16) -> Result<Cow<'a, str>, String> {
    match cp.get(index as usize) {
        Some(CpEntry::Class(name_index)) => cp_utf8(cp, *name_index),
        _ => Err(format!("constant pool entry {index} is not Class")),
    }
}

fn annotation_value(cursor: &mut Cursor<'_>, cp: &[CpEntry<'_>]) -> Result<Vec<String>, String> {
    Ok(match cursor.read_u8()? {
        b'e' => {
            cursor.skip(2)?;
            vec![cp_utf8(cp, cursor.read_u16()?)?.into_owned()]
        }
        b'c' => {
            vec![cp_utf8(cp, cursor.read_u16()?)?.into_owned()]
        }
        b'@' => {
            read_annotation(cursor, cp)?;
            Vec::new()
        }
        b'[' => {
            let mut values = Vec::new();
            for _ in 0..cursor.read_u16()? {
                values.extend(annotation_value(cursor, cp)?);
            }
            values
        }
        _ => {
            cursor.skip(2)?;
            Vec::new()
        }
    })
}
fn is_preview_feature_annotation(descriptor: &str) -> bool {
    // ct.sym deliberately rewrites the JDK-internal annotation descriptor;
    // its release signatures and the current SDK's jmods use different names.
    matches!(descriptor, "Ljdk/internal/javac/PreviewFeature;" | "Ljdk/internal/PreviewFeature+Annotation;")
}

fn read_annotation(
    cursor: &mut Cursor<'_>,
    cp: &[CpEntry<'_>],
) -> Result<(String, Vec<String>, bool), String> {
    let descriptor = cp_utf8(cp, cursor.read_u16()?)?.into_owned();
    let mut values = Vec::new();
    let mut reflective = false;
    for _ in 0..cursor.read_u16()? {
        let name = cp_utf8(cp, cursor.read_u16()?)?;
        if is_preview_feature_annotation(&descriptor)
            && name == "reflective"
            && cursor.data.get(cursor.pos) == Some(&b'Z')
        {
            cursor.read_u8()?;
            reflective = matches!(cp.get(cursor.read_u16()? as usize), Some(CpEntry::Int(1)));
        } else {
            values.extend(annotation_value(cursor, cp)?);
        }
    }
    let requires_preview = is_preview_feature_annotation(&descriptor) && !reflective;
    Ok((descriptor, values, requires_preview))
}

fn requires_preview_annotation(cursor: &mut Cursor<'_>, cp: &[CpEntry<'_>]) -> Result<bool, String> {
    let mut requires_preview = false;
    for _ in 0..cursor.read_u16()? {
        requires_preview |= read_annotation(cursor, cp)?.2;
    }
    Ok(requires_preview)
}

fn read_method_attributes<'a>(
    cursor: &mut Cursor<'a>,
    cp: &[CpEntry<'a>],
) -> Result<(Option<Cow<'a, str>>, bool, Vec<crate::ty::Ty>, Option<Vec<(Option<String>, u16)>>, bool), String> {
    let count = cursor.read_u16()?;
    let mut sig = None;
    let mut has_default = false;
    let mut exceptions = Vec::new();
    let mut parameters = None;
    let mut requires_preview = false;
    for _ in 0..count {
        let name_index = cursor.read_u16()?;
        let len = cursor.read_u32()? as usize;
        if sig.is_none()
            && len == 2
            && matches!(
                cp.get(name_index as usize),
                Some(CpEntry::Utf8(b"Signature"))
            )
        {
            let sig_index = cursor.read_u16()?;
            if let Ok(text) = cp_utf8(cp, sig_index) {
                sig = Some(text);
            }
        } else if matches!(
            cp.get(name_index as usize),
            Some(CpEntry::Utf8(b"Exceptions"))
        ) {
            let data = cursor.read_bytes(len)?;
            let mut attr = Cursor::new(data);
            let exc_count = attr.read_u16()?;
            for _ in 0..exc_count {
                let class_idx = attr.read_u16()?;
                if let Ok(class_name) = cp_class_name(cp, class_idx) {
                    exceptions.push(crate::ty::Ty::class(class_name.as_ref()));
                }
            }
        } else if matches!(cp.get(name_index as usize), Some(CpEntry::Utf8(b"MethodParameters"))) {
            let data = cursor.read_bytes(len)?;
            let mut attr = Cursor::new(data);
            let mut values = Vec::new();
            for _ in 0..attr.read_u8()? {
                let index = attr.read_u16()?;
                let flags = attr.read_u16()?;
                let name = if index == 0 { None } else { Some(cp_utf8(cp, index)?.into_owned()) };
                values.push((name, flags));
            }
            parameters = Some(values);
        } else if matches!(cp.get(name_index as usize), Some(CpEntry::Utf8(b"RuntimeVisibleAnnotations" | b"RuntimeInvisibleAnnotations"))) {
            let mut attr = Cursor::new(cursor.read_bytes(len)?);
            requires_preview |= requires_preview_annotation(&mut attr, cp)?;
        } else {
            if matches!(
                cp.get(name_index as usize),
                Some(CpEntry::Utf8(b"AnnotationDefault"))
            ) {
                has_default = true;
            }
            cursor.skip(len)?;
        }
    }
    Ok((sig, has_default, exceptions, parameters, requires_preview))
}

/// Fast, zero-copy metadata reader for JVM `.class` files.
///
/// Only parses the constant pool entries, inheritance, class/member signatures,
/// field descriptors, and method descriptors, skipping `Code` and all other attributes.
pub(crate) fn parse_class_metadata(bytes: &[u8]) -> Result<LoadedClassMetadata, String> {
    let mut cursor = Cursor::new(bytes);
    let magic = cursor.read_u32()?;
    if magic != 0xCAFE_BABE {
        return Err(format!("invalid class magic: 0x{magic:08x}"));
    }
    cursor.skip(4)?; // minor + major version

    let cp_count = cursor.read_u16()? as usize;
    let mut cp = vec![CpEntry::Empty; cp_count];
    let mut idx = 1usize;
    while idx < cp_count {
        let tag = cursor.read_u8()?;
        match tag {
            1 => {
                let len = cursor.read_u16()? as usize;
                let utf8 = cursor.read_bytes(len)?;
                cp[idx] = CpEntry::Utf8(utf8);
                idx += 1;
            }
            3 | 4 => {
                let bits = cursor.read_u32()?;
                cp[idx] = if tag == 3 {
                    CpEntry::Int(bits as i32)
                } else {
                    CpEntry::Float(f32::from_bits(bits))
                };
                idx += 1;
            }
            9 | 10 | 11 | 12 | 17 | 18 => {
                cursor.skip(4)?;
                idx += 1;
            }
            5 | 6 => {
                let bits = ((cursor.read_u32()? as u64) << 32) | cursor.read_u32()? as u64;
                cp[idx] = if tag == 5 {
                    CpEntry::Long(bits as i64)
                } else {
                    CpEntry::Double(f64::from_bits(bits))
                };
                idx += 2;
            }
            7 => {
                let name_index = cursor.read_u16()?;
                cp[idx] = CpEntry::Class(name_index);
                idx += 1;
            }
            8 => {
                cp[idx] = CpEntry::String(cursor.read_u16()?);
                idx += 1;
            }
            16 | 19 | 20 => {
                cursor.skip(2)?;
                idx += 1;
            }
            15 => {
                cursor.skip(3)?;
                idx += 1;
            }
            other => return Err(format!("unsupported constant pool tag {other}")),
        }
    }

    let access_flags = cursor.read_u16()?;
    let is_interface = access_flags & ACC_INTERFACE != 0;
    let this_class_idx = cursor.read_u16()?;
    let internal_name = cp_class_name(&cp, this_class_idx)?.into_owned();

    let super_class_idx = cursor.read_u16()?;
    if access_flags & 0x8000 != 0 && super_class_idx != 0 {
        return Err("module-info must have a zero superclass index".to_owned());
    }
    let super_class = if super_class_idx != 0 {
        Some(cp_class_name(&cp, super_class_idx)?.into_owned())
    } else {
        None
    };

    let interfaces_count = cursor.read_u16()? as usize;
    let mut interfaces = Vec::with_capacity(interfaces_count);
    for _ in 0..interfaces_count {
        let iface_idx = cursor.read_u16()?;
        if let Ok(name) = cp_class_name(&cp, iface_idx) {
            interfaces.push(name.into_owned());
        }
    }

    let fields_count = cursor.read_u16()? as usize;
    let mut fields = Vec::with_capacity(fields_count);
    let mut constants = Vec::new();
    let mut preview_members = Vec::new();
    for _ in 0..fields_count {
        let field_flags = cursor.read_u16()?;
        if (field_flags & 0x0007).count_ones() > 1 || field_flags & 0x0050 == 0x0050 {
            return Err(format!("illegal field flag combination: 0x{field_flags:04x}"));
        }
        let name_idx = cursor.read_u16()?;
        let desc_idx = cursor.read_u16()?;
        let mut constant = None;
        let mut generic_signature = None;
        let mut requires_preview = false;
        let count = cursor.read_u16()?;
        for _ in 0..count {
            let attribute_name = cursor.read_u16()?;
            let len = cursor.read_u32()? as usize;
            if len == 2
                && matches!(
                    cp.get(attribute_name as usize),
                    Some(CpEntry::Utf8(b"ConstantValue"))
                )
            {
                constant = cp.get(cursor.read_u16()? as usize).copied();
            } else if len == 2 && matches!(cp.get(attribute_name as usize), Some(CpEntry::Utf8(b"Signature"))) {
                generic_signature = Some(cp_utf8(&cp, cursor.read_u16()?)?.into_owned());
            } else if matches!(cp.get(attribute_name as usize), Some(CpEntry::Utf8(b"RuntimeVisibleAnnotations" | b"RuntimeInvisibleAnnotations"))) {
                let mut attr = Cursor::new(cursor.read_bytes(len)?);
                requires_preview |= requires_preview_annotation(&mut attr, &cp)?;
            } else {
                cursor.skip(len)?;
            }
        }
        if let (Ok(name), Ok(descriptor)) = (cp_utf8(&cp, name_idx), cp_utf8(&cp, desc_idx))
            && let Some(ty) = descriptor_to_ty(&descriptor)
        {
            if requires_preview {
                preview_members.push((name.to_string(), descriptor.to_string()));
            }
            if field_flags & 0x0010 != 0 {
                let value = match constant {
                    Some(CpEntry::Int(v)) => Some(ConstantValue::Int(v)),
                    Some(CpEntry::Float(v)) => Some(ConstantValue::Float(v)),
                    Some(CpEntry::Long(v)) => Some(ConstantValue::Long(v)),
                    Some(CpEntry::Double(v)) => Some(ConstantValue::Double(v)),
                    Some(CpEntry::String(index)) => {
                        Some(cp_constant_string(&cp, index)?)
                    }
                    _ => None,
                };
                let value = match (&ty, value) {
                    (crate::ty::Ty::Boolean, Some(ConstantValue::Int(v))) => {
                        Some(ConstantValue::Boolean(v != 0))
                    }
                    (_, Some(v)) => v.cast(&ty),
                    _ => None,
                };
                if let Some(value) = value {
                    constants.push((name.to_string(), value));
                }
            }
            let ty = generic_signature.as_deref()
                .and_then(crate::ty::generic::type_signature).unwrap_or(ty);
            fields.push((name.into_owned(), descriptor.into_owned(), ty, field_flags));
        }
    }

    let methods_count = cursor.read_u16()? as usize;
    let mut methods = Vec::with_capacity(methods_count);
    let mut method_throws = Vec::new();
    let mut method_parameters = Vec::new();
    let mut annotation_defaults = Vec::new();
    for _ in 0..methods_count {
        let method_flags = cursor.read_u16()?;
        if (method_flags & 0x0007).count_ones() > 1 {
            return Err(format!("illegal method flag combination: 0x{method_flags:04x}"));
        }
        let name_idx = cursor.read_u16()?;
        let desc_idx = cursor.read_u16()?;
        let (method_sig_attr, has_default, attr_throws, parameters, requires_preview) = read_method_attributes(&mut cursor, &cp)?;
        if let (Ok(name), Ok(descriptor)) = (cp_utf8(&cp, name_idx), cp_utf8(&cp, desc_idx))
            && let Some(mut sig) = method_descriptor_to_sig(&name, &descriptor)
        {
            if requires_preview {
                preview_members.push((name.to_string(), descriptor.to_string()));
            }
            if let Some(parameters) = parameters {
                method_parameters.push((name.to_string(), descriptor.to_string(), parameters));
            }
            let mut generic_throws = None;
            if let Some(sig_text) = method_sig_attr
                && let Some((params, result)) = method_signature(&sig_text)
            {
                sig.type_params =
                    crate::ty::generic::method_type_parameters(&sig_text).unwrap_or_default();
                sig.params = params;
                sig.return_type = result;
                generic_throws = crate::ty::generic::method_throws(&sig_text);
            }
            let throws = generic_throws.unwrap_or(attr_throws);
            if !throws.is_empty() {
                method_throws.push((name.to_string(), descriptor.to_string(), throws));
            }
            // The descriptor is authoritative. Generic signatures may contain
            // type variables whose bounds live in a different attribute.
            if has_default {
                annotation_defaults.push(name.to_string());
            }
            methods.push((sig, method_flags, descriptor.into_owned()));
        }
    }

    let mut class_sig_attr = None;
    let mut annotation_retention = None;
    let mut annotation_targets = None;
    let mut declaration_annotations = Vec::new();
    let mut preview_feature = false;
    let mut repeatable_container = None;
    let mut inner_classes = Vec::new();
    let mut permitted_subclasses = None;
    let mut record_components = None;
    for _ in 0..cursor.read_u16()? {
        let name = cp_utf8(&cp, cursor.read_u16()?)?;
        let len = cursor.read_u32()? as usize;
        let data = cursor.read_bytes(len)?;
        let mut attribute = Cursor::new(data);
        match name.as_ref() {
            "Record" => {
                let mut components = Vec::new();
                for _ in 0..attribute.read_u16()? {
                    let name = cp_utf8(&cp, attribute.read_u16()?)?.into_owned();
                    let descriptor = cp_utf8(&cp, attribute.read_u16()?)?.into_owned();
                    let mut ty = descriptor_to_ty(&descriptor).unwrap_or_else(crate::ty::Ty::object);
                    for _ in 0..attribute.read_u16()? {
                        let name = cp_utf8(&cp, attribute.read_u16()?)?;
                        let length = attribute.read_u32()? as usize;
                        let bytes = attribute.read_bytes(length)?;
                        if name.as_ref() == "Signature" {
                            let mut signature = Cursor::new(bytes);
                            if let Some(generic) = crate::ty::generic::type_signature(&cp_utf8(&cp, signature.read_u16()?)?) { ty = generic; }
                        }
                    }
                    components.push(crate::call_resolver::RecordComponentMetadata { name, descriptor, ty });
                }
                record_components = Some(components);
            }
            "PermittedSubclasses" => {
                let mut permitted = Vec::new();
                for _ in 0..attribute.read_u16()? { permitted.push(cp_class_name(&cp, attribute.read_u16()?)?.into_owned()); }
                permitted_subclasses = Some(permitted);
            }
            "InnerClasses" => {
                for _ in 0..attribute.read_u16()? {
                    let name = cp_class_name(&cp, attribute.read_u16()?)?.into_owned();
                    let outer = attribute.read_u16()?;
                    let simple = attribute.read_u16()?;
                    let access_flags = attribute.read_u16()?;
                    inner_classes.push(crate::call_resolver::InnerClassMetadata {
                        name,
                        outer_name: if outer == 0 {
                            None
                        } else {
                            Some(cp_class_name(&cp, outer)?.into_owned())
                        },
                        inner_name: if simple == 0 {
                            None
                        } else {
                            Some(cp_utf8(&cp, simple)?.into_owned())
                        },
                        access_flags,
                    });
                }
            }
            "Signature" => class_sig_attr = Some(cp_utf8(&cp, attribute.read_u16()?)?),
            "RuntimeVisibleAnnotations" => {
                for _ in 0..attribute.read_u16()? {
                    let (descriptor, values, requires_preview) = read_annotation(&mut attribute, &cp)?;
                    preview_feature |= requires_preview;
                    declaration_annotations.push(descriptor.clone());
                    match descriptor.as_str() {
                        "Ljava/lang/annotation/Retention;" => {
                            annotation_retention = values.into_iter().next()
                        }
                        "Ljava/lang/annotation/Target;" => annotation_targets = Some(values),
                        "Ljava/lang/annotation/Repeatable;" => {
                            repeatable_container = values.into_iter().next().and_then(|desc| {
                                desc.strip_prefix('L')
                                    .and_then(|rest| rest.strip_suffix(';'))
                                    .map(str::to_owned)
                            });
                        }
                        _ => {}
                    }
                }
            }
            "RuntimeInvisibleAnnotations" => {
                preview_feature |= requires_preview_annotation(&mut attribute, &cp)?;
            }
            _ => {}
        }
    }
    let (class_params, generic_parents) = class_sig_attr
        .as_deref()
        .and_then(crate::ty::generic::class_signature)
        .unwrap_or_default();
    let bounds = class_params
        .iter()
        .map(|p| (p.id, p.bounds.clone()))
        .collect::<std::collections::HashMap<_, _>>();
    for (_, _, ty, _) in &mut fields {
        *ty = crate::ty::generic::hydrate(ty, &bounds);
    }
    if let Some(components) = &mut record_components {
        for component in components { component.ty = crate::ty::generic::hydrate(&component.ty, &bounds); }
    }
    for (sig, _, _) in &mut methods {
        let mut method_bounds = bounds.clone();
        for p in &sig.type_params {
            method_bounds.remove(&p.id);
        }
        sig.params = sig
            .params
            .iter()
            .map(|t| crate::ty::generic::hydrate(t, &method_bounds))
            .collect();
        sig.return_type = crate::ty::generic::hydrate(&sig.return_type, &method_bounds);
    }
    for (m_name, m_desc, throws) in &mut method_throws {
        let mut method_bounds = bounds.clone();
        if let Some((sig, _, _)) = methods
            .iter()
            .find(|(s, _, d)| s.name.as_str() == m_name && d == m_desc)
        {
            for p in &sig.type_params {
                method_bounds.remove(&p.id);
            }
        }
        for t in throws.iter_mut() {
            *t = crate::ty::generic::hydrate(t, &method_bounds);
        }
    }
    let type_parameters = class_sig_attr
        .as_deref()
        .and_then(type_parameters)
        .unwrap_or_default();

    let generic_parent_enclosing_types = class_sig_attr.as_deref()
        .and_then(crate::ty::generic::class_parent_enclosing_types).unwrap_or_default();
    Ok(LoadedClassMetadata {
        generic_parents,
        generic_parent_enclosing_types,
        access_flags,
        internal_name,
        is_interface,
        super_class,
        interfaces,
        type_parameters,
        class_type_parameters: class_params,
        fields,
        constants,
        annotation_retention,
        annotation_targets,
        declaration_annotations,
        preview_feature,
        preview_members,
        repeatable_container,
        annotation_defaults,
        inner_classes,
        permitted_subclasses,
        record_components,
        methods,
        method_throws,
        method_parameters,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BadMemberKind { Field, Method }

#[derive(Debug, Clone)]
pub(crate) enum BadClassFileReason {
    BadConstantPoolIndex { index: u16, count: u16 },
    ModuleNameMismatch(String),
    InvalidModuleSuperclass,
    IllegalMemberFlags { flags: u16, kind: BadMemberKind, name: String },
}

impl BadClassFileReason {
    pub(crate) fn cant_access(&self, owner: &str, classfile: &str) -> String {
        let fragment = match self {
            Self::BadConstantPoolIndex {index, count} => format!("compiler.misc.bad.const.pool.index: {classfile}, {index}, {count}"),
            Self::ModuleNameMismatch(name) => format!("compiler.misc.module.name.mismatch: {name}, <error>"),
            Self::InvalidModuleSuperclass => "compiler.misc.module.info.invalid.super.class".to_owned(),
            Self::IllegalMemberFlags {flags,kind,name} => {
                let flags = [(1,"public"),(2,"private"),(4,"protected"),(8,"static"),(0x10,"final"),
                    (0x40,"volatile"),(0x80,"transient"),(0x100,"native")].into_iter()
                    .filter_map(|(mask,name)| (flags & mask != 0).then_some(name)).collect::<Vec<_>>().join(" ");
                let (kind,name) = match kind {BadMemberKind::Field => ("field",name.clone()), BadMemberKind::Method => ("method",format!("{name}()"))};
                format!("compiler.misc.illegal.flag.combo: {flags}, {kind}, {name}")
            }
        };
        format!("compiler.err.cant.access: {owner}, (compiler.misc.bad.class.file.header: {classfile}, ({fragment}))")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BadMemberClass {
    pub(crate) name: String,
    pub(crate) kind: BadMemberKind,
    pub(crate) member: String,
    pub(crate) reason: BadClassFileReason,
}

#[path = "ambiguous_return.rs"]
mod ambiguous_return;
pub(crate) use ambiguous_return::ambiguous_return_class;

/// A binary certificate for a plain Object subclass with primitive members.
/// Class/member attributes and constructor code are checked before granting a
/// precise ClassReader flags diagnostic; unrelated class files stay unknown.
#[derive(Clone,Copy)] enum PlainPool<'a> {Empty,Utf8(&'a [u8]),Class(u16),Method(u16,u16),NameType(u16,u16),String(u16)}
fn plain_name<'a>(cp: &[PlainPool<'a>], index: u16) -> Option<&'a str> {
    match cp.get(index as usize)? {PlainPool::Utf8(text) => std::str::from_utf8(text).ok(),_=>None}
}
fn plain_class<'a>(cp: &[PlainPool<'a>], index: u16) -> Option<&'a str> {
    match cp.get(index as usize)? {PlainPool::Class(index)=>plain_name(cp,*index),_=>None}
}
fn plain_identifier(text:&str) -> bool {
    !text.is_empty() && text.bytes().enumerate().all(|(index,byte)|byte.is_ascii_alphabetic() || byte==b'_' || (index>0 && byte.is_ascii_digit()))
}
fn plain_object_constructor(cp:&[PlainPool<'_>], index:u16) -> bool {
    let Some(PlainPool::Method(owner,nt))=cp.get(index as usize) else {return false;};
    let Some(PlainPool::NameType(method,desc))=cp.get(*nt as usize) else {return false;};
    plain_class(cp,*owner)==Some("java/lang/Object") && plain_name(cp,*method)==Some("<init>") && plain_name(cp,*desc)==Some("()V")
}
fn plain_constructor_code(data:&[u8],cp:&[PlainPool<'_>]) -> Result<bool,String> {
    let mut cursor=Cursor::new(data);
    if cursor.read_u16()?!=1 || cursor.read_u16()?!=1 {return Ok(false);}
    let length=cursor.read_u32()? as usize;
    let code=cursor.read_bytes(length)?;
    let invoke=match code { [0x2a,0xb7,_,_,0xb1]=>1, [0x19,0,0xb7,_,_,0xb1]=>2, _=>return Ok(false) };
    if !plain_object_constructor(cp,u16::from_be_bytes([code[invoke+1],code[invoke+2]])) {return Ok(false);}
    if cursor.read_u16()?!=0 {return Ok(false);}
    match cursor.read_u16()? {
        0=>{},
        1=>{
            if plain_name(cp,cursor.read_u16()?)!=Some("LineNumberTable") || cursor.read_u32()?!=6
                || cursor.read_u16()?!=1 || cursor.read_u16()?!=0 || cursor.read_u16()?==0 {return Ok(false);}
        }
        _=>return Ok(false),
    }
    Ok(cursor.pos==data.len())
}

pub(crate) fn bad_member_class(bytes: &[u8]) -> Option<BadMemberClass> {
    fn inspect(bytes:&[u8]) -> Result<Option<BadMemberClass>,String> {
        let mut cursor=Cursor::new(bytes);
        if cursor.read_u32()?!=0xcafebabe || cursor.read_u16()?!=0 || !(52..=65).contains(&cursor.read_u16()?) {return Ok(None);}
        let count=cursor.read_u16()?;
        let mut cp=vec![PlainPool::Empty;count as usize];
        for index in 1..count as usize {
            cp[index]=match cursor.read_u8()? {
                1=>{
                    let size=cursor.read_u16()? as usize;let text=cursor.read_bytes(size)?;
                    if !text.iter().all(|byte|(0x20..=0x7e).contains(byte)){return Ok(None);}PlainPool::Utf8(text)
                }
                7=>PlainPool::Class(cursor.read_u16()?),
                10=>PlainPool::Method(cursor.read_u16()?,cursor.read_u16()?),
                12=>PlainPool::NameType(cursor.read_u16()?,cursor.read_u16()?),
                _=>return Ok(None),
            };
        }
        // The whole pool is harmless: only the class itself, Object, and its
        // parameterless constructor can be resolved by this binary shape.
        for entry in &cp {
            match entry {
                PlainPool::Class(index) if plain_name(&cp,*index).is_none()=>return Ok(None),
                PlainPool::NameType(method,desc) if plain_name(&cp,*method)!=Some("<init>") || plain_name(&cp,*desc)!=Some("()V")=>return Ok(None),
                _=>{},
            }
        }
        if !matches!(cursor.read_u16()?,0x20|0x21) {return Ok(None);}
        let Some(owner)=plain_class(&cp,cursor.read_u16()?).filter(|owner|plain_identifier(owner)) else {return Ok(None);};
        if plain_class(&cp,cursor.read_u16()?)!=Some("java/lang/Object") || cursor.read_u16()?!=0 {return Ok(None);}
        for (index,entry) in cp.iter().enumerate() {
            match entry {
                PlainPool::Class(index) if !matches!(plain_name(&cp,*index),Some("java/lang/Object")) && plain_name(&cp,*index)!=Some(owner)=>return Ok(None),
                PlainPool::Method(..) if !plain_object_constructor(&cp,index as u16)=>return Ok(None),
                _=>{},
            }
        }
        let mut result=None;let mut members=std::collections::HashSet::new();
        for _ in 0..cursor.read_u16()? {
            let flags=cursor.read_u16()?;
            let Some(member)=plain_name(&cp,cursor.read_u16()?).filter(|member|plain_identifier(member)) else {return Ok(None);};
            let Some(descriptor)=plain_name(&cp,cursor.read_u16()?) else {return Ok(None);};
            if !matches!(descriptor,"B"|"C"|"D"|"F"|"I"|"J"|"S"|"Z") || flags & !0x00df !=0
                || cursor.read_u16()?!=0 || !members.insert((false,member.to_owned())) {return Ok(None);}
            if (flags & 7).count_ones()>1 || flags & 0x50==0x50 {
                result.get_or_insert_with(||BadMemberClass {name:owner.to_owned(),kind:BadMemberKind::Field,member:member.to_owned(),
                    reason:BadClassFileReason::IllegalMemberFlags {flags,kind:BadMemberKind::Field,name:member.to_owned()}});
            }
        }
        let mut constructors=0;
        for _ in 0..cursor.read_u16()? {
            let flags=cursor.read_u16()?;
            let Some(member)=plain_name(&cp,cursor.read_u16()?) else {return Ok(None);};
            let Some(descriptor)=plain_name(&cp,cursor.read_u16()?) else {return Ok(None);};
            if !members.insert((true,member.to_owned())) {return Ok(None);}
            if member=="<init>" {
                constructors+=1;
                if !matches!(flags,0|1) || descriptor!="()V" || cursor.read_u16()?!=1 || plain_name(&cp,cursor.read_u16()?)!=Some("Code") {return Ok(None);}
                let size=cursor.read_u32()? as usize;
                if !plain_constructor_code(cursor.read_bytes(size)?,&cp)? {return Ok(None);}
            } else {
                if !plain_identifier(member) || !matches!(descriptor,"()B"|"()C"|"()D"|"()F"|"()I"|"()J"|"()S"|"()Z"|"()V")
                    || flags & !0x011f !=0 || flags & 0x100==0 || cursor.read_u16()?!=0 {return Ok(None);}
                if (flags & 7).count_ones()>1 {
                    result.get_or_insert_with(||BadMemberClass {name:owner.to_owned(),kind:BadMemberKind::Method,member:member.to_owned(),
                        reason:BadClassFileReason::IllegalMemberFlags {flags,kind:BadMemberKind::Method,name:member.to_owned()}});
                }
            }
        }
        if constructors!=1 {return Ok(None);}
        match cursor.read_u16()? {
            0=>{},
            1=>{
                if plain_name(&cp,cursor.read_u16()?)!=Some("SourceFile") || cursor.read_u32()?!=2 || plain_name(&cp,cursor.read_u16()?).is_none() {return Ok(None);}
            }
            _=>return Ok(None),
        }
        if cursor.pos!=bytes.len() {return Ok(None);}
        Ok(result)
    }
    inspect(bytes).ok().flatten()
}

/// A plain Object subclass with exactly one inherited interface. The caller
/// must prove that interface absent from every source and classpath location.
pub(crate) fn inherited_interface_class(bytes:&[u8]) -> Option<(String,String)> {
    fn empty_void_code(data:&[u8]) -> Result<bool,String> {
        let mut cursor=Cursor::new(data);
        if cursor.read_u16()?!=0 || cursor.read_u16()?!=1 || cursor.read_u32()?!=1 || cursor.read_u8()?!=0xb1
            || cursor.read_u16()?!=0 {return Ok(false);}
        match cursor.read_u16()? {
            0=>{},
            1=>{
                // Other code attributes require their own completion proof.
                return Ok(false);
            }
            _=>return Ok(false),
        }
        Ok(cursor.pos==data.len())
    }
    fn inspect(bytes:&[u8]) -> Result<Option<(String,String)>,String> {
        let mut cursor=Cursor::new(bytes);
        if cursor.read_u32()?!=0xcafebabe {return Ok(None);}
        let minor=cursor.read_u16()?;let major=cursor.read_u16()?;
        if !((major==45 && minor==3) || ((46..=65).contains(&major) && minor==0)) {return Ok(None);}
        let count=cursor.read_u16()?;
        let mut cp=vec![PlainPool::Empty;count as usize];
        for index in 1..count as usize {
            cp[index]=match cursor.read_u8()? {
                1=>{
                    let size=cursor.read_u16()? as usize;let text=cursor.read_bytes(size)?;
                    if !text.iter().all(|byte|(0x20..=0x7e).contains(byte)){return Ok(None);}PlainPool::Utf8(text)
                }
                7=>PlainPool::Class(cursor.read_u16()?),
                10=>PlainPool::Method(cursor.read_u16()?,cursor.read_u16()?),
                12=>PlainPool::NameType(cursor.read_u16()?,cursor.read_u16()?),
                _=>return Ok(None),
            };
        }
        if !matches!(cursor.read_u16()?,0x20|0x21) {return Ok(None);}
        let Some(owner)=plain_class(&cp,cursor.read_u16()?).filter(|name|plain_identifier(name)) else {return Ok(None);};
        if plain_class(&cp,cursor.read_u16()?)!=Some("java/lang/Object") || cursor.read_u16()?!=1 {return Ok(None);}
        let Some(interface)=plain_class(&cp,cursor.read_u16()?).filter(|name|plain_identifier(name) && *name!=owner) else {return Ok(None);};
        for (index,entry) in cp.iter().enumerate() {
            match entry {
                PlainPool::Class(index) if !matches!(plain_name(&cp,*index),Some("java/lang/Object"))
                    && plain_name(&cp,*index)!=Some(owner) && plain_name(&cp,*index)!=Some(interface)=>return Ok(None),
                PlainPool::Method(..) if !plain_object_constructor(&cp,index as u16)=>return Ok(None),
                PlainPool::NameType(name,desc) if plain_name(&cp,*name)!=Some("<init>") || plain_name(&cp,*desc)!=Some("()V")=>return Ok(None),
                _=>{},
            }
        }
        if cursor.read_u16()?!=0 {return Ok(None);}
        let mut constructors=0;let mut names=std::collections::HashSet::new();
        for _ in 0..cursor.read_u16()? {
            let flags=cursor.read_u16()?;
            let Some(name)=plain_name(&cp,cursor.read_u16()?) else {return Ok(None);};
            if !names.insert(name) || plain_name(&cp,cursor.read_u16()?)!=Some("()V") || cursor.read_u16()?!=1
                || plain_name(&cp,cursor.read_u16()?)!=Some("Code") {return Ok(None);}
            let size=cursor.read_u32()? as usize;let code=cursor.read_bytes(size)?;
            if name=="<init>" {
                constructors+=1;
                if !matches!(flags,0|1) || !plain_constructor_code(code,&cp)? {return Ok(None);}
            } else if flags!=1 || !plain_identifier(name) || ["getClass","hashCode","equals","clone","toString","notify","notifyAll","wait","finalize"].contains(&name)
                || !empty_void_code(code)? {return Ok(None);}
        }
        if constructors!=1 {return Ok(None);}
        match cursor.read_u16()? {
            0=>{},
            1=>{
                if plain_name(&cp,cursor.read_u16()?)!=Some("SourceFile") || cursor.read_u32()?!=2
                    || plain_name(&cp,cursor.read_u16()?).is_none() {return Ok(None);}
            }
            _=>return Ok(None),
        }
        if cursor.pos!=bytes.len() {return Ok(None);}
        Ok(Some((owner.to_owned(),interface.to_owned())))
    }
    inspect(bytes).ok().flatten()
}

/// ClassReader reads module attributes before validating the superclass. Only
/// this small structural envelope has a complete, phase-independent failure.
pub(crate) fn module_draw_error(bytes: &[u8]) -> Option<String> {
    fn inspect(bytes: &[u8]) -> Result<Option<String>, String> {
        let mut cursor = Cursor::new(bytes);
        if cursor.read_u32()? != 0xcafebabe || cursor.read_u16()? != 0 { return Ok(None); }
        if !(53..=65).contains(&cursor.read_u16()?) { return Ok(None); }
        let count = cursor.read_u16()?;
        if count < 2 { return Ok(None); }
        let mut cp = vec![CpEntry::Empty; count as usize];
        for index in 1..count as usize {
            cp[index] = match cursor.read_u8()? {
                1 => {
                    let length = cursor.read_u16()? as usize;
                    let text = cursor.read_bytes(length)?;
                    if !text.iter().all(|byte| (0x20..=0x7e).contains(byte)) { return Ok(None); }
                    CpEntry::Utf8(text)
                }
                7 | 19 | 20 => CpEntry::Class(cursor.read_u16()?),
                _ => return Ok(None),
            };
        }
        if cursor.read_u16()? != 0x8000 { return Ok(None); }
        cp_class_name(&cp, cursor.read_u16()?)?;
        let superclass = cursor.read_u16()?;
        if superclass == 0 { return Ok(None); }
        cp_class_name(&cp, superclass)?;
        // Member/inner-class completion and annotation attributes require
        // their own ordering proof; they are outside this certificate.
        if cursor.read_u16()? != 0 || cursor.read_u16()? != 0 || cursor.read_u16()? != 0 { return Ok(None); }
        let mut attributes = Vec::new();
        let mut names = std::collections::HashSet::new();
        for _ in 0..cursor.read_u16()? {
            let name = cp_utf8(&cp, cursor.read_u16()?)?;
            let length = cursor.read_u32()? as usize;
            let data = cursor.read_bytes(length)?;
            if !names.insert(name.to_string()) { return Ok(None); }
            match name.as_ref() {
                "Module" if data.len() >= 2 => {},
                "Version" | "SourceFile" if data.len() == 2 => {
                    cp_utf8(&cp, u16::from_be_bytes([data[0], data[1]]))?;
                }
                _ => return Ok(None),
            }
            attributes.push((name, data));
        }
        if cursor.pos != bytes.len() { return Ok(None); }
        let bad_index = |index| BadClassFileReason::BadConstantPoolIndex {index,count};
        let mut reason = BadClassFileReason::InvalidModuleSuperclass;
        for (name, data) in attributes {
            if name != "Module" { continue; }
            let index = u16::from_be_bytes([data[0], data[1]]);
            if index == 0 || index >= count { reason = bad_index(index); break; }
            // PoolReader.peekModuleName follows the raw two-byte indirection
            // without checking the entry tag. For Utf8 this is its byte length.
            let name_index = match cp[index as usize] {
                CpEntry::Class(index) => index,
                CpEntry::Utf8(text) => text.len() as u16,
                _ => return Ok(None),
            };
            if name_index == 0 || name_index >= count { reason = bad_index(name_index); break; }
            let module_name = cp_utf8(&cp, name_index)?;
            if module_name.is_empty() || !module_name.split('.').all(|part| {
                !part.is_empty() && part.bytes().enumerate().all(|(index, byte)|
                    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' || (index > 0 && byte.is_ascii_digit()))
            }) { return Ok(None); }
            reason = BadClassFileReason::ModuleNameMismatch(module_name.into_owned());
            break;
        }
        Ok(Some(format!("- {}",reason.cant_access("<error>.module-info","module-info.class"))))
    }
    inspect(bytes).ok().flatten()
}
