use crate::bytecode::local_var::{load_opcode, return_opcode};
use crate::classfile::{ACC_PRIVATE, ACC_STATIC, ACC_SUPER, ACC_SYNTHETIC, ClassFileWriter};
use crate::hir::{TypeDecl, TypeDeclKind};
use crate::ty::Ty;
use rust_asm::opcodes;
use std::collections::{HashMap, HashSet};
use ustr::Ustr;

#[derive(Clone)]
struct PrivateFieldInfo {
    ty: Ty,
    descriptor: String,
    is_static: bool,
}

#[derive(Clone)]
struct PrivateMethodInfo {
    params: Vec<Ty>,
    return_ty: Ty,
    is_static: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum AccessorKey {
    FieldGet {
        owner: String,
        name: String,
        descriptor: String,
        is_static: bool,
    },
    FieldSet {
        owner: String,
        name: String,
        descriptor: String,
        is_static: bool,
    },
    MethodCall {
        owner: String,
        name: String,
        descriptor: String,
        is_static: bool,
    },
    Constructor {
        owner: String,
        descriptor: String,
    },
    LexicalAccess {
        host: String,
        owner: String,
        symbolic_owner: String,
        receiver_owner: String,
        name: String,
        descriptor: String,
        kind: u8,
        is_static: bool,
    },
}

struct RequestedAccessor {
    key: AccessorKey,
    synthetic_name: String,
    synthetic_descriptor: String,
}

pub(crate) struct NestBridgeTable {
    top_level_name: String,
    nest_classes: HashSet<Ustr>,
    private_fields: HashMap<(Ustr, Ustr), PrivateFieldInfo>,
    private_methods: HashMap<(Ustr, Ustr, String), PrivateMethodInfo>,
    owner_counters: HashMap<String, u32>,
    requests: HashMap<AccessorKey, usize>,
    ordered_requests: Vec<RequestedAccessor>,
    tag_class_name: Option<String>,
    assertions_class_name: Option<String>,
    enum_maps: super::enum_switch::EnumMaps,
}

impl NestBridgeTable {
    pub(crate) fn new(top_level: &TypeDecl, legacy_private_access: bool) -> Self {
        let mut nest_classes = HashSet::new();
        let mut private_fields = HashMap::new();
        let mut private_methods = HashMap::new();
        collect_nest_decls(
            top_level,
            &mut nest_classes,
            &mut private_fields,
            &mut private_methods,
        );
        if !legacy_private_access {
            private_fields.clear();
            private_methods.clear();
        }
        Self {
            top_level_name: top_level.name.to_string(),
            nest_classes,
            private_fields,
            private_methods,
            owner_counters: HashMap::new(),
            requests: HashMap::new(),
            ordered_requests: Vec::new(),
            tag_class_name: None,
            assertions_class_name: None,
            enum_maps: super::enum_switch::EnumMaps::new(top_level),
        }
    }

    pub(crate) fn is_private_method_in_class(
        &self,
        owner: &str,
        name: &str,
        descriptor: &str,
    ) -> bool {
        self.private_methods.contains_key(&(
            Ustr::from(owner),
            Ustr::from(name),
            descriptor.to_string(),
        ))
    }

    pub(crate) fn request_field_get(
        &mut self,
        current_class: &str,
        owner: &str,
        name: &str,
        descriptor: &str,
        is_static: bool,
    ) -> Option<(String, String)> {
        if owner == current_class {
            return None;
        }
        let owner_u = Ustr::from(owner);
        if !self.nest_classes.contains(&owner_u) {
            return None;
        }
        let info = self.private_fields.get(&(owner_u, Ustr::from(name)))?;
        if info.is_static != is_static || info.descriptor != descriptor {
            return None;
        }
        let key = AccessorKey::FieldGet {
            owner: owner.to_string(),
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            is_static,
        };
        if let Some(&idx) = self.requests.get(&key) {
            let req = &self.ordered_requests[idx];
            return Some((req.synthetic_name.clone(), req.synthetic_descriptor.clone()));
        }
        let id = self.next_id(owner);
        let synthetic_name = format!("access${id}00");
        let synthetic_descriptor = if is_static {
            format!("(){descriptor}")
        } else {
            format!("(L{owner};){descriptor}")
        };
        let idx = self.ordered_requests.len();
        self.requests.insert(key.clone(), idx);
        self.ordered_requests.push(RequestedAccessor {
            key,
            synthetic_name: synthetic_name.clone(),
            synthetic_descriptor: synthetic_descriptor.clone(),
        });
        Some((synthetic_name, synthetic_descriptor))
    }

