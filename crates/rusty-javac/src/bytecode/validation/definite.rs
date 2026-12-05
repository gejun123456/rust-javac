//! Definite assignment and unassignment of local variables (JLS 16).
//!
//! Keep assignment facts separate from the type/name environment. Branches join
//! definite assignments by intersection and possible final writes by union.
//! Abrupt paths retain their facts until their loop, label, switch or finally
//! handles them. A constant condition's impossible arm has vacuous DA facts,
//! while its syntactic final writes still participate in DU checks.
use super::ValidateResult;
use crate::bytecode::error::BytecodeError;
use crate::call_resolver::ClassCatalog;
use crate::hir::{
    constant::{self, ConstantValue},
    *,
};
use std::collections::{HashMap, HashSet};
use ustr::Ustr;

#[derive(Clone, Default)]
struct State {
    locals: HashMap<Ustr, bool>,
    fields: HashMap<Ustr, (Ustr, bool)>,
    assigned: HashSet<Ustr>,
    written: HashSet<Ustr>,
    reachable_writes: HashSet<Ustr>,
    constants: HashMap<Ustr, ConstantValue>,
    vacuous: bool,
}

impl State {
    fn declare(&mut self, name: Ustr, final_: bool, assigned: bool) {
        self.locals.insert(name, final_);
        self.assigned.remove(&name);
        self.written.remove(&name);
        self.reachable_writes.remove(&name);
        self.constants.remove(&name);
        if assigned {
            self.assigned.insert(name);
            if final_ {
                self.written.insert(name);
                self.reachable_writes.insert(name);
            }
        }
    }

    fn retain(&mut self, outer: &HashMap<Ustr, bool>) {
        self.locals.retain(|name, _| outer.contains_key(name));
        self.assigned.retain(|name| outer.contains_key(name));
        self.written.retain(|name| outer.contains_key(name));
        self.reachable_writes
            .retain(|name| outer.contains_key(name));
        self.constants.retain(|name, _| outer.contains_key(name));
    }
}

