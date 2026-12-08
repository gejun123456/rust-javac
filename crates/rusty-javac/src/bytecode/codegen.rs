use crate::bytecode::lambda::LambdaTable;
use crate::bytecode::nest_bridges::NestBridgeTable;
use crate::call_resolver::ClassCatalog;
use crate::classfile::{ClassFileWriter, Label, MethodWriter};
use crate::hir::{AnonymousClassInfo, Block, CapturedField, FieldDecl, MethodDecl, OuterThisInfo};
use crate::ty::{MethodSig, Ty};
use rust_asm::opcodes;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use ustr::Ustr;

#[derive(Clone)]
pub struct FieldInfo {
    pub ty: Ty,
    pub access_flags: u16,
}

#[derive(Clone)]
pub struct CleanupResource {
    pub ty: Ty,
    pub slot: u16,
    pub closed_slot: u16,
    pub is_interface: bool,
}

#[derive(Default)]
pub struct MonitorRegions {
    pub start: Option<Label>,
    pub ranges: Vec<(Label, Label)>,
}

#[derive(Clone)]
pub struct CleanupMonitor {
    pub slot: u16,
    pub regions: Rc<RefCell<MonitorRegions>>,
}

#[derive(Clone)]
pub struct CleanupScope {
    pub resources: Vec<CleanupResource>,
    pub finally: Option<Block>,
    pub monitor: Option<CleanupMonitor>,
}

#[derive(Clone, Copy)]
pub struct ControlTarget {
    pub label: Label,
    pub cleanup_depth: usize,
}

#[derive(Clone)]
pub struct YieldTarget {
    pub control: ControlTarget,
    pub ty: Ty,
    pub slot: u16,
    pub branches: Option<(Label, Label)>,
}

pub struct CodegenCtx<'a> {
    pub writer: &'a mut ClassFileWriter,
    pub catalog: ClassCatalog,
    pub class_name: Ustr,
    pub super_name: Ustr,
    pub return_ty: Ty,
    pub method_end_line: Option<u16>,
    pub before_super: bool,
    pub erased_call_result: Option<(usize, crate::hir::ExprId)>,
    pub target_call_result: Option<(usize, crate::hir::ExprId, Ty)>,
    pub active_call: Option<(usize, crate::hir::ExprId)>,
    pub active_call_line: Option<u16>,
    pub next_local: u16,
    pub locals: HashMap<Ustr, u16>,
    pub local_types: HashMap<Ustr, Ty>,
    pub local_constants: HashMap<Ustr, crate::hir::constant::ConstantValue>,
    pub fields: HashMap<Ustr, FieldInfo>,
    pub methods: HashMap<Ustr, MethodSig>,
    pub outer_this: Option<OuterThisInfo>,
    pub outer_fields: HashMap<Ustr, CapturedField>,
    pub enclosing_static_owner: Option<Ustr>,
    pub captured_locals: Vec<CapturedField>,
    pub break_labels: Vec<ControlTarget>,
    pub continue_labels: Vec<ControlTarget>,
    pub labeled_break_labels: Vec<(Ustr, ControlTarget)>,
    pub labeled_continue_labels: Vec<(Ustr, ControlTarget)>,
    pub cleanup_scopes: Vec<CleanupScope>,
    pub yield_targets: Vec<YieldTarget>,
    pub condition_constants: HashMap<(usize, crate::hir::ExprId), Option<bool>>,
    pub(crate) lambdas: LambdaTable,
    pub(crate) bridges: Option<Rc<RefCell<NestBridgeTable>>>,
}

