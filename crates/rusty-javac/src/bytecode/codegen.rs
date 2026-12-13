use crate::bytecode::lambda::LambdaTable;
use crate::bytecode::nest_bridges::NestBridgeTable;
use crate::call_resolver::ClassCatalog;
use crate::classfile::{ClassFileWriter, Label, MethodWriter};
use crate::hir::{AnonymousClassInfo, Block, CapturedField, FieldDecl, MethodDecl, OuterThisInfo, TypeDecl};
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

pub(crate) struct ClassMemberTables<'a> {
    declaration: &'a TypeDecl,
    fields: std::cell::OnceCell<Rc<HashMap<Ustr, FieldInfo>>>,
    methods: std::cell::OnceCell<Rc<HashMap<Ustr, MethodSig>>>,
}

impl<'a> ClassMemberTables<'a> {
    pub(crate) fn new(declaration: &'a TypeDecl) -> Self {
        Self {
            declaration,
            fields: std::cell::OnceCell::new(),
            methods: std::cell::OnceCell::new(),
        }
    }

    fn fields(&self) -> Rc<HashMap<Ustr, FieldInfo>> {
        Rc::clone(self.fields.get_or_init(|| Rc::new(self.declaration.fields.iter().map(|field| (field.name, FieldInfo {
                ty: field.ty.clone(), access_flags: field.access_flags,
            })).collect())))
    }

    fn methods(&self) -> Rc<HashMap<Ustr, MethodSig>> {
        Rc::clone(self.methods.get_or_init(|| Rc::new(self.declaration.methods.iter().map(|method| {
                let mut signature = method.signature.clone();
                signature.access_flags = method.access_flags;
                (method.name, signature)
            }).collect())))
    }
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
    // Prepared once per class; method contexts share read-only hash indices.
    shared_fields: Option<Rc<HashMap<Ustr, FieldInfo>>>,
    shared_methods: Option<Rc<HashMap<Ustr, MethodSig>>>,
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

#[cfg(test)]
mod member_context_tests {
    use super::*;

    #[test]
    fn shared_members_preserve_owned_lookup_and_replacement_semantics() {
        let parse = crate::parser::Parser::parse("class Members { int value; static long label; static int pick(int x){return x;} long pick(long x){return x;} }");
        assert!(parse.errors.is_empty());
        let catalog = ClassCatalog::platform();
        let syntax = crate::ast::JavaSyntaxNode::new_root(parse.green_node);
        let unit = crate::hir::lowering::lower_with_catalog(&syntax, &catalog).unwrap();
        let declaration = &unit.type_decls[0];
        let mut owned_writer = ClassFileWriter::with_catalog(catalog.clone());
        let mut borrowed_writer = ClassFileWriter::with_catalog(catalog.clone());
        let mut owned = CodegenCtx::new(&mut owned_writer, declaration.name, &catalog);
        owned.set_fields(&declaration.fields);
        owned.set_methods(&declaration.methods);
        let members = ClassMemberTables::new(declaration);
        let mut borrowed = CodegenCtx::with_class_members(&mut borrowed_writer, declaration.name, &catalog, &members);
        for name in ["value", "label", "absent"] {
            let name = Ustr::from(name);
            assert_eq!(borrowed.field_ty(name), owned.field_ty(name));
            assert_eq!(borrowed.field_is_static(name), owned.field_is_static(name));
            assert_eq!(borrowed.field_is_instance(name), owned.field_is_instance(name));
        }
        let name = Ustr::from("pick");
        let actual = borrowed.method_sig(name).unwrap();
        let expected = owned.method_sig(name).unwrap();
        assert_eq!(actual.descriptor(), expected.descriptor());
        assert_eq!(actual.access_flags, expected.access_flags);
        assert_eq!(actual.descriptor(), "(J)J");
        borrowed.set_fields(&declaration.fields[..1]);
        assert!(borrowed.field_info(Ustr::from("label")).is_none());
        borrowed.set_methods(&[]);
        assert!(borrowed.method_sig(name).is_none());
    }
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
            shared_fields: None,
            shared_methods: None,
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

    pub(crate) fn with_class_members(
        writer: &'a mut ClassFileWriter,
        class_name: Ustr,
        catalog: &ClassCatalog,
        members: &ClassMemberTables<'_>,
    ) -> Self {
        let mut context = Self::new(writer, class_name, catalog);
        context.shared_fields = Some(members.fields());
        context.shared_methods = Some(members.methods());
        context
    }

    pub fn set_fields(&mut self, fields: &[FieldDecl]) {
        self.shared_fields = None;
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
        self.shared_methods = None;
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
        self.field_info(name)
            .filter(|(_, flags)| {
                flags & crate::classfile::ACC_SYNTHETIC == 0
                    || name.as_str() != "this$0"
            })
            .map(|(ty, _)| ty.clone())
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
        self.field_info(name).is_some_and(|(_, flags)| flags & crate::classfile::ACC_STATIC != 0)
    }

    pub fn field_is_instance(&self, name: Ustr) -> bool {
        self.field_info(name).is_some_and(|(_, flags)| flags & crate::classfile::ACC_STATIC == 0)
    }