fn join(a: Option<State>, b: Option<State>) -> Option<State> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(mut a), Some(b)) => {
            a.locals.retain(|name, _| b.locals.contains_key(name));
            if a.vacuous && !b.vacuous {
                a.assigned = b.assigned.clone();
            } else if !b.vacuous {
                a.assigned.retain(|name| b.assigned.contains(name));
            }
            if a.vacuous && !b.vacuous {
                a.written = b.written;
                a.reachable_writes = b.reachable_writes;
            } else if !b.vacuous {
                a.written.extend(b.written);
                a.reachable_writes.extend(b.reachable_writes);
            }
            a.constants
                .retain(|name, value| b.constants.get(name) == Some(value));
            a.vacuous &= b.vacuous;
            a.assigned.retain(|name| a.locals.contains_key(name));
            a.written.retain(|name| a.locals.contains_key(name));
            a.reachable_writes
                .retain(|name| a.locals.contains_key(name));
            Some(a)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Exit {
    Return,
    Throw,
    Break(Option<Ustr>),
    Continue(Option<Ustr>),
    Yield(bool),
}
type Exits = HashMap<Exit, State>;

fn exit(exits: &mut Exits, kind: Exit, state: State) {
    let merged = join(exits.remove(&kind), Some(state)).unwrap();
    exits.insert(kind, merged);
}

#[derive(Default)]
struct Flow {
    normal: Option<State>,
    exits: Exits,
}

impl Flow {
    fn normal(state: State) -> Self {
        Self {
            normal: Some(state),
            exits: Exits::new(),
        }
    }
    fn append(&mut self, other: Flow) {
        self.normal = join(self.normal.take(), other.normal);
        for (kind, state) in other.exits {
            exit(&mut self.exits, kind, state);
        }
    }
    fn retain(&mut self, outer: &HashMap<Ustr, bool>) {
        if let Some(state) = &mut self.normal {
            state.retain(outer);
        }
        for state in self.exits.values_mut() {
            state.retain(outer);
        }
    }
}

struct Condition {
    yes: Option<State>,
    no: Option<State>,
}
impl Condition {
    fn unknown(state: Option<State>) -> Self {
        Self {
            yes: state.clone(),
            no: state,
        }
    }
    fn normal(self) -> Option<State> {
        join(self.yes, self.no)
    }
}

pub(super) fn method(
    method: &MethodDecl,
    catalog: &ClassCatalog,
    owner: Ustr,
) -> ValidateResult<()> {
    let Some(block) = &method.root_block else {
        return Ok(());
    };
    let mut state = State::default();
    for param in &method.params {
        state.declare(param.name, param.is_final, true);
    }
    Checker {
        body: &method.body,
        catalog,
        owner,
        line: method.source_line,
        decl: None,
        this_owner: None,
        try_writes: Vec::new(),
    }
    .block(block, state)?;
    Ok(())
}

pub(super) fn initializer(
    body: &Body,
    block: &Block,
    catalog: &ClassCatalog,
    owner: Ustr,
) -> ValidateResult<()> {
    Checker {
        body,
        catalog,
        owner,
        line: None,
        decl: None,
        this_owner: None,
        try_writes: Vec::new(),
    }
    .block(block, State::default())?;
    Ok(())
}

pub(super) fn field(field: &FieldDecl, catalog: &ClassCatalog, owner: Ustr) -> ValidateResult<()> {
    if let Some(expr) = field.initializer {
        Checker {
            body: &field.body,
            catalog,
            owner,
            line: None,
            decl: None,
            this_owner: None,
            try_writes: Vec::new(),
        }
        .expr(expr, State::default(), &mut Exits::new())?;
    }
    Ok(())
}

pub(super) fn class(decl: &TypeDecl, catalog: &ClassCatalog) -> ValidateResult<()> {
    use crate::classfile::{ACC_FINAL, ACC_STATIC, ACC_SYNTHETIC};
    let finals = decl
        .fields
        .iter()
        .filter(|field| {
            field.access_flags & ACC_FINAL != 0 && field.access_flags & ACC_SYNTHETIC == 0
        })
        .collect::<Vec<_>>();
    if finals.is_empty() {
        return Ok(());
    }
    let initial = |static_: bool| {
        let mut state = State::default();
        for field in &finals {
            let own_phase = (field.access_flags & ACC_STATIC != 0) == static_;
            let key = Ustr::from(&format!("#field:{}", field.name));
            // Fields with declaration initializers are not blank finals. Their
            // qualified self-reads may observe the JVM default value; assigning
            // to them elsewhere is forbidden from the start (HASINIT in javac).
            state.declare(key, true, !own_phase || field.initializer.is_some());
            state.fields.insert(field.name, (key, own_phase));
        }
        state
    };
    let initialize = |static_: bool, mut state: Option<State>| -> ValidateResult<Option<State>> {
        for index in 0..=decl.fields.len() {
            for init in decl
                .initializers
                .iter()
                .filter(|init| init.before_field == index && init.is_static == static_)
            {
                if let Some(input) = state.take() {
                    state = Checker {
                        body: &init.body,
                        catalog,
                        owner: decl.name,
                        line: None,
                        decl: Some(decl),
                        this_owner: None,
                        try_writes: Vec::new(),
                    }
                    .block(&init.block, input)?
                    .normal;
                }
            }
            let Some(field) = decl.fields.get(index) else {
                continue;
            };
            if (field.access_flags & ACC_STATIC != 0) != static_ {
                continue;
            }
            if let Some(expr) = field.initializer {
                if let Some(input) = state.take() {
                    let checker = &mut Checker {
                        body: &field.body,
                        catalog,
                        owner: decl.name,
                        line: None,
                        decl: Some(decl),
                        this_owner: None,
                        try_writes: Vec::new(),
                    };
                    state = checker.expr(expr, input, &mut Exits::new())?;
                }
            }
        }
        Ok(state)
    };
    let ensure = |state: &State, static_: bool, line| -> ValidateResult<()> {
        if state.vacuous {
            return Ok(());
        }
        for field in &finals {
            if (field.access_flags & ACC_STATIC != 0) == static_ {
                let key = state.fields[&field.name].0;
                if !state.assigned.contains(&key) {
                    return Err(BytecodeError::at_line(
                        format!("variable {} might not have been initialized", field.name),
                        line,
                    )
                    .with_code("B0106"));
                }
            }
        }
        Ok(())
    };
    if let Some(state) = initialize(true, Some(initial(true)))? {
        ensure(&state, true, None)?;
    }
    let instance = initialize(false, Some(initial(false)))?;
    let constructors = decl
        .methods
        .iter()
        .filter(|method| method.name == "<init>")
        .collect::<Vec<_>>();
    if constructors.is_empty() {
        if let Some(state) = &instance {
            ensure(state, false, None)?;
        }
    }
    for method in constructors {
        let Some(block) = &method.root_block else {
            continue;
        };
        let delegates = block.stmts.first().is_some_and(|stmt| matches!(method.body.stmts[*stmt],
            Stmt::Expr(expr) if matches!(&method.body.exprs[expr], Expr::ConstructorCall {owner, ..} if owner.internal_name() == decl.name.as_str())));
        let input = if delegates {
            Some(initial(false))
        } else {
            instance.clone()
        };
        let Some(mut state) = input else {
            continue;
        };
        for param in &method.params {
            state.declare(param.name, param.is_final, true);
        }
        let flow = Checker {
            body: &method.body,
            catalog,
            owner: decl.name,
            line: method.source_line,
            decl: Some(decl),
            this_owner: None,
            try_writes: Vec::new(),
        }
        .block(block, state)?;
        if let Some(state) = &flow.normal {
            ensure(state, false, method.source_line)?;
        }
        if let Some(state) = flow.exits.get(&Exit::Return) {
            ensure(state, false, method.source_line)?;
        }
    }
    Ok(())
}

struct Checker<'a> {
    body: &'a Body,
    catalog: &'a ClassCatalog,
    owner: Ustr,
    line: Option<u16>,
    decl: Option<&'a TypeDecl>,
    this_owner: Option<Ustr>,
    try_writes: Vec<HashSet<Ustr>>,
}