impl<'a> CodegenCtx<'a> {
    pub fn new(writer: &'a mut ClassFileWriter, class_name: Ustr, catalog: &ClassCatalog) -> Self {
        Self {
            writer,
            catalog: catalog.for_calling_class(class_name.as_str()),
            class_name,
            super_name: Ustr::from("java/lang/Object"),
            return_ty: Ty::Void,
            method_end_line: None,
            before_super: false,
            erased_call_result: None,
            target_call_result: None,
            active_call: None,
            active_call_line: None,
            next_local: 0,
            locals: HashMap::new(),
            local_types: HashMap::new(),
            local_constants: HashMap::new(),
            fields: HashMap::new(),
            methods: HashMap::new(),
            outer_this: None,
            outer_fields: HashMap::new(),
            enclosing_static_owner: None,
            captured_locals: Vec::new(),
            break_labels: Vec::new(),
            continue_labels: Vec::new(),
            labeled_break_labels: Vec::new(),
            labeled_continue_labels: Vec::new(),
            cleanup_scopes: Vec::new(),
            yield_targets: Vec::new(),
            condition_constants: HashMap::new(),
            lambdas: HashMap::new(),
            bridges: None,
        }
    }

    pub fn set_super_name(&mut self, super_name: Ustr) {
        self.super_name = super_name;
    }

    pub fn set_fields(&mut self, fields: &[FieldDecl]) {
        self.fields.clear();
        for field in fields {
            self.fields.insert(
                field.name,
                FieldInfo {
                    ty: field.ty.clone(),
                    access_flags: field.access_flags,
                },
            );
        }
    }

    pub fn set_methods(&mut self, methods: &[MethodDecl]) {
        self.methods.clear();
        for method in methods {
            let mut sig = method.signature.clone();
            sig.access_flags = method.access_flags;
            self.methods.insert(method.name, sig);
        }
    }

    pub fn set_anonymous_info(&mut self, info: Option<&AnonymousClassInfo>) {
        self.captured_locals = info
            .map(|info| info.captured_locals.clone())
            .unwrap_or_default();
        self.outer_this = info.and_then(|info| info.outer_this.clone());
        self.enclosing_static_owner =
            info.and_then(|info| info.enclosing_static_owner)
                .or_else(|| {
                    self.class_name
                        .as_str()
                        .rsplit_once('$')
                        .map(|(owner, _)| Ustr::from(owner))
                });
        self.outer_fields.clear();
        if let Some(info) = info {
            for field in &info.outer_fields {
                self.outer_fields
                    .insert(field.source_name.unwrap_or(field.name), field.clone());
            }
        }
    }

    pub fn begin_method(&mut self, method: &MethodDecl) {
        self.return_ty = method.signature.return_type.clone();
        self.method_end_line = method.end_line;
        self.next_local = 0;
        self.locals.clear();
        self.local_types.clear();
        self.local_constants.clear();

        if method.access_flags & crate::classfile::ACC_STATIC == 0 {
            self.next_local = 1;
        }

        for param in &method.params {
            let slot = self.next_local;
            self.locals.insert(param.name, slot);
            self.local_types.insert(param.name, param.ty.clone());
            self.next_local += param.ty.size() as u16;
        }
    }

    pub fn alloc_local(&mut self, name: Ustr, ty: Ty) -> u16 {
        self.local_constants.remove(&name);
        let slot = self.next_local;
        self.locals.insert(name, slot);
        self.local_types.insert(name, ty.clone());
        self.next_local += ty.size() as u16;
        slot
    }

    pub fn alloc_temp(&mut self, ty: &Ty) -> u16 {
        let slot = self.next_local;
        self.next_local += ty.size() as u16;
        slot
    }

    pub fn get_local(&self, name: Ustr) -> Option<u16> {
        self.locals.get(&name).copied()
    }

    pub fn local_ty(&self, name: Ustr) -> Option<Ty> {
        self.local_types.get(&name).cloned()
    }