    pub(crate) fn field_info(&self, name: Ustr) -> Option<(&Ty, u16)> {
        self.fields.get(&name).or_else(|| self.shared_fields.as_ref()?.get(&name))
            .map(|field| (&field.ty, field.access_flags))
    }

    pub fn method_sig(&self, name: Ustr) -> Option<MethodSig> {
        self.methods.get(&name).or_else(|| self.shared_methods.as_ref()?.get(&name)).cloned()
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
        self.emit_get_field_qualified(mw, is_static, owner, name, descriptor, receiver, receiver);
    }

    pub(crate) fn emit_get_field_qualified(
        &self, mw: &mut MethodWriter, is_static: bool, owner: &str, name: &str,
        descriptor: &str, receiver: Option<&Ty>, qualifier: Option<&Ty>,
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
        let symbolic_owner = self.field_symbolic_owner(owner, name, descriptor, qualifier);
        if let Some(host) = self.protected_field_host(owner, name, if is_static { None } else { receiver })
            && let Some(bridges) = &self.bridges
            && let Some((name, desc)) = bridges.borrow_mut().request_lexical_access_on_receiver(&host, owner, &symbolic_owner, name, descriptor, 0, is_static,
                &self.lexical_bridge_receiver(&host, &symbolic_owner)) {
            mw.visit_method_insn(opcodes::INVOKESTATIC, &host, &name, &desc, false);
            return;
        }
        mw.visit_field_insn(
            if is_static {
                opcodes::GETSTATIC
            } else {
                opcodes::GETFIELD
            },
            &symbolic_owner,
            name,
            descriptor,
        );
    }

    pub(crate) fn emit_put_field_qualified(
        &self, mw: &mut MethodWriter, is_static: bool, owner: &str, name: &str,
        descriptor: &str, receiver: Option<&Ty>, qualifier: Option<&Ty>,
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
        let symbolic_owner = self.field_symbolic_owner(owner, name, descriptor, qualifier);
        if let Some(host) = self.protected_field_host(owner, name, if is_static { None } else { receiver })
            && let Some(bridges) = &self.bridges
            && let Some((name, desc)) = bridges.borrow_mut().request_lexical_access_on_receiver(&host, owner, &symbolic_owner, name, descriptor, 1, is_static,
                &self.lexical_bridge_receiver(&host, &symbolic_owner)) {
            mw.visit_method_insn(opcodes::INVOKESTATIC, &host, &name, &desc, false);
            return;
        }
        mw.visit_field_insn(
            if is_static {
                opcodes::PUTSTATIC
            } else {
                opcodes::PUTFIELD
            },
            &symbolic_owner,
            name,
            descriptor,
        );
    }

    fn field_symbolic_owner(&self, declaration: &str, name: &str, descriptor: &str, qualifier: Option<&Ty>) -> String {
        let flags = self.catalog.declared_field(declaration, name).map_or(0, |field| field.access_flags);
        if flags & crate::classfile::ACC_SYNTHETIC != 0 { return declaration.to_owned(); }
        // JLS 13.1: this is the qualifying type at the source access, not
        // necessarily the class that originally declared the selected field.
        if let Some(qualifier) = qualifier {
            let erased = qualifier.erasure();
            // A capture/intersection can erase to a bound that does not contain
            // the selected field. Such a bound cannot be its JVM Fieldref owner.
            let symbolic = if self.catalog.is_reference_assignable(&erased, &Ty::class(declaration))
            { erased } else { Ty::class(declaration) };
            return self.protected_receiver_type(declaration, flags, qualifier, symbolic).internal_name();
        }
        if flags & crate::classfile::ACC_STATIC != 0 {
            // A private outer field is not inherited. A same-name instance
            // field in an intermediate superclass must not become its owner.
            if flags & crate::classfile::ACC_PRIVATE != 0 { return declaration.to_owned(); }
            return self.static_symbolic_owner(declaration, None, flags);
        }
        let mut lexical = self.class_name.to_string();
        let mut visited = std::collections::HashSet::new();
        while visited.insert(lexical.clone()) {
            if lexical == declaration { return lexical; }
            if flags & crate::classfile::ACC_PRIVATE == 0
                && self.catalog.resolve_field(&Ty::class(&lexical), name).is_some_and(|field|
                    field.owner == declaration && field.descriptor == descriptor)
            { return lexical; }
            let outer = self.catalog.enclosing_instance(&lexical).map(|ty| ty.internal_name())
                .or_else(|| self.catalog.inner_class(&lexical).and_then(|info| info.outer_name));
            let Some(outer) = outer else { break; };
            lexical = outer;
        }
        declaration.to_owned()
    }

    pub(crate) fn emit_field_receiver_coercion(&self, mw: &mut MethodWriter, owner: &str,
        name: &str, descriptor: &str, receiver: &Ty, qualifier: &Ty) {
        let symbolic = Ty::class(&self.field_symbolic_owner(owner, name, descriptor, Some(qualifier)));
        let access = self.catalog.declared_field(owner, name).map_or(0, |field| field.access_flags);
        let target = self.protected_receiver_type(owner, access, receiver, symbolic);
        if !self.catalog.is_reference_assignable(&receiver.erasure(), &target) {
            crate::bytecode::expr_gen::cast(mw, receiver, &target);
        }
    }