impl Checker<'_> {
    fn read(&self, state: &State, name: Ustr) -> ValidateResult<()> {
        let name = self.variable(state, name);
        if !state.vacuous && state.locals.contains_key(&name) && !state.assigned.contains(&name) {
            let source_name = name.as_str().trim_start_matches("#field:");
            if name.as_str().starts_with("#field:")
                && self.catalog.class_access_flags(self.owner.as_str()) & crate::classfile::ACC_ENUM
                    != 0
                && self
                    .catalog
                    .resolve_field(&crate::ty::Ty::Class(self.owner), source_name)
                    .is_some_and(|field| field.access_flags & crate::classfile::ACC_STATIC != 0)
            {
                return Err(BytecodeError::at_line(
                    "illegal reference to static field from enum initializer",
                    self.line,
                )
                .with_code("B0106"));
            }
            return Err(BytecodeError::at_line(
                format!(
                    "variable {} might not have been initialized",
                    name.as_str().trim_start_matches("#field:")
                ),
                self.line,
            )
            .with_code("B0106"));
        }
        Ok(())
    }

    fn write(&mut self, state: &mut State, name: Ustr) -> ValidateResult<()> {
        let name = self.variable(state, name);
        if let Some(final_) = state.locals.get(&name) {
            if *final_ && state.written.contains(&name) {
                return Err(BytecodeError::at_line(
                    format!(
                        "cannot assign a value to final variable {}",
                        name.as_str().trim_start_matches("#field:")
                    ),
                    self.line,
                )
                .with_code("B0106"));
            }
            state.assigned.insert(name);
            if *final_ {
                state.written.insert(name);
                if !state.vacuous {
                    state.reachable_writes.insert(name);
                    for writes in &mut self.try_writes {
                        writes.insert(name);
                    }
                }
            }
        }
        Ok(())
    }

    fn variable(&self, state: &State, name: Ustr) -> Ustr {
        if state.locals.contains_key(&name) {
            name
        } else {
            state.fields.get(&name).map_or(name, |field| field.0)
        }
    }

    fn own_field(&self, state: &State, mut target: ExprId, field: Ustr) -> Option<Ustr> {
        while let Expr::Parens(inner) = self.body.exprs[target] {
            target = inner;
        }
        let own = match &self.body.exprs[target] {
            Expr::This => self.this_owner.is_none_or(|owner| owner == self.owner),
            // javac Flow.visitSelect tracks only IDENT this (with parens),
            // matching TreeInfo.isThisQualifier. Outer.this and C.x reads
            // are ordinary qualified accesses, even in their own initializer.
            _ => false,
        };
        own.then(|| state.fields.get(&field).map(|field| field.0))
            .flatten()
    }

    fn anonymous_creation(&self, name: Ustr, state: &State) -> ValidateResult<()> {
        fn find(decl: &TypeDecl, name: Ustr) -> Option<&TypeDecl> {
            if decl.name == name {
                return Some(decl);
            }
            decl.inner_types.iter().find_map(|inner| find(inner, name))
        }
        let Some(root) = self.decl else {
            return Ok(());
        };
        let Some(decl) = find(root, name) else {
            return Ok(());
        };
        let mut state = state.clone();
        // An anonymous initializer executes now. Ordinary methods execute later.
        // Shadow by source name, but retain owner-qualified Outer.this accesses.
        for field in &decl.fields {
            state.declare(field.name, false, true);
        }
        for (key, _) in state.fields.values() {
            state.written.insert(*key);
        }
        for index in 0..=decl.fields.len() {
            for init in decl
                .initializers
                .iter()
                .filter(|init| !init.is_static && init.before_field == index)
            {
                let flow = Checker {
                    body: &init.body,
                    catalog: self.catalog,
                    owner: self.owner,
                    line: self.line,
                    decl: Some(root),
                    this_owner: Some(decl.name),
                    try_writes: Vec::new(),
                }
                .block(&init.block, state)?;
                let Some(after) = flow.normal else {
                    return Ok(());
                };
                state = after;
            }
            if let Some(field) = decl.fields.get(index)
                && field.access_flags & crate::classfile::ACC_STATIC == 0
                && let Some(expr) = field.initializer
            {
                let result = Checker {
                    body: &field.body,
                    catalog: self.catalog,
                    owner: self.owner,
                    line: self.line,
                    decl: Some(root),
                    this_owner: Some(decl.name),
                    try_writes: Vec::new(),
                }
                .expr(expr, state, &mut Exits::new())?;
                let Some(after) = result else {
                    return Ok(());
                };
                state = after;
            }
        }
        Ok(())
    }

    fn constant(&self, id: ExprId, state: &State) -> Option<ConstantValue> {
        constant::evaluate(self.body, id, &mut |owner, name| {
            if owner.is_none() && state.locals.contains_key(&Ustr::from(name)) {
                return state.constants.get(&Ustr::from(name)).cloned();
            }
            owner.map_or_else(
                || self.catalog.constant_in_scope(self.owner.as_str(), name),
                |owner| self.catalog.constant_value(owner, name),
            )
        })
    }

    fn block(&mut self, block: &Block, state: State) -> ValidateResult<Flow> {
        let outer = state.locals.clone();
        let mut flow = Flow::normal(state);
        for id in &block.stmts {
            let Some(input) = flow.normal.take() else {
                break;
            };
            let next = self.stmt(*id, input)?;
            flow.normal = next.normal;
            for (kind, state) in next.exits {
                exit(&mut flow.exits, kind, state);
            }
        }
        flow.retain(&outer);
        Ok(flow)
    }

    fn optional_stmt(&mut self, id: Option<StmtId>, state: Option<State>) -> ValidateResult<Flow> {
        match (id, state) {
            (Some(id), Some(state)) => self.stmt(id, state),
            (None, state) => Ok(Flow {
                normal: state,
                exits: Exits::new(),
            }),
            (_, None) => Ok(Flow::default()),
        }
    }

    fn stmt(&mut self, id: StmtId, state: State) -> ValidateResult<Flow> {
        let previous = self.line;
        self.line = self.body.stmt_lines.get(&id).copied().or(previous);
        let mut flow = Flow::default();
        match self.body.stmts[id].clone() {
            Stmt::Empty => flow.normal = Some(state),
            Stmt::LocalClass { captures, .. } => {
                for capture in captures {
                    self.read(&state, capture.source_name.unwrap_or(capture.name))?;
                }
                flow.normal = Some(state);
            }
            Stmt::LocalVar(var) => {
                let mut state = state;
                state.declare(var.name, var.is_final, false);
                if let Some(init) = var.initializer {
                    let constant = var
                        .is_final
                        .then(|| self.constant(init, &state).and_then(|v| v.cast(&var.ty)))
                        .flatten();
                    flow.normal = self.expr(init, state, &mut flow.exits)?;
                    if let Some(state) = &mut flow.normal {
                        self.write(state, var.name)?;
                        if let Some(value) = constant {
                            state.constants.insert(var.name, value);
                        }
                    }
                } else {
                    flow.normal = Some(state);
                }
            }
            Stmt::Expr(expr) => flow.normal = self.expr(expr, state, &mut flow.exits)?,
            Stmt::Return(expr) => {
                let state = if let Some(expr) = expr {
                    self.expr(expr, state, &mut flow.exits)?
                } else {
                    Some(state)
                };
                if let Some(state) = state {
                    exit(&mut flow.exits, Exit::Return, state);
                }
            }
            Stmt::Throw(expr) => {
                if let Some(state) = self.expr(expr, state, &mut flow.exits)? {
                    exit(&mut flow.exits, Exit::Throw, state);
                }
            }
            Stmt::Yield(expr) => {
                let condition = self.condition(expr, state, &mut flow.exits)?;
                if let Some(state) = condition.yes {
                    exit(&mut flow.exits, Exit::Yield(true), state);
                }
                if let Some(state) = condition.no {
                    exit(&mut flow.exits, Exit::Yield(false), state);
                }
            }
            Stmt::Break(label) => exit(&mut flow.exits, Exit::Break(label), state),
            Stmt::Continue(label) => exit(&mut flow.exits, Exit::Continue(label), state),
            Stmt::Block(block) => flow = self.block(&block, state)?,
            Stmt::Synchronized(expr, block) => {
                if let Some(state) = self.expr(expr, state, &mut flow.exits)? {
                    flow.append(self.block(&block, state)?);
                }
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let condition = self.condition(condition, state, &mut flow.exits)?;
                let yes = self.optional_stmt(Some(then_branch), condition.yes)?;
                let no = self.optional_stmt(else_branch, condition.no)?;
                // Statement DU accounts for writes in syntactically present
                // constant branches; impossible boolean expression outcomes
                // instead have vacuous DU facts. Keep reachable loop writes
                // separate so a dead branch cannot create a cyclic write.
                let writes = yes
                    .normal
                    .iter()
                    .chain(no.normal.iter())
                    .flat_map(|state| state.written.iter().copied())
                    .collect::<HashSet<_>>();
                flow.append(yes);
                flow.append(no);
                if let Some(state) = &mut flow.normal {
                    state.written.extend(writes);
                }
            }
            Stmt::While { condition, body } => {
                flow = self.loop_stmt(Some(condition), body, &[], state, false, None)?
            }
            Stmt::Do { body, condition } => {
                flow = self.loop_stmt(Some(condition), body, &[], state, true, None)?
            }
            Stmt::For {
                init,
                condition,
                update,
                body,
            } => {
                flow = self.for_stmt(init, condition, &update, body, state, None)?;
            }
            Stmt::ForEach {
                var_name,
                iterable,
                body,
                ..
            } => {
                if let Some(state) = self.expr(iterable, state, &mut flow.exits)? {
                    let outer = state.locals.clone();
                    let mut iteration = state.clone();
                    iteration.declare(var_name, false, true);
                    let mut body_flow = self.stmt(body, iteration)?;
                    let back = join(
                        body_flow.normal.take(),
                        body_flow.exits.remove(&Exit::Continue(None)),
                    );
                    if let Some(back) = back {
                        let mut repeated = state.clone();
                        repeated.declare(var_name, false, true);
                        repeated
                            .written
                            .extend(back.reachable_writes.iter().copied());
                        repeated.reachable_writes.extend(back.reachable_writes);
                        body_flow.append(self.stmt(body, repeated)?);
                    }
                    flow.normal = join(Some(state), body_flow.exits.remove(&Exit::Break(None)));
                    for (kind, state) in body_flow.exits {
                        exit(&mut flow.exits, kind, state);
                    }
                    flow.retain(&outer);
                }
            }
            Stmt::Labeled { label, body } => {
                flow = match self.body.stmts[body].clone() {
                    Stmt::While { condition, body } => {
                        self.loop_stmt(Some(condition), body, &[], state, false, Some(label))?
                    }
                    Stmt::Do { condition, body } => {
                        self.loop_stmt(Some(condition), body, &[], state, true, Some(label))?
                    }
                    Stmt::For {
                        init,
                        condition,
                        update,
                        body,
                    } => self.for_stmt(init, condition, &update, body, state, Some(label))?,
                    _ => self.stmt(body, state)?,
                };
                flow.normal = join(
                    flow.normal.take(),
                    flow.exits.remove(&Exit::Break(Some(label))),
                );
            }
            Stmt::Switch { selector, cases } => flow = self.switch(selector, &cases, state)?,
            Stmt::Try(statement) => flow = self.try_stmt(&statement, state)?,
            Stmt::Assert { condition, message } => {
                let original = state.clone();
                let condition = self.condition(condition, state, &mut flow.exits)?;
                let checked = condition.yes;
                if let Some(state) = condition.no {
                    let failed = if let Some(message) = message {
                        self.expr(message, state, &mut flow.exits)?
                    } else {
                        Some(state)
                    };
                    // The detail expression is evaluated only on the path
                    // that throws AssertionError. Its writes do not reach the
                    // normal successor, but do reach enclosing catch/finally.
                    if let Some(state) = failed.filter(|state| !state.vacuous) {
                        exit(&mut flow.exits, Exit::Throw, state);
                    }
                }
                let mut output = original;
                if let Some(checked) = checked.filter(|state| !state.vacuous) {
                    output.written.extend(checked.written);
                    output.reachable_writes.extend(checked.reachable_writes);
                }
                flow.normal = Some(output);
            }
        }
        if let Some(state) = &mut flow.normal {
            let final_patterns = crate::hir::pattern::final_after_statement(self.body, id);
            for (name, _) in crate::hir::pattern::after_statement(self.body, id) {
                if !state.locals.contains_key(&name) {
                    state.declare(name, final_patterns.contains(&name), true);
                }
            }
        }
        self.line = previous;
        Ok(flow)
    }

    fn for_stmt(
        &mut self,
        init: Option<StmtId>,
        condition: Option<ExprId>,
        update: &[ExprId],
        body: StmtId,
        state: State,
        label: Option<Ustr>,
    ) -> ValidateResult<Flow> {
        let outer = state.locals.clone();
        // For initializer declarations remain in scope through the loop.
        let mut entry = Flow::normal(state);
        if let Some(init) = init {
            let ids = match &self.body.stmts[init] {
                Stmt::Block(block) => block.stmts.clone(),
                _ => vec![init],
            };
            for id in ids {
                if let Some(state) = entry.normal.take() {
                    let next = self.stmt(id, state)?;
                    entry.normal = next.normal;
                    for (kind, state) in next.exits {
                        exit(&mut entry.exits, kind, state);
                    }
                }
            }
        }
        if let Some(state) = entry.normal.take() {
            entry.append(self.loop_stmt(condition, body, update, state, false, label)?);
        }
        entry.retain(&outer);
        Ok(entry)
    }

    fn loop_stmt(
        &mut self,
        condition: Option<ExprId>,
        body: StmtId,
        update: &[ExprId],
        entry: State,
        do_first: bool,
        label: Option<Ustr>,
    ) -> ValidateResult<Flow> {
        let mut head = entry.clone();
        loop {
            let mut flow = Flow::default();
            let mut before_body = Some(head.clone());
            if !do_first {
                if let Some(condition) = condition {
                    let split = self.condition(condition, head.clone(), &mut flow.exits)?;
                    before_body = split.yes;
                    flow.normal = split.no;
                }
            }
            let mut body_flow = self.optional_stmt(Some(body), before_body)?;
            let mut back = join(
                body_flow.normal.take(),
                body_flow.exits.remove(&Exit::Continue(None)),
            );
            if let Some(label) = label {
                back = join(back, body_flow.exits.remove(&Exit::Continue(Some(label))));
            }
            for expr in update {
                if let Some(state) = back.take() {
                    back = self.expr(*expr, state, &mut body_flow.exits)?;
                }
            }
            if do_first {
                if let (Some(condition), Some(state)) = (condition, back.take()) {
                    let split = self.condition(condition, state, &mut body_flow.exits)?;
                    back = split.yes;
                    flow.normal = split.no;
                }
            }
            flow.normal = join(
                flow.normal.take(),
                body_flow.exits.remove(&Exit::Break(None)),
            );
            if let Some(label) = label {
                flow.normal = join(
                    flow.normal.take(),
                    body_flow.exits.remove(&Exit::Break(Some(label))),
                );
            }
            for (kind, state) in body_flow.exits {
                exit(&mut flow.exits, kind, state);
            }
            let mut next = entry.clone();
            if let Some(back) = back.filter(|state| !state.vacuous) {
                next.written.extend(back.reachable_writes.iter().copied());
                next.reachable_writes.extend(back.reachable_writes);
            }
            // Entry is always one predecessor, so its DA facts already form the
            // loop-head fixed point. DU additionally accumulates backedge writes.
            if next.written == head.written {
                flow.retain(&entry.locals);
                return Ok(flow);
            }
            head = next;
        }
    }

    fn switch(
        &mut self,
        selector: ExprId,
        cases: &[SwitchCase],
        state: State,
    ) -> ValidateResult<Flow> {
        let mut flow = Flow::default();
        let Some(entry) = self.expr(selector, state, &mut flow.exits)? else {
            return Ok(flow);
        };
        let mut fallthrough = None;
        let mut default = false;
        let mut declarations = HashMap::new();
        for case in cases {
            let (statements, arrow) = match case {
                SwitchCase::Case { body, is_arrow, .. } => (body, *is_arrow),
                SwitchCase::Default { body, is_arrow } => {
                    default = true;
                    (body, *is_arrow)
                }
            };
            let mut direct = entry.clone();
            if !arrow {
                for (name, final_) in &declarations {
                    direct.declare(*name, *final_, false);
                }
            }
            let mut incoming = if arrow {
                direct
            } else {
                join(Some(direct), fallthrough.take()).unwrap()
            };
            if let SwitchCase::Case { pattern, is_pattern, .. } = case {
                if *is_pattern {
                    if let Some(matched) = self.condition(*pattern, incoming.clone(), &mut flow.exits)?.yes { incoming = matched; }
                    else { incoming.vacuous = true; }
                } else {
                    // Literal replacement retains the original variable reads.
                    self.expr(*pattern, incoming.clone(), &mut Exits::new())?;
                }
            }
            let mut path = Flow::normal(incoming);
            for statement in statements {
                if !arrow && let Stmt::LocalVar(var) = &self.body.stmts[*statement] {
                    declarations.insert(var.name, var.is_final);
                }
                if let Some(state) = path.normal.take() {
                    let next = self.stmt(*statement, state)?;
                    path.normal = next.normal;
                    for (kind, state) in next.exits {
                        exit(&mut path.exits, kind, state);
                    }
                }
            }
            flow.normal = join(flow.normal.take(), path.exits.remove(&Exit::Break(None)));
            if arrow {
                flow.normal = join(flow.normal.take(), path.normal);
            } else {
                fallthrough = path.normal;
            }
            for (kind, state) in path.exits {
                exit(&mut flow.exits, kind, state);
            }
        }
        flow.normal = join(flow.normal.take(), fallthrough);
        if !default && !self.body.exhaustive_switch_selectors.contains(&selector) {
            flow.normal = join(flow.normal.take(), Some(entry.clone()));
        }
        flow.retain(&entry.locals);
        Ok(flow)
    }

    fn try_stmt(&mut self, statement: &TryStmt, state: State) -> ValidateResult<Flow> {
        let outer = state.locals.clone();
        let entry = state.clone();
        // Unlike normal/abrupt terminal facts, uninitsTry also observes writes
        // on paths that never complete (Flow.AssignAnalyzer.uninitsTry).
        self.try_writes.push(HashSet::new());
        let mut flow = Flow::normal(state);
        for resource in &statement.resources {
            if let Some(state) = flow.normal.take() {
                flow.normal = if let Some(init) = resource.initializer {
                    self.expr(init, state, &mut flow.exits)?
                } else {
                    Some(state)
                };
                if let Some(state) = &mut flow.normal {
                    state.declare(resource.name, true, true);
                }
            }
        }
        if let Some(state) = flow.normal.take() {
            flow.append(self.block(&statement.body, state)?);
        }
        let mut possible_writes = self.try_writes.pop().unwrap();
        let mut catch_entry = entry.clone();
        catch_entry.written.extend(possible_writes.iter().copied());
        catch_entry
            .reachable_writes
            .extend(possible_writes.iter().copied());
        if let Some(normal) = &flow.normal {
            catch_entry.written.extend(normal.written.iter().copied());
            catch_entry
                .reachable_writes
                .extend(normal.reachable_writes.iter().copied());
        }
        for state in flow.exits.values() {
            catch_entry.written.extend(state.written.iter().copied());
            catch_entry
                .reachable_writes
                .extend(state.reachable_writes.iter().copied());
        }
        for catch in &statement.catches {
            self.try_writes.push(HashSet::new());
            let mut state = catch_entry.clone();
            state.declare(
                catch.var_name,
                catch.is_final || catch.caught_types.len() > 1,
                true,
            );
            flow.append(self.block(&catch.body, state)?);
            possible_writes.extend(self.try_writes.pop().unwrap());
        }
        if let Some(finally) = &statement.finally {
            // JLS 16.2.15: DA on entry to finally comes from before try. DU
            // additionally excludes every final written in try/catch.
            let mut final_entry = entry;
            final_entry.written.extend(possible_writes.iter().copied());
            final_entry
                .reachable_writes
                .extend(possible_writes.iter().copied());
            if let Some(normal) = &flow.normal {
                final_entry.written.extend(normal.written.iter().copied());
                final_entry
                    .reachable_writes
                    .extend(normal.reachable_writes.iter().copied());
            }
            for state in flow.exits.values() {
                final_entry.written.extend(state.written.iter().copied());
                final_entry
                    .reachable_writes
                    .extend(state.reachable_writes.iter().copied());
            }
            let final_flow = self.block(finally, final_entry.clone())?;
            let mut output = Flow {
                normal: None,
                exits: final_flow.exits,
            };
            if let Some(after) = final_flow.normal {
                let assigned = after
                    .assigned
                    .difference(&final_entry.assigned)
                    .copied()
                    .collect::<Vec<_>>();
                let written = after
                    .written
                    .difference(&final_entry.written)
                    .copied()
                    .collect::<Vec<_>>();
                let reachable = after
                    .reachable_writes
                    .difference(&final_entry.reachable_writes)
                    .copied()
                    .collect::<Vec<_>>();
                let apply = |mut state: State| {
                    state.assigned.extend(assigned.iter().copied());
                    state.written.extend(written.iter().copied());
                    state.reachable_writes.extend(reachable.iter().copied());
                    state
                };
                output.normal = flow.normal.map(&apply);
                for (kind, state) in flow.exits {
                    exit(&mut output.exits, kind, apply(state));
                }
            }
            flow = output;
        }
        flow.retain(&outer);
        Ok(flow)
    }

    fn condition(
        &mut self,
        id: ExprId,
        state: State,
        exits: &mut Exits,
    ) -> ValidateResult<Condition> {
        match self.body.exprs[id].clone() {
            Expr::Parens(inner) => self.condition(inner, state, exits),
            Expr::Instanceof { expr, .. } => {
                let state = self.expr(expr, state, exits)?;
                let mut split = Condition::unknown(state);
                let finals = crate::hir::pattern::finals(self.body, id);
                if let Some(state) = &mut split.yes {
                    for name in crate::hir::pattern::condition(self.body, id).0.keys() { state.declare(*name, finals.contains(name), true); }
                }
                Ok(split)
            }
            Expr::Unary {
                op: UnaryOp::Not,
                operand,
            } => {
                let split = self.condition(operand, state, exits)?;
                Ok(Condition {
                    yes: split.no,
                    no: split.yes,
                })
            }
            Expr::Binary {
                op: BinaryOp::AndAnd,
                left,
                right,
            } => {
                let left = self.condition(left, state, exits)?;
                let right = if let Some(state) = left.yes {
                    self.condition(right, state, exits)?
                } else {
                    Condition::unknown(None)
                };
                Ok(Condition {
                    yes: right.yes,
                    no: join(left.no, right.no),
                })
            }
            Expr::Binary {
                op: BinaryOp::OrOr,
                left,
                right,
            } => {
                let left = self.condition(left, state, exits)?;
                let right = if let Some(state) = left.no {
                    self.condition(right, state, exits)?
                } else {
                    Condition::unknown(None)
                };
                Ok(Condition {
                    yes: join(left.yes, right.yes),
                    no: right.no,
                })
            }
            Expr::Ternary {
                condition,
                then_expr,
                else_expr,
            } => {
                let split = self.condition(condition, state, exits)?;
                let a = if let Some(state) = split.yes {
                    self.condition(then_expr, state, exits)?
                } else {
                    Condition::unknown(None)
                };
                let b = if let Some(state) = split.no {
                    self.condition(else_expr, state, exits)?
                } else {
                    Condition::unknown(None)
                };
                Ok(Condition {
                    yes: join(a.yes, b.yes),
                    no: join(a.no, b.no),
                })
            }
            Expr::Switch {
                selector, cases, ..
            } => {
                let mut flow = self.switch(selector, &cases, state)?;
                let yes = flow.exits.remove(&Exit::Yield(true));
                let no = flow.exits.remove(&Exit::Yield(false));
                for (kind, state) in flow.exits {
                    exit(exits, kind, state);
                }
                Ok(Condition { yes, no })
            }
            _ => {
                let state = self.expr(id, state, exits)?;
                let mut split = Condition::unknown(state);
                if let Some(state) = &split.yes {
                    if let Some(ConstantValue::Boolean(value)) = self.constant(id, state) {
                        if value {
                            if let Some(state) = &mut split.no {
                                state.vacuous = true;
                            }
                        } else if let Some(state) = &mut split.yes {
                            state.vacuous = true;
                        }
                    }
                }
                Ok(split)
            }
        }
    }

    fn expr(
        &mut self,
        id: ExprId,
        state: State,
        exits: &mut Exits,
    ) -> ValidateResult<Option<State>> {
        enum Task {
            Eval(ExprId),
            Read(Ustr),
            Write(Ustr),
            Delegation,
            Anonymous(Ustr),
        }
        let mut work = vec![Task::Eval(id)];
        let mut state = Some(state);
        while let Some(task) = work.pop() {
            let Some(current) = &mut state else {
                break;
            };
            if let Task::Eval(id) = &task && let Some(name) = self.body.constant_read_sources.get(id) {
                self.read(current, *name)?;
            }
            match task {
                Task::Read(name) => self.read(current, name)?,
                Task::Write(name) => self.write(current, name)?,
                Task::Delegation => {
                    for (key, _) in current.fields.values() {
                        current.assigned.insert(*key);
                        current.written.insert(*key);
                        current.reachable_writes.insert(*key);
                    }
                }
                Task::Anonymous(name) => self.anonymous_creation(name, current)?,
                Task::Eval(id) => match self.body.exprs[id].clone() {
                    Expr::Ident(name) => self.read(current, name)?,
                    Expr::Assign { target, op, value } => {
                        let mut target = target;
                        while let Expr::Parens(inner) = self.body.exprs[target] {
                            target = inner;
                        }
                        if let Expr::Ident(name) = self.body.exprs[target] {
                            work.push(Task::Write(name));
                            work.push(Task::Eval(value));
                            if op != AssignOp::Plain {
                                work.push(Task::Read(name));
                            }
                        } else if let Expr::FieldAccess {
                            target: receiver,
                            field,
                        } = self.body.exprs[target]
                            && let Some(key) = self.own_field(current, receiver, field)
                        {
                            work.push(Task::Write(key));
                            work.push(Task::Eval(value));
                            if op != AssignOp::Plain {
                                work.push(Task::Read(key));
                            }
                            work.push(Task::Eval(receiver));
                        } else {
                            work.push(Task::Eval(value));
                            work.push(Task::Eval(target));
                        }
                    }
                    Expr::Unary {
                        op: UnaryOp::PreInc | UnaryOp::PreDec,
                        operand,
                    }
                    | Expr::PostInc(operand)
                    | Expr::PostDec(operand) => {
                        let mut operand = operand;
                        while let Expr::Parens(inner) = self.body.exprs[operand] {
                            operand = inner;
                        }
                        if let Expr::Ident(name) = self.body.exprs[operand] {
                            work.push(Task::Write(name));
                        } else if let Expr::FieldAccess { target, field } = self.body.exprs[operand]
                            && let Some(key) = self.own_field(current, target, field)
                        {
                            work.push(Task::Write(key));
                        }
                        work.push(Task::Eval(operand));
                    }
                    Expr::Binary {
                        op: BinaryOp::AndAnd | BinaryOp::OrOr,
                        ..
                    }
                    | Expr::Ternary { .. }
                    | Expr::Switch { .. } => {
                        state = self.condition(id, state.take().unwrap(), exits)?.normal();
                    }
                    Expr::Binary { left, right, .. } => {
                        work.push(Task::Eval(right));
                        work.push(Task::Eval(left));
                    }
                    Expr::FieldAccess { target, field } => {
                        if let Some(key) = self.own_field(current, target, field) {
                            work.push(Task::Read(key));
                        }
                        work.push(Task::Eval(target));
                    }
                    Expr::MethodRef { target, .. } => work.push(Task::Eval(target)),
                    Expr::Unary { operand, .. }
                    | Expr::Cast { expr: operand, .. }
                    | Expr::Instanceof { expr: operand, .. }
                    | Expr::Parens(operand) => work.push(Task::Eval(operand)),
                    Expr::ArrayAccess { array, index } => {
                        work.push(Task::Eval(index));
                        work.push(Task::Eval(array));
                    }
                    Expr::MethodCall { target, args, .. } => {
                        work.extend(args.into_iter().rev().map(Task::Eval));
                        if let Some(target) = target {
                            work.push(Task::Eval(target));
                        }
                    }
                    Expr::ConstructorCall {
                        owner,
                        args,
                        enclosing_instance,
                    } => {
                        if owner.internal_name() == self.owner.as_str() {
                            work.push(Task::Delegation);
                        }
                        work.extend(args.into_iter().rev().map(Task::Eval));
                        if let Some(target) = enclosing_instance {
                            work.push(Task::Eval(target));
                        }
                    }
                    Expr::NewObject {
                        class,
                        args,
                        anonymous,
                    } => {
                        if let Some(info) = &anonymous {
                            if !info.is_local && info.class_name.as_str() != class.internal_name() {
                                work.push(Task::Anonymous(info.class_name));
                            }
                            work.extend(
                                info.captured_locals
                                    .iter()
                                    .map(|cap| Task::Read(cap.source_name.unwrap_or(cap.name))),
                            );
                        }
                        work.extend(args.into_iter().rev().map(Task::Eval));
                        if let Some(expr) = anonymous
                            .as_ref()
                            .and_then(|info| info.super_enclosing_instance)
                        {
                            work.push(Task::Eval(expr));
                        }
                        if let Some(target) = anonymous.and_then(|info| info.enclosing_instance) {
                            work.push(Task::Eval(target));
                        }
                    }
                    Expr::NewArray {
                        dimensions,
                        initializer,
                        ..
                    } => {
                        if let Some(initializer) = initializer {
                            work.extend(initializer.elements.into_iter().rev().map(Task::Eval));
                        }
                        work.extend(dimensions.into_iter().flatten().rev().map(Task::Eval));
                    }
                    Expr::Lambda {
                        params,
                        body,
                        captured_locals,
                        reference,
                        ..
                    } => {
                        for cap in &captured_locals {
                            self.read(current, cap.source_name.unwrap_or(cap.name))?;
                        }
                        if let Some(LambdaReference::BoundMethod { receiver, .. }) = &reference {
                            work.push(Task::Eval(*receiver));
                        }
                        if reference.is_none() {
                            let outer_tries = std::mem::take(&mut self.try_writes);
                            let mut inner = current.clone();
                            inner.vacuous = false;
                            for cap in captured_locals {
                                inner.assigned.insert(cap.source_name.unwrap_or(cap.name));
                            }
                            for param in params {
                                inner.declare(param.name, param.is_final, true);
                            }
                            match body {
                                LambdaBody::Expr(expr) => {
                                    self.expr(expr, inner, &mut Exits::new())?;
                                }
                                LambdaBody::Block(block) => {
                                    self.block(&block, inner)?;
                                }
                            }
                            self.try_writes = outer_tries;
                        }
                    }
                    _ => {}
                },
            }
        }
        Ok(state)
    }
}