    pub fn field_ty(&self, name: Ustr) -> Option<Ty> {
        self.fields
            .get(&name)
            .filter(|field| {
                field.access_flags & crate::classfile::ACC_SYNTHETIC == 0
                    || name.as_str() != "this$0"
            })
            .map(|field| field.ty.clone())
            .or_else(|| {
                self.catalog
                    .enclosing_field(self.class_name.as_str(), name.as_str())
                    .map(|field| field.ty)
            })
            .or_else(|| {
                self.captured_locals
                    .iter()
                    .find(|cap| cap.source_name == Some(name))
                    .map(|cap| cap.ty.clone())
            })
            .or_else(|| self.outer_fields.get(&name).map(|field| field.ty.clone()))
            .or_else(|| {
                self.outer_this.as_ref().and_then(|outer_this| {
                    self.catalog
                        .resolve_field(&outer_this.ty, name.as_str())
                        .map(|field| field.ty)
                })
            })
            .or_else(|| {
                self.enclosing_static_owner.and_then(|owner| {
                    self.catalog
                        .resolve_lexical_static_field(owner.as_str(), name.as_str())
                        .map(|field| field.ty)
                })
            })
    }

    pub fn field_is_static(&self, name: Ustr) -> bool {
        self.fields
            .get(&name)
            .is_some_and(|field| field.access_flags & crate::classfile::ACC_STATIC != 0)
    }

    pub fn field_is_instance(&self, name: Ustr) -> bool {
        self.fields
            .get(&name)
            .is_some_and(|field| field.access_flags & crate::classfile::ACC_STATIC == 0)
    }

    pub fn method_sig(&self, name: Ustr) -> Option<MethodSig> {
        self.methods.get(&name).cloned()
    }

    pub fn control_target(&self, label: Label) -> ControlTarget {
        ControlTarget {
            label,
            cleanup_depth: self.cleanup_scopes.len(),
        }
    }

    pub fn push_labeled_loop(
        &mut self,
        label: Ustr,
        break_label: ControlTarget,
        continue_label: ControlTarget,
    ) {
        self.labeled_break_labels.push((label, break_label));
        self.labeled_continue_labels.push((label, continue_label));
    }

    pub fn pop_labeled_loop(&mut self) {
        self.labeled_break_labels.pop();
        self.labeled_continue_labels.pop();
    }

    pub fn find_break_target(&self, label: Option<Ustr>) -> Option<ControlTarget> {
        match label {
            Some(label) => self
                .labeled_break_labels
                .iter()
                .rev()
                .find_map(|(name, target)| (*name == label).then_some(*target)),
            None => self.break_labels.last().copied(),
        }
    }

    pub fn find_continue_target(&self, label: Option<Ustr>) -> Option<ControlTarget> {
        match label {
            Some(label) => self
                .labeled_continue_labels
                .iter()
                .rev()
                .find_map(|(name, target)| (*name == label).then_some(*target)),
            None => self.continue_labels.last().copied(),
        }
    }

    pub(crate) fn emit_get_field(
        &self, mw: &mut MethodWriter, is_static: bool, owner: &str, name: &str, descriptor: &str,
    ) { self.emit_get_field_on(mw, is_static, owner, name, descriptor, None); }

    pub(crate) fn emit_get_field_on(
        &self,
        mw: &mut MethodWriter,
        is_static: bool,
        owner: &str,
        name: &str,
        descriptor: &str,
        receiver: Option<&Ty>,
    ) {
        if let Some(bridges) = &self.bridges
            && let Some((syn_name, syn_desc)) = bridges.borrow_mut().request_field_get(
                self.class_name.as_str(),
                owner,
                name,
                descriptor,
                is_static,
            )
        {
            mw.visit_method_insn(opcodes::INVOKESTATIC, owner, &syn_name, &syn_desc, false);
            return;
        }
        if let Some(host) = self.protected_field_host(owner, name, if is_static { None } else { receiver })
            && let Some(bridges) = &self.bridges
            && let Some((name, desc)) = bridges.borrow_mut().request_lexical_access(&host, owner, name, descriptor, 0, is_static) {
            mw.visit_method_insn(opcodes::INVOKESTATIC, &host, &name, &desc, false);
            return;
        }
        let symbolic_owner = if is_static {
            Some(self.static_symbolic_owner(owner, receiver,
                self.catalog.declared_field(owner, name).map_or(0, |field| field.access_flags)))
        } else { self.accessible_receiver_owner(owner, receiver) };
        mw.visit_field_insn(
            if is_static {
                opcodes::GETSTATIC
            } else {
                opcodes::GETFIELD
            },
            symbolic_owner.as_deref().unwrap_or(owner),
            name,
            descriptor,
        );
    }