    pub(crate) fn request_field_set(
        &mut self,
        current_class: &str,
        owner: &str,
        name: &str,
        descriptor: &str,
        is_static: bool,
    ) -> Option<(String, String)> {
        if owner == current_class {
            return None;
        }
        let owner_u = Ustr::from(owner);
        if !self.nest_classes.contains(&owner_u) {
            return None;
        }
        let info = self.private_fields.get(&(owner_u, Ustr::from(name)))?;
        if info.is_static != is_static || info.descriptor != descriptor {
            return None;
        }
        let key = AccessorKey::FieldSet {
            owner: owner.to_string(),
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            is_static,
        };
        if let Some(&idx) = self.requests.get(&key) {
            let req = &self.ordered_requests[idx];
            return Some((req.synthetic_name.clone(), req.synthetic_descriptor.clone()));
        }
        let id = self.next_id(owner);
        let synthetic_name = format!("access${id}02");
        let synthetic_descriptor = if is_static {
            format!("({descriptor})V")
        } else {
            format!("(L{owner};{descriptor})V")
        };
        let idx = self.ordered_requests.len();
        self.requests.insert(key.clone(), idx);
        self.ordered_requests.push(RequestedAccessor {
            key,
            synthetic_name: synthetic_name.clone(),
            synthetic_descriptor: synthetic_descriptor.clone(),
        });
        Some((synthetic_name, synthetic_descriptor))
    }

    pub(crate) fn request_method_call(
        &mut self,
        current_class: &str,
        owner: &str,
        name: &str,
        descriptor: &str,
        is_static: bool,
    ) -> Option<(String, String)> {
        if owner == current_class || name == "<init>" {
            return None;
        }
        let owner_u = Ustr::from(owner);
        if !self.nest_classes.contains(&owner_u) {
            return None;
        }
        let info =
            self.private_methods
                .get(&(owner_u, Ustr::from(name), descriptor.to_string()))?;
        if info.is_static != is_static {
            return None;
        }
        let key = AccessorKey::MethodCall {
            owner: owner.to_string(),
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            is_static,
        };
        if let Some(&idx) = self.requests.get(&key) {
            let req = &self.ordered_requests[idx];
            return Some((req.synthetic_name.clone(), req.synthetic_descriptor.clone()));
        }
        let id = self.next_id(owner);
        let synthetic_name = format!("access${id}00");
        let synthetic_descriptor = if is_static {
            descriptor.to_string()
        } else {
            let inner_params = descriptor.strip_prefix('(').unwrap_or(descriptor);
            format!("(L{owner};{inner_params}")
        };
        let idx = self.ordered_requests.len();
        self.requests.insert(key.clone(), idx);
        self.ordered_requests.push(RequestedAccessor {
            key,
            synthetic_name: synthetic_name.clone(),
            synthetic_descriptor: synthetic_descriptor.clone(),
        });
        Some((synthetic_name, synthetic_descriptor))
    }