    pub(crate) fn emit_method_receiver_coercion(&self, mw: &mut MethodWriter,
        declaration: &str, name: &str, descriptor: &str, receiver: &Ty) {
        let symbolic = Ty::class(&self.method_symbolic_owner(declaration, name, descriptor, Some(receiver))
            .unwrap_or_else(|| declaration.to_owned()));
        let access = self.catalog.declared_method_access_flags(declaration, name, descriptor);
        let target = self.protected_receiver_type(declaration, access, receiver, symbolic);
        if !self.catalog.is_reference_assignable(&receiver.erasure(), &target) {
            crate::bytecode::expr_gen::cast(mw, receiver, &target);
        }
    }

    fn accessible_receiver_owner(&self, declaration: &str, receiver: Option<&Ty>) -> Option<String> {
        if declaration == "java/lang/Object" || declaration.starts_with('[') { return None; }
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
        // Retain the established declaration owner for ordinary calls on
        // arbitrary visible receiver types. Qualify lexical this calls and
        // calls whose declaration class cannot be named by this class.
        if self.catalog.type_accessible_from(&Ty::class(declaration), self.class_name.as_str()) {
            let erased = receiver.erasure().internal_name();
            let mut lexical = Some(self.class_name.to_string());
            let mut matches_lexical = false;
            while let Some(owner) = lexical {
                if owner == erased { matches_lexical = true; break; }
                lexical = self.catalog.enclosing_instance(&owner).map(|outer| outer.erasure().internal_name());
            }
            if !matches_lexical { return None; }
        }
        if self.catalog.type_accessible_from(receiver, self.class_name.as_str())
            && self.catalog.is_reference_assignable(&receiver.erasure(), &Ty::class(declaration))
        {
            Some(receiver.erasure().internal_name())
        } else { None }
    }

    fn method_symbolic_owner(&self, declaration: &str, name: &str, descriptor: &str,
        receiver: Option<&Ty>) -> Option<String> {
        let owner = self.accessible_receiver_owner(declaration, receiver);
        if declaration == "java/lang/Object" || declaration.starts_with('[') { return owner; }
        if let Some(receiver) = receiver {
            let access = self.catalog.declared_method_access_flags(declaration, name, descriptor);
            let symbolic = Ty::class(owner.as_deref().unwrap_or(declaration));
            let target = self.protected_receiver_type(declaration, access, receiver, symbolic.clone());
            if target != symbolic { return Some(target.internal_name()); }
        }
        owner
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

    fn protected_receiver_type(&self, owner: &str, access: u16, receiver: &Ty, symbolic: Ty) -> Ty {
        if access & crate::classfile::ACC_PROTECTED == 0 || access & crate::classfile::ACC_STATIC != 0
            || owner.rsplit_once('/').map(|x| x.0) == self.class_name.as_str().rsplit_once('/').map(|x| x.0) {
            return symbolic;
        }
        // JVM protected access also constrains the stack receiver to the
        // accessing subclass, even when the source capture erases to its base.
        let current = Ty::Class(self.class_name);
        let host = if self.catalog.is_subtype(self.class_name.as_str(), owner)
            && self.catalog.is_reference_assignable(receiver, &current) {
            Some(current)
        } else {
            self.protected_access_host(owner, access, Some(receiver)).map(|host| Ty::class(&host))
        };
        match host {
            Some(host) if !self.catalog.is_reference_assignable(&symbolic, &host) => host,
            _ => symbolic,
        }
    }

    fn lexical_bridge_receiver(&self, host: &str, symbolic_owner: &str) -> String {
        // Keep a more specific qualifying receiver in the accessor signature.
        // A superclass qualifier still needs the host type for JVM protected access.
        if self.catalog.is_subtype(symbolic_owner, host) { symbolic_owner.to_owned() }
        else { host.to_owned() }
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
                && let Some((syn_name, syn_desc)) = {
                    let symbolic_owner = self.method_symbolic_owner(owner, name, descriptor, receiver).unwrap_or_else(|| owner.to_owned());
                    bridges.borrow_mut().request_lexical_access_on_receiver(&host,
                        owner, &symbolic_owner, name, descriptor, 3, opcode == opcodes::INVOKESTATIC,
                        &self.lexical_bridge_receiver(&host, &symbolic_owner))
                } {
                mw.visit_method_insn(opcodes::INVOKESTATIC, &host, &syn_name, &syn_desc, false);
                return;
            }
        }
        let symbolic_owner = if opcode == opcodes::INVOKESTATIC && !is_interface {
            Some(self.static_symbolic_owner(owner, receiver,
                self.catalog.declared_method_access_flags(owner, name, descriptor)))
        } else if opcode != opcodes::INVOKESPECIAL { self.method_symbolic_owner(owner, name, descriptor, receiver) }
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