    pub(crate) fn emit_put_field_on(
        &self,
        mw: &mut MethodWriter,
        is_static: bool,
        owner: &str,
        name: &str,
        descriptor: &str,
        receiver: Option<&Ty>,
    ) {
        if let Some(bridges) = &self.bridges
            && let Some((name, desc)) = bridges.borrow_mut().request_field_set(
                self.class_name.as_str(),
                owner,
                name,
                descriptor,
                is_static,
            )
        {
            mw.visit_method_insn(opcodes::INVOKESTATIC, owner, &name, &desc, false);
            return;
        }
        if let Some(host) = self.protected_field_host(owner, name, if is_static { None } else { receiver })
            && let Some(bridges) = &self.bridges
            && let Some((name, desc)) = bridges.borrow_mut().request_lexical_access(&host, owner, name, descriptor, 1, is_static) {
            mw.visit_method_insn(opcodes::INVOKESTATIC, &host, &name, &desc, false);
            return;
        }
        let symbolic_owner = if is_static {
            Some(self.static_symbolic_owner(owner, receiver,
                self.catalog.declared_field(owner, name).map_or(0, |field| field.access_flags)))
        } else { self.accessible_receiver_owner(owner, receiver) };
        mw.visit_field_insn(
            if is_static {
                opcodes::PUTSTATIC
            } else {
                opcodes::PUTFIELD
            },
            symbolic_owner.as_deref().unwrap_or(owner),
            name,
            descriptor,
        );
    }

    fn accessible_receiver_owner(&self, declaration: &str, receiver: Option<&Ty>) -> Option<String> {
        if declaration.starts_with('[') || self.catalog.type_accessible_from(&Ty::class(declaration), self.class_name.as_str()) { return None; }
        let implicit;
        let receiver = if let Some(receiver) = receiver { receiver } else {
            let mut current = Ty::Class(self.class_name);
            loop {
                if self.catalog.is_reference_assignable(&current, &Ty::class(declaration)) { break; }
                current = self.catalog.enclosing_instance(&current.internal_name())?;
            }
            implicit = current;
            &implicit
        };
        if self.catalog.type_accessible_from(receiver, self.class_name.as_str())
            && self.catalog.is_reference_assignable(receiver, &Ty::class(declaration))
        {
            Some(receiver.erasure().internal_name())
        } else { None }
    }

    fn static_symbolic_owner(&self, declaration: &str, qualifier: Option<&Ty>, access: u16) -> String {
        if access & crate::classfile::ACC_SYNTHETIC != 0 || declaration == "java/lang/Object" { return declaration.to_owned(); }
        if let Some(ty) = qualifier { return ty.internal_name(); }
        if !self.catalog.is_interface(self.class_name.as_str())
            && self.catalog.is_subtype(self.class_name.as_str(), declaration) {
            self.class_name.to_string()
        } else {
            declaration.to_owned()
        }
    }

    fn protected_field_host(&self, owner: &str, name: &str, receiver: Option<&Ty>) -> Option<String> {
        let field = self.catalog.declared_field(owner, name)?;
        self.protected_access_host(owner, field.access_flags, receiver)
    }

    fn protected_access_host(&self, owner: &str, access: u16, receiver: Option<&Ty>) -> Option<String> {
        if access & crate::classfile::ACC_PROTECTED == 0
            || owner.rsplit_once('/').map(|x| x.0) == self.class_name.as_str().rsplit_once('/').map(|x| x.0) { return None; }
        if self.catalog.is_subtype(self.class_name.as_str(), owner)
            && receiver.is_none_or(|ty| self.catalog.is_reference_assignable(ty, &Ty::Class(self.class_name))) { return None; }
        let mut lexical = self.class_name.as_str();
        while let Some((outer, _)) = lexical.rsplit_once('$') {
            if self.catalog.is_subtype(outer, owner)
                && receiver.is_none_or(|ty| self.catalog.is_reference_assignable(ty, &Ty::class(outer))) { return Some(outer.into()); }
            lexical = outer;
        }
        None
    }