    pub(crate) fn request_private_constructor(
        &mut self,
        current_class: &str,
        owner: &str,
        descriptor: &str,
    ) -> Option<String> {
        if owner == current_class {
            return None;
        }
        let owner_u = Ustr::from(owner);
        if !self.nest_classes.contains(&owner_u) {
            return None;
        }
        let init_u = Ustr::from("<init>");
        if !self
            .private_methods
            .contains_key(&(owner_u, init_u, descriptor.to_string()))
        {
            return None;
        }
        let key = AccessorKey::Constructor {
            owner: owner.to_string(),
            descriptor: descriptor.to_string(),
        };
        if let Some(&idx) = self.requests.get(&key) {
            return Some(self.ordered_requests[idx].synthetic_descriptor.clone());
        }
        let tag_name = self.ensure_tag_class_name().to_string();
        let params_part = descriptor.strip_suffix(")V").unwrap_or(descriptor);
        let synthetic_descriptor = format!("{params_part}L{tag_name};)V");
        let idx = self.ordered_requests.len();
        self.requests.insert(key.clone(), idx);
        self.ordered_requests.push(RequestedAccessor {
            key,
            synthetic_name: "<init>".to_string(),
            synthetic_descriptor: synthetic_descriptor.clone(),
        });
        Some(synthetic_descriptor)
    }

    pub(crate) fn request_lexical_access_on(&mut self, host: &str, owner: &str, symbolic_owner: &str, name: &str,
        descriptor: &str, kind: u8, is_static: bool) -> Option<(String, String)> {
        self.request_lexical_access_on_receiver(host, owner, symbolic_owner, name, descriptor, kind, is_static, host)
    }

    pub(crate) fn request_lexical_access_on_receiver(&mut self, host: &str, owner: &str, symbolic_owner: &str, name: &str,
        descriptor: &str, kind: u8, is_static: bool, receiver_owner: &str) -> Option<(String, String)> {
        if !self.nest_classes.contains(&Ustr::from(host)) { return None; }
        let key = AccessorKey::LexicalAccess { host: host.into(), owner: owner.into(), name: name.into(),
            symbolic_owner: symbolic_owner.into(), receiver_owner: receiver_owner.into(), descriptor: descriptor.into(), kind, is_static };
        if let Some(&index) = self.requests.get(&key) {
            let request = &self.ordered_requests[index];
            return Some((request.synthetic_name.clone(), request.synthetic_descriptor.clone()));
        }
        let receiver = if is_static { String::new() } else { format!("L{receiver_owner};") };
        let synthetic_descriptor = match kind {
            0 => format!("({receiver}){descriptor}"),
            1 => format!("({receiver}{descriptor})V"),
            _ => format!("({receiver}{}", descriptor.strip_prefix('(')?),
        };
        let id = self.next_id(host);
        let synthetic_name = format!("access${id}0{kind}");
        self.requests.insert(key.clone(), self.ordered_requests.len());
        self.ordered_requests.push(RequestedAccessor { key,
            synthetic_name: synthetic_name.clone(), synthetic_descriptor: synthetic_descriptor.clone() });
        Some((synthetic_name, synthetic_descriptor))
    }

