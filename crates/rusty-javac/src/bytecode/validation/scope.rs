use crate::hir::{ExprId, StmtId, constant::ConstantValue};
use crate::ty::Ty;
use std::collections::{HashMap, HashSet};
use std::{cell::RefCell, rc::Rc};
use ustr::Ustr;

#[derive(Default)]
pub(super) struct GuardSites {
    pub reads: HashSet<ExprId>,
    pub writes: HashSet<ExprId>,
}

#[derive(Default)]
pub(super) struct LocalFinality {
    pub names: HashSet<Ustr>,
    pub guards: GuardSites,
    pub expressions: HashMap<ExprId, HashSet<Ustr>>,
    pub statements: HashMap<StmtId, HashSet<Ustr>>,
}

impl LocalFinality {
    pub fn contains(&self, name: &Ustr) -> bool {
        self.names.contains(name)
    }
    pub fn expression(&self, expr: ExprId, name: &Ustr) -> bool {
        self.expressions
            .get(&expr)
            .is_some_and(|names| names.contains(name))
    }
    pub fn statement(&self, stmt: StmtId, name: &Ustr) -> bool {
        self.statements
            .get(&stmt)
            .is_some_and(|names| names.contains(name))
    }
}

#[derive(Clone, Default)]
pub(super) struct MethodScope {
    pub loop_depth: usize,
    pub switch_depth: usize,
    pub labels: HashMap<Ustr, bool>,
    pub locals: HashMap<Ustr, Ty>,
    pub declared_type_variables: HashSet<crate::ty::TypeVariableId>,
    pub final_locals: HashSet<Ustr>,
    pub final_pattern_locals: HashSet<Ustr>,
    pub initialized_finals: HashSet<Ustr>,
    pub uninitialized_locals: HashSet<Ustr>,
    pub uninitialized_fields: HashSet<Ustr>,
    pub initializer_position: Option<(usize, bool)>,
    pub constants: HashMap<Ustr, ConstantValue>,
    pub return_ty: Option<Ty>,
    pub in_init: bool,
    pub is_static: bool,
    pub expr_types: Rc<RefCell<HashMap<ExprId, Ty>>>,
    pub diamond_targets: Rc<RefCell<HashMap<ExprId, Vec<Ty>>>>,
    // Flow facts are computed once for the whole body, including closures.
    // Nested validation scopes only read them; keep branch clones inexpensive.
    pub non_effectively_final: Rc<LocalFinality>,
    pub allowed_throws: Vec<Ty>,
    pub inferred_throws: Rc<RefCell<HashMap<crate::ty::TypeVariableId, Ty>>>,
    pub defer_method_throws: bool,
    pub try_frames: Vec<(Vec<Ty>, Rc<RefCell<Vec<Ty>>>, bool)>,
    pub catch_precise_throws: HashMap<Ustr, Vec<Ty>>,
    pub forbid_enum_static_owner: Option<Ustr>,
    pub in_anon_ctor: bool,
    pub in_member_reference: bool,
    pub before_super_ctor: bool,
    pub in_colon_switch: bool,
    pub uninit_switch_vars: HashSet<Ustr>,
    pub line: Option<u16>,
}