    pub(crate) fn emit_call_line(&self, mw: &mut MethodWriter) {
        if let Some(line) = self.active_call_line {
            let label = crate::classfile::Label::new();
            mw.visit_label(label);
            mw.visit_line_number(line, label);
        }
    }

    pub(crate) fn emit_method_invoke(
        &self, mw: &mut MethodWriter, opcode: u8, owner: &str, name: &str, descriptor: &str, is_interface: bool,
    ) { self.emit_method_invoke_on(mw, opcode, owner, name, descriptor, is_interface, None); }

    pub(crate) fn emit_method_invoke_on(
        &self,
        mw: &mut MethodWriter,
        opcode: u8,
        owner: &str,
        name: &str,
        descriptor: &str,
        is_interface: bool,
        receiver: Option<&Ty>,
    ) {
        self.emit_call_line(mw);
        if let Some(bridges) = &self.bridges {
            if opcode == opcodes::INVOKEVIRTUAL
                && owner == self.class_name.as_str()
                && bridges
                    .borrow()
                    .is_private_method_in_class(owner, name, descriptor)
            {
                mw.visit_method_insn(opcodes::INVOKESPECIAL, owner, name, descriptor, false);
                return;
            }
            if let Some((syn_name, syn_desc)) = bridges.borrow_mut().request_method_call(
                self.class_name.as_str(),
                owner,
                name,
                descriptor,
                opcode == opcodes::INVOKESTATIC,
            ) {
                mw.visit_method_insn(opcodes::INVOKESTATIC, owner, &syn_name, &syn_desc, false);
                return;
            }
            if let Some(host) = self.protected_access_host(owner, crate::classfile::ACC_PROTECTED,
                if opcode == opcodes::INVOKESTATIC { None } else { receiver })
                && self.catalog.declared_methods(owner).iter().any(|m| m.name == name && m.descriptor == descriptor
                    && m.access_flags & crate::classfile::ACC_PROTECTED != 0)
                && let Some((syn_name, syn_desc)) = bridges.borrow_mut().request_lexical_access(&host,
                    owner, name, descriptor, 3, opcode == opcodes::INVOKESTATIC) {
                mw.visit_method_insn(opcodes::INVOKESTATIC, &host, &syn_name, &syn_desc, false);
                return;
            }
        }
        let symbolic_owner = if opcode == opcodes::INVOKESTATIC && !is_interface {
            Some(self.static_symbolic_owner(owner, receiver,
                self.catalog.declared_method_access_flags(owner, name, descriptor)))
        } else if opcode != opcodes::INVOKESPECIAL { self.accessible_receiver_owner(owner, receiver) }
        else { None };
        let (opcode, is_interface) = if opcode != opcodes::INVOKESTATIC && opcode != opcodes::INVOKESPECIAL
            && let Some(owner) = &symbolic_owner {
            let is_interface = self.catalog.is_interface(owner);
            (if is_interface { opcodes::INVOKEINTERFACE } else { opcodes::INVOKEVIRTUAL }, is_interface)
        } else { (opcode, is_interface) };
        mw.visit_method_insn(opcode, symbolic_owner.as_deref().unwrap_or(owner), name, descriptor, is_interface);
    }

    pub(crate) fn emit_constructor_invoke(
        &self,
        mw: &mut MethodWriter,
        owner: &str,
        descriptor: &str,
    ) {
        if let Some(bridges) = &self.bridges
            && let Some(bridge_desc) = bridges.borrow_mut().request_private_constructor(
                self.class_name.as_str(),
                owner,
                descriptor,
            )
        {
            mw.visit_insn(opcodes::ACONST_NULL);
            mw.visit_method_insn(opcodes::INVOKESPECIAL, owner, "<init>", &bridge_desc, false);
            return;
        }
        mw.visit_method_insn(opcodes::INVOKESPECIAL, owner, "<init>", descriptor, false);
    }
}