    pub(crate) fn materialize(&self, writers: &mut HashMap<String, ClassFileWriter>) {
        for req in &self.ordered_requests {
            match &req.key {
                AccessorKey::FieldGet {
                    owner,
                    name,
                    descriptor,
                    is_static,
                } => {
                    let Some(writer) = writers.get_mut(owner) else {
                        continue;
                    };
                    let Some(info) = self
                        .private_fields
                        .get(&(Ustr::from(owner), Ustr::from(name)))
                    else {
                        continue;
                    };
                    let mut mw = writer.visit_method(
                        ACC_STATIC | ACC_SYNTHETIC,
                        &req.synthetic_name,
                        &req.synthetic_descriptor,
                    );
                    mw.visit_code();
                    if *is_static {
                        mw.visit_field_insn(opcodes::GETSTATIC, owner, name, descriptor);
                    } else {
                        mw.visit_var_insn(opcodes::ALOAD, 0);
                        mw.visit_field_insn(opcodes::GETFIELD, owner, name, descriptor);
                    }
                    mw.visit_insn(return_opcode(&info.ty));
                    mw.visit_maxs(0, 0);
                    mw.visit_end(writer);
                }
                AccessorKey::FieldSet {
                    owner,
                    name,
                    descriptor,
                    is_static,
                } => {
                    let Some(writer) = writers.get_mut(owner) else {
                        continue;
                    };
                    let Some(info) = self
                        .private_fields
                        .get(&(Ustr::from(owner), Ustr::from(name)))
                    else {
                        continue;
                    };
                    let mut mw = writer.visit_method(
                        ACC_STATIC | ACC_SYNTHETIC,
                        &req.synthetic_name,
                        &req.synthetic_descriptor,
                    );
                    mw.visit_code();
                    let slot = if *is_static {
                        0
                    } else {
                        mw.visit_var_insn(opcodes::ALOAD, 0);
                        1
                    };
                    mw.visit_var_insn(load_opcode(&info.ty), slot);
                    mw.visit_field_insn(
                        if *is_static {
                            opcodes::PUTSTATIC
                        } else {
                            opcodes::PUTFIELD
                        },
                        owner,
                        name,
                        descriptor,
                    );
                    mw.visit_insn(opcodes::RETURN);
                    mw.visit_maxs(0, 0);
                    mw.visit_end(writer);
                }
                AccessorKey::MethodCall {
                    owner,
                    name,
                    descriptor,
                    is_static,
                } => {
                    let Some(writer) = writers.get_mut(owner) else {
                        continue;
                    };
                    let Some(info) = self.private_methods.get(&(
                        Ustr::from(owner),
                        Ustr::from(name),
                        descriptor.clone(),
                    )) else {
                        continue;
                    };
                    let mut mw = writer.visit_method(
                        ACC_STATIC | ACC_SYNTHETIC,
                        &req.synthetic_name,
                        &req.synthetic_descriptor,
                    );
                    mw.visit_code();
                    let mut slot = 0u16;
                    if !*is_static {
                        mw.visit_var_insn(opcodes::ALOAD, 0);
                        slot = 1;
                    }
                    for param in &info.params {
                        mw.visit_var_insn(load_opcode(param), slot);
                        slot += slot_size(param);
                    }
                    let opcode = if *is_static {
                        opcodes::INVOKESTATIC
                    } else {
                        opcodes::INVOKESPECIAL
                    };
                    mw.visit_method_insn(opcode, owner, name, descriptor, false);
                    mw.visit_insn(return_opcode(&info.return_ty));
                    mw.visit_maxs(0, 0);
                    mw.visit_end(writer);
                }
                AccessorKey::Constructor { owner, descriptor } => {
                    let Some(writer) = writers.get_mut(owner) else {
                        continue;
                    };
                    let Some(info) = self.private_methods.get(&(
                        Ustr::from(owner),
                        Ustr::from("<init>"),
                        descriptor.clone(),
                    )) else {
                        continue;
                    };
                    let mut mw =
                        writer.visit_method(ACC_SYNTHETIC, "<init>", &req.synthetic_descriptor);
                    mw.visit_code();
                    mw.visit_var_insn(opcodes::ALOAD, 0);
                    let mut slot = 1u16;
                    for param in &info.params {
                        mw.visit_var_insn(load_opcode(param), slot);
                        slot += slot_size(param);
                    }
                    mw.visit_method_insn(
                        opcodes::INVOKESPECIAL,
                        owner,
                        "<init>",
                        descriptor,
                        false,
                    );
                    mw.visit_insn(opcodes::RETURN);
                    mw.visit_maxs(0, 0);
                    mw.visit_end(writer);
                }
                AccessorKey::LexicalAccess { host, owner: _, symbolic_owner, receiver_owner: _, name, descriptor, kind, is_static } => {
                    let Some(writer) = writers.get_mut(host) else { continue; };
                    let mut mw = writer.visit_method(ACC_STATIC | ACC_SYNTHETIC,
                        &req.synthetic_name, &req.synthetic_descriptor);
                    mw.visit_code();
                    if !is_static { mw.visit_var_insn(opcodes::ALOAD, 0); }
                    let start = if *is_static { 0 } else { 1 };
                    if *kind >= 2 {
                        let Some(sig) = crate::ty::descriptor::method_descriptor_to_sig(name, descriptor) else { continue; };
                        let mut slot = start;
                        for param in &sig.params { mw.visit_var_insn(load_opcode(param), slot); slot += slot_size(param); }
                        let opcode = if *is_static { opcodes::INVOKESTATIC }
                            else if *kind == 2 { opcodes::INVOKESPECIAL } else { opcodes::INVOKEVIRTUAL };
                        mw.visit_method_insn(opcode, symbolic_owner, name, descriptor, false);
                        mw.visit_insn(return_opcode(&sig.return_type));
                    } else {
                        let Some(ty) = crate::ty::descriptor::descriptor_to_ty(descriptor) else { continue; };
                        if *kind == 1 { mw.visit_var_insn(load_opcode(&ty), start); }
                        let opcode = match (*kind, *is_static) {
                            (0, true) => opcodes::GETSTATIC, (0, false) => opcodes::GETFIELD,
                            (_, true) => opcodes::PUTSTATIC, (_, false) => opcodes::PUTFIELD,
                        };
                        mw.visit_field_insn(opcode, symbolic_owner, name, descriptor);
                        mw.visit_insn(if *kind == 0 { return_opcode(&ty) } else { opcodes::RETURN });
                    }
                    mw.visit_maxs(0, 0);
                    mw.visit_end(writer);
                }
            }
        }
    }

    pub(crate) fn enum_dispatch(&mut self, catalog: &crate::call_resolver::ClassCatalog,
        current: &str, owner: &str, constants: &[String]) -> super::enum_switch::EnumDispatch {
        let in_enum_subclass = catalog.direct_parents(current).iter().any(|parent|
            catalog.class_access_flags(parent.as_str()) & crate::classfile::ACC_ENUM != 0);
        if !in_enum_subclass && let Some(keys) = self.enum_maps.ordinals(owner, constants) {
            return super::enum_switch::EnumDispatch { cache: None, keys };
        }
        let helper = self.ensure_tag_class_name().to_owned();
        self.enum_maps.request(&helper, owner, constants)
    }

    pub(crate) fn assertions_owner(&mut self, catalog: &crate::call_resolver::ClassCatalog, current: &str) -> String {
        if !catalog.is_interface(current) { return current.to_owned(); }
        if self.assertions_class_name.is_none() {
            self.assertions_class_name = Some(self.next_helper_name());
        }
        self.assertions_class_name.clone().unwrap()
    }

    pub(crate) fn assertion_status_owner(&self) -> &str { &self.top_level_name }

    pub(crate) fn synthetic_helper_classes(&self) -> Vec<String> {
        let mut names = self.tag_class_name.iter().cloned().collect::<Vec<_>>();
        if let Some(name) = &self.assertions_class_name && !names.contains(name) { names.push(name.clone()); }
        names
    }

    pub(crate) fn emit_helper_members(&self, writer: &mut ClassFileWriter, helper: &str) {
        let maps = self.tag_class_name.as_deref() == Some(helper) && !self.enum_maps.is_empty();
        let assertions = self.assertions_class_name.as_deref() == Some(helper);
        if !maps && !assertions { return; }
        if maps { self.enum_maps.emit_fields(writer); }
        if assertions { super::class_gen::gen_assertions_disabled_field(writer); }
        let mut mw = writer.visit_method(ACC_STATIC, "<clinit>", "()V");mw.visit_code();
        if assertions { super::class_gen::emit_assertions_disabled_init(&mut mw, helper, &self.top_level_name); }
        if maps { self.enum_maps.emit_initializer(&mut mw, helper); }
        mw.visit_insn(opcodes::RETURN);mw.visit_maxs(0, 0);mw.visit_end(writer);
    }

    fn next_id(&mut self, owner: &str) -> u32 {
        let counter = self.owner_counters.entry(owner.to_string()).or_insert(0);
        let id = *counter;
        *counter += 1;
        id
    }

    fn ensure_tag_class_name(&mut self) -> &str {
        if self.tag_class_name.is_none() {
            self.tag_class_name = Some(self.assertions_class_name.clone().unwrap_or_else(|| self.next_helper_name()));
        }
        self.tag_class_name.as_deref().unwrap()
    }

    fn next_helper_name(&self) -> String {
        let mut n = 1u32;
        loop {
            let candidate = format!("{}${n}", self.top_level_name);
            if !self.nest_classes.contains(&Ustr::from(&candidate))
                && self.tag_class_name.as_ref() != Some(&candidate)
                && self.assertions_class_name.as_ref() != Some(&candidate) { return candidate; }
            n += 1;
        }
    }
}

pub(crate) fn build_synthetic_tag_writer(
    tag_name: &str,
    major_version: u16,
    source_file: Option<&str>,
    catalog: &crate::call_resolver::ClassCatalog,
) -> ClassFileWriter {
    let mut writer = ClassFileWriter::with_catalog(catalog.clone());
    if let Some(source_file) = source_file {
        writer.visit_source_file(source_file);
    }
    writer.visit(
        major_version,
        ACC_SUPER | ACC_SYNTHETIC,
        tag_name,
        Some("java/lang/Object"),
        &[],
    );
    writer
}

fn slot_size(ty: &Ty) -> u16 {
    if matches!(ty.erasure(), Ty::Long | Ty::Double) {
        2
    } else {
        1
    }
}

fn collect_nest_decls(
    decl: &TypeDecl,
    nest_classes: &mut HashSet<Ustr>,
    private_fields: &mut HashMap<(Ustr, Ustr), PrivateFieldInfo>,
    private_methods: &mut HashMap<(Ustr, Ustr, String), PrivateMethodInfo>,
) {
    nest_classes.insert(decl.name);
    for field in &decl.fields {
        if field.access_flags & ACC_PRIVATE != 0 {
            private_fields.insert(
                (decl.name, field.name),
                PrivateFieldInfo {
                    ty: field.ty.clone(),
                    descriptor: field.ty.descriptor(),
                    is_static: field.access_flags & ACC_STATIC != 0,
                },
            );
        }
    }
    for method in &decl.methods {
        if method.access_flags & ACC_PRIVATE != 0 {
            let desc = method.signature.descriptor();
            private_methods.insert(
                (decl.name, method.name, desc),
                PrivateMethodInfo {
                    params: method.signature.params.clone(),
                    return_ty: method.signature.return_type.clone(),
                    is_static: method.access_flags & ACC_STATIC != 0,
                },
            );
        }
    }
    if matches!(decl.kind, TypeDeclKind::Enum) {
        // Enum constants and values/valueOf are synthetic/public, no private constructors leak externally.
    }
    // A class without an explicit constructor gets an implicit default constructor
    // whose access matches the class (private for a private nested class). Register
    // it so cross-class instantiation from a nestmate can be bridged for --target < 11.
    let has_constructor = decl.methods.iter().any(|method| method.name == "<init>");
    if matches!(decl.kind, TypeDeclKind::Class)
        && !has_constructor
        && decl.access_flags & ACC_PRIVATE != 0
    {
        private_methods.insert(
            (decl.name, Ustr::from("<init>"), "()V".to_string()),
            PrivateMethodInfo {
                params: Vec::new(),
                return_ty: Ty::Void,
                is_static: false,
            },
        );
    }
    for inner in &decl.inner_types {
        collect_nest_decls(inner, nest_classes, private_fields, private_methods);
    }
}
