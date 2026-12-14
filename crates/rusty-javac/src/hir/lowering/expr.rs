use crate::ast::JavaSyntaxKind;
use crate::hir::infer::{self, TypeEnvironment};
use crate::hir::lowering::anonymous;
use crate::hir::lowering::literal;
use crate::hir::lowering::syntax::ExprToken;
use crate::hir::lowering::types::{TypeResolver, class_type_from_name, lower_type};
use crate::hir::lowering::{LowerError, LowerResult};
use crate::hir::*;
use crate::ty::Ty;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use ustr::Ustr;

#[derive(Default)]
pub(super) struct BodyBuilder {
    pub body: Body,
    pub(super) enclosing_method: Option<(String, String)>,
    pub(super) type_resolver: TypeResolver,
    local_scopes: Vec<HashMap<Ustr, Ty>>,
    local_constant_scopes: Vec<HashMap<Ustr, crate::hir::constant::ConstantValue>>,
    direct_local_class_scopes: Vec<HashSet<Ustr>>,
    pub(super) inherited_constants: HashMap<Ustr, crate::hir::constant::ConstantValue>,
    pub(super) active_lambda_params: Vec<Ustr>,
    refining_lambdas: HashSet<ExprId>,
    diamond_creations: HashSet<ExprId>,
    lambda_expression_owners: HashMap<ExprId, ExprId>,
    pattern_names: HashSet<Ustr>,
    inference_invocations: RefCell<HashMap<ExprId, u64>>,
    pub(super) pattern_input: Option<(Ty, ExprId)>,
    pub(super) anonymous_types: Vec<Arc<TypeDecl>>,
    pub(super) anonymous_counter: Rc<RefCell<std::collections::HashMap<String, u32>>>,
    pub(super) can_capture_this: bool,
    pub(super) constructor_arguments: bool,
    pub(super) enclosing_static_owner: Option<Ustr>,
    pub(super) outer_fields: Vec<CapturedField>,
}

impl BodyBuilder {
    fn with_explicit_type_arguments(&mut self, expr: ExprId, arguments: Vec<Ty>) -> ExprId {
        if !arguments.is_empty() {
            if let Expr::MethodCall {
                target,
                method,
                args,
            } = &self.body.exprs[expr]
            {
                let actual = args
                    .iter()
                    .map(|arg| self.invocation_arg_ty(*arg))
                    .collect::<Vec<_>>();
                if let Some(reference) = self.resolve_call_ref(*target, *method, &actual) {
                    let receiver = target
                        .map(|target| self.expr_ty(target))
                        .unwrap_or_else(|| self.type_resolver.current_class_ty());
                    if let Ok((reference, _)) = self
                        .type_resolver
                        .catalog
                        .with_explicit_type_arguments(reference, &receiver, &arguments)
                    {
                        self.body.expr_types.insert(expr, reference.return_ty);
                    }
                }
            }
            self.body.explicit_type_arguments.insert(expr, arguments);
        }
        expr
    }
    pub(super) fn new(type_resolver: TypeResolver) -> Self {
        let enclosing_static_owner = type_resolver.current_class_name().map(Ustr::from);
        Self {
            body: Body {
                declared_type_variables: type_resolver.declared_type_variables(),
                ..Body::default()
            },
            inherited_constants: type_resolver.lexical_constants.clone(),
            enclosing_static_owner,
            type_resolver,
            anonymous_counter: Rc::new(RefCell::new(std::collections::HashMap::new())),
            ..Self::default()
        }
    }

    pub(super) fn with_anonymous_context(
        type_resolver: TypeResolver,
        anonymous_counter: Rc<RefCell<std::collections::HashMap<String, u32>>>,
        can_capture_this: bool,
        enclosing_static_owner: Option<Ustr>,
        outer_fields: Vec<CapturedField>,
    ) -> Self {
        Self {
            body: Body {
                declared_type_variables: type_resolver.declared_type_variables(),
                ..Body::default()
            },
            inherited_constants: type_resolver.lexical_constants.clone(),
            type_resolver,
            anonymous_counter,
            can_capture_this,
            enclosing_static_owner,
            outer_fields,
            ..Self::default()
        }
    }

    pub(super) fn take_anonymous_types(&mut self) -> Vec<Arc<TypeDecl>> {
        if !self.anonymous_types.is_empty() && !self.lambda_expression_owners.is_empty() {
            let owners = std::mem::take(&mut self.lambda_expression_owners);
            anonymous::finish_lambda_classes(self, &owners);
            self.lambda_expression_owners = owners;
        }
        std::mem::take(&mut self.anonymous_types)
    }

    pub(super) fn alloc_stmt(&mut self, stmt: Stmt) -> StmtId {
        match &stmt {
            Stmt::Expr(expression) => { self.refine_joint_constructor(*expression, None); }
            Stmt::LocalVar(declaration) => if let Some(initializer) = declaration.initializer {
                self.refine_joint_constructor(initializer, Some(&declaration.ty));
            },
            _ => {}
        }
        self.body.stmts.alloc(stmt)
    }

    pub(super) fn alloc_stmt_at(&mut self, stmt: Stmt, line: u16) -> StmtId {
        let stmt_id = self.alloc_stmt(stmt);
        self.body.stmt_lines.insert(stmt_id, line);
        stmt_id
    }

    pub(super) fn enter_scope(&mut self) {
        self.type_resolver.enter_local_type_scope();
        self.local_scopes.push(HashMap::new());
        self.local_constant_scopes.push(HashMap::new());
        self.direct_local_class_scopes.push(HashSet::new());
    }

    pub(super) fn exit_scope(&mut self) {
        self.type_resolver.exit_local_type_scope();
        self.local_scopes.pop();
        self.local_constant_scopes.pop();
        self.direct_local_class_scopes.pop();
    }

    pub(super) fn finish_switch_case_scope(&mut self, declarations: &HashSet<Ustr>) {
        let locals = self.local_scopes.last().unwrap().iter()
            .filter(|(name, _)| declarations.contains(name)).map(|(name, ty)| (*name, ty.clone())).collect::<Vec<_>>();
        let constants = self.local_constant_scopes.last().unwrap().iter()
            .filter(|(name, _)| declarations.contains(name)).map(|(name, value)| (*name, value.clone())).collect::<Vec<_>>();
        let classes = self.direct_local_class_scopes.last().unwrap().clone();
        let class_types = self.type_resolver.local_type_bindings(&classes);
        self.exit_scope();
        for (name, internal) in class_types { self.type_resolver.register_local_type(&name, &internal); }
        for (name, ty) in locals { self.define_local(name, ty); }
        self.local_constant_scopes.last_mut().unwrap().extend(constants);
        self.direct_local_class_scopes.last_mut().unwrap().extend(classes);
    }

    pub(super) fn define_local_class(&mut self, name: Ustr) -> bool {
        if self
            .direct_local_class_scopes
            .iter()
            .any(|scope| scope.contains(&name))
        {
            return false;
        }
        if self.direct_local_class_scopes.is_empty() {
            self.enter_scope();
        }
        if let Some(scope) = self.direct_local_class_scopes.last_mut() {
            scope.insert(name);
        }
        true
    }

    pub(super) fn define_local(&mut self, name: Ustr, ty: Ty) {
        if self.local_scopes.is_empty() {
            self.enter_scope();
        }
        if let Some(scope) = self.local_scopes.last_mut() {
            scope.insert(name, ty);
        }
        self.local_constant_scopes.last_mut().unwrap().remove(&name);
    }

    pub(super) fn constant(&self, name: Ustr) -> Option<crate::hir::constant::ConstantValue> {
        for (scope, constants) in self
            .local_scopes
            .iter()
            .zip(&self.local_constant_scopes)
            .rev()
        {
            if scope.contains_key(&name) {
                return constants.get(&name).cloned();
            }
        }
        self.inherited_constants.get(&name).cloned()
    }

    pub(super) fn define_constant(&mut self, name: Ustr, init: ExprId, ty: &Ty) {
        let value = crate::hir::constant::evaluate(&self.body, init, &mut |owner, field| {
            if let Some(owner) = owner {
                return self.type_resolver.catalog.constant_value(owner, field);
            }
            let name = Ustr::from(field);
            if self.local_ty(name).is_some() {
                return self.constant(name);
            }
            if let Some(value) = self.constant(name) {
                return Some(value);
            }
            self.type_resolver
                .catalog
                .constant_in_scope(self.type_resolver.current_class_name().unwrap_or(""), field)
        })
        .and_then(|value| value.cast(ty));
        if let Some(value) = value {
            self.local_constant_scopes
                .last_mut()
                .unwrap()
                .insert(name, value);
        }
    }

    pub(super) fn visible_constants(&self) -> HashMap<Ustr, crate::hir::constant::ConstantValue> {
        let mut result = self.inherited_constants.clone();
        for (scope, constants) in self.local_scopes.iter().zip(&self.local_constant_scopes) {
            for name in scope.keys() {
                result.remove(name);
            }
            result.extend(constants.clone());
        }
        result
    }

    fn alloc_constant(&mut self, value: crate::hir::constant::ConstantValue) -> ExprId {
        use crate::hir::constant::ConstantValue::*;
        let expr = match value {
            Int(v) => Expr::IntLiteral(v as i64),
            Long(v) => Expr::LongLiteral(v),
            Float(v) => Expr::FloatLiteral(v),
            Double(v) => Expr::DoubleLiteral(v),
            Boolean(v) => Expr::BoolLiteral(v),
            String(v) => Expr::StringLiteral(Ustr::from(&v)),
            StringUnits(v) => Expr::StringLiteralUnits(v.into_boxed_slice()),
            Char(v) => {
                let expr = self.alloc_expr(Expr::IntLiteral(v as i64));
                Expr::Cast { ty: Ty::Char, expr }
            }
        };
        self.alloc_expr(expr)
    }

    pub(super) fn define_pattern_local(&mut self, name: Ustr, ty: Ty) {
        self.pattern_names.insert(name);
        self.define_local(name, ty);
    }

    pub(super) fn define_pattern_bindings(&mut self, bindings: crate::hir::pattern::Bindings) {
        for (name, ty) in bindings { self.define_pattern_local(name, ty); }
    }

    pub(super) fn local_ty(&self, name: Ustr) -> Option<Ty> {
        self.local_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(&name).cloned())
    }

    pub(super) fn visible_locals(&self) -> HashMap<Ustr, Ty> {
        self.local_scopes
            .iter()
            .flat_map(|scope| scope.iter().map(|(n, t)| (*n, t.clone())))
            .collect()
    }

    pub(super) fn partial_arg_ty(&self, id: ExprId) -> Option<Ty> {
        if let Expr::Ident(name) = &self.body.exprs[id]
            && self.active_lambda_params.contains(name)
            && self.local_ty(*name).is_some_and(|ty| ty == Ty::object())
        {
            None
        } else {
            Some(self.expr_ty(id))
        }
    }

    pub(super) fn captured_locals(&self, tokens: &[ExprToken]) -> Vec<CapturedField> {
        let mut locals = if self.constructor_arguments {
            self.type_resolver.lexical_locals.clone()
        } else { HashMap::new() };
        for scope in &self.local_scopes {
            locals.extend(scope.iter().map(|(name, ty)| (*name, ty.clone())));
        }
        let used = tokens
            .iter()
            .filter(|t| t.kind == JavaSyntaxKind::Ident)
            .map(|t| Ustr::from(&t.text))
            .collect::<HashSet<_>>();
        let mut captures = locals
            .into_iter()
            .filter(|(name, _)| used.contains(name) && self.constant(*name).is_none())
            .map(|(name, ty)| CapturedField {
                source_name: None,
                name,
                ty,
                access_flags: 0,
            })
            .collect::<Vec<_>>();
        captures.sort_by_key(|field| field.name.to_string());
        captures
    }

    fn pattern_name_is_out_of_scope(&self, name: Ustr) -> bool {
        self.pattern_names.contains(&name) && self.local_ty(name).is_none()
    }

    pub(super) fn resolve_lambda_target_types(
        &mut self,
        method_return_ty: &Ty,
        root: Option<&Block>,
    ) {
        if let Some(root) = root && self.has_joint_constructor() {
            let mut targets = Vec::new();
            for statement in &root.stmts {
                self.collect_lambda_targets(&self.body.stmts[*statement], method_return_ty, &mut targets);
            }
            for (expression, target) in targets { self.refine_joint_constructor(expression, Some(&target)); }
        }
        if !self.has_functional_expression() {
            self.resolve_pending_imported_static_calls();
            return;
        }
        for _ in 0..=self.body.exprs.len() {
            let before = (
                self.lambda_targets_snapshot(),
                self.body.expr_types.clone(),
                self.diamond_sites_snapshot(),
            );
            let mut targets = {
                let _query = infer::InvocationArgumentQuery::enter();
                let mut targets = self.known_lambda_targets();
                let known_end = targets.len();
                if let Some(root) = root {
                    for stmt in &root.stmts {
                        self.collect_lambda_targets(
                            &self.body.stmts[*stmt],
                            method_return_ty,
                            &mut targets,
                        );
                    }
                }
                let contextual_end = targets.len();
                for (id, _) in self.body.exprs.iter() {
                    if !self.lambda_expression_owners.contains_key(&id) {
                        self.collect_expr_lambda_targets(id, &mut targets);
                    }
                }
                let mut standalone = targets.split_off(contextual_end);
                let mut contextual = targets.split_off(known_end);
                let contextual_proper: HashSet<ExprId> = contextual
                    .iter()
                    .filter(|(_, ty)| !self.contains_open_call_variable(ty))
                    .map(|(id, _)| *id)
                    .collect();
                let standalone_proper: HashSet<ExprId> = standalone
                    .iter()
                    .filter(|(_, ty)| !self.contains_open_call_variable(ty))
                    .map(|(id, _)| *id)
                    .collect();
                standalone.retain(|(id, _)| !contextual_proper.contains(id));
                contextual.retain(|(id, ty)| {
                    !self.contains_open_call_variable(ty) || !standalone_proper.contains(id)
                });
                targets.extend(contextual);
                targets.extend(standalone);
                dedup_lambda_targets(targets)
            };
            for (id, ty) in targets.drain(..) {
                self.apply_lambda_target(id, ty);
            }
            let unchecked_changed = self.record_unchecked_functional_calls();
            let imported_changed = self.resolve_pending_imported_static_calls();
            if !unchecked_changed
                && !imported_changed
                && before.0 == self.lambda_targets_snapshot()
                && before.1 == self.body.expr_types
                && before.2 == self.diamond_sites_snapshot()
            {
                break;
            }
        }
        self.resolve_lambda_switch_enum_constants();
    }

    /// Persist erased return types for calls whose lambda/method-ref arguments
    /// triggered an unchecked conversion (JLS §15.12.2.6), such as `Flux.defer(() -> (Flux) ...)`,
    /// so later passes see the erased raw return type even after the lambda gets a target type.
    fn record_unchecked_functional_calls(&mut self) -> bool {
        let candidates: Vec<(ExprId, Option<ExprId>, Ustr, Vec<ExprId>)> = self
            .body
            .exprs
            .iter()
            .filter_map(|(id, expr)| match expr {
                Expr::MethodCall {
                    target,
                    method,
                    args,
                } if !self.body.expr_types.contains_key(&id)
                    && args.iter().any(|arg| {
                        matches!(
                            self.body.exprs[self.unwrap_parens(*arg)],
                            Expr::Lambda { reference: None, .. }
                        )
                    }) =>
                {
                    Some((id, *target, *method, args.clone()))
                }
                _ => None,
            })
            .collect();
        let mut changed = false;
        for (id, target, method, args) in candidates {
            let mut owners = Vec::new();
            let mut cur = id;
            while let Some(&owner) = self.lambda_expression_owners.get(&cur) {
                owners.push(owner);
                cur = owner;
            }
            owners.reverse();
            let mut pushed = 0usize;
            for owner in owners {
                if let Expr::Lambda {
                    params,
                    captured_locals,
                    ..
                } = self.body.exprs[owner].clone()
                {
                    self.enter_scope();
                    pushed += 1;
                    for cap in &captured_locals {
                        self.define_local(cap.source_name.unwrap_or(cap.name), cap.ty.clone());
                    }
                    for param in &params {
                        if let Some(ty) = &param.ty {
                            self.define_local(param.name, ty.clone());
                        }
                    }
                }
            }
            let arg_types: Vec<Ty> = args
                .iter()
                .map(|arg| {
                    let unwrapped = self.unwrap_parens(*arg);
                    if let Expr::Lambda {
                        params,
                        body: lambda_body,
                        reference: None,
                        ..
                    } = &self.body.exprs[unwrapped]
                    {
                        let mut shape = infer::lambda_shape(
                            self,
                            &self.body,
                            params.len(),
                            params.iter().all(|p| p.explicit_ty),
                            lambda_body,
                        );
                        if !params.is_empty() && params.iter().all(|p| p.explicit_ty) {
                            shape.param_types = params
                                .iter()
                                .map(|p| p.ty.clone())
                                .collect::<Option<Vec<_>>>()
                                .map(Vec::into_boxed_slice);
                        }
                        Ty::Functional(Box::new(shape))
                    } else {
                        self.invocation_arg_ty(*arg)
                    }
                })
                .collect();
            if let Some(reference) = self.resolve_call_ref(target, method, &arg_types)
                && let Ty::Class(ret_owner) = &reference.return_ty
                && !self
                    .type_resolver
                    .catalog
                    .class_type_parameters(ret_owner.as_str())
                    .is_empty()
                && self
                    .type_resolver
                    .catalog
                    .methods_on_owner(&reference.owner, &reference.name)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|m| m.descriptor == reference.descriptor)
                    .is_some_and(|raw| matches!(raw.return_ty, Ty::Applied(..)))
            {
                self.body.expr_types.insert(id, reference.return_ty);
                changed = true;
            }
            for _ in 0..pushed {
                self.exit_scope();
            }
        }
        changed
    }

    /// Re-resolve enum constant labels inside `switch` statements/expressions nested
    /// in lambdas once the lambda's parameter types have been inferred.
    fn resolve_lambda_switch_enum_constants(&mut self) {
        let lambda_ids: Vec<ExprId> = self
            .body
            .exprs
            .iter()
            .filter_map(|(id, expr)| match expr {
                Expr::Lambda {
                    reference: None, ..
                } => Some(id),
                _ => None,
            })
            .collect();
        if lambda_ids.is_empty() {
            return;
        }
        for id in lambda_ids {
            let mut owners = Vec::new();
            let mut cur = id;
            while let Some(&owner) = self.lambda_expression_owners.get(&cur) {
                owners.push(owner);
                cur = owner;
            }
            owners.reverse();
            owners.push(id);

            let mut pushed = 0usize;
            for owner in owners {
                if let Expr::Lambda {
                    params,
                    captured_locals,
                    ..
                } = self.body.exprs[owner].clone()
                {
                    self.enter_scope();
                    pushed += 1;
                    for cap in &captured_locals {
                        self.define_local(cap.source_name.unwrap_or(cap.name), cap.ty.clone());
                    }
                    for param in &params {
                        if let Some(ty) = &param.ty {
                            self.define_local(param.name, ty.clone());
                        }
                    }
                }
            }
            let lambda_body = match self.body.exprs[id].clone() {
                Expr::Lambda { body, .. } => body,
                _ => continue,
            };
            match &lambda_body {
                LambdaBody::Expr(expr) => self.resolve_enum_switches_in_expr(*expr),
                LambdaBody::Block(block) => {
                    for stmt in &block.stmts {
                        self.resolve_enum_switches_in_stmt(*stmt);
                    }
                }
            }
            for _ in 0..pushed {
                self.exit_scope();
            }
        }
    }

    fn resolve_enum_switch_cases(&mut self, selector: ExprId, cases: &[SwitchCase]) {
        let selector_ty = self.expr_ty(selector);
        let enum_owner = selector_ty.internal_name();
        let is_enum = self.type_resolver.catalog.class_access_flags(&enum_owner)
            & crate::classfile::ACC_ENUM
            != 0
            || self.type_resolver.catalog.super_class_of(&enum_owner) == Some("java/lang/Enum");
        if !is_enum {
            return;
        }
        self.body.expr_types.insert(selector, selector_ty);
        let mut rewrites = Vec::new();
        for case in cases {
            if let SwitchCase::Case { pattern, .. } = case
                && let Expr::Ident(const_name) = self.body.exprs[*pattern]
                && self
                    .type_resolver
                    .catalog
                    .resolve_static_field(&enum_owner, const_name.as_str())
                    .is_some()
            {
                rewrites.push((*pattern, const_name));
            }
        }
        for (pattern_id, const_name) in rewrites {
            let target = self
                .body
                .exprs
                .alloc(Expr::ClassName(Ustr::from(&enum_owner)));
            self.body.exprs[pattern_id] = Expr::FieldAccess {
                target,
                field: const_name,
            };
        }
    }

    fn resolve_enum_switches_in_expr(&mut self, expr_id: ExprId) {
        match self.body.exprs[expr_id].clone() {
            Expr::Switch { selector, cases, .. } => {
                self.resolve_enum_switches_in_expr(selector);
                self.resolve_enum_switch_cases(selector, &cases);
                for case in &cases {
                    let (SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. }) = case;
                    for stmt in body {
                        self.resolve_enum_switches_in_stmt(*stmt);
                    }
                }
            }
            Expr::Parens(inner) | Expr::Cast { expr: inner, .. } | Expr::Unary { operand: inner, .. } => {
                self.resolve_enum_switches_in_expr(inner);
            }
            Expr::Binary { left, right, .. } | Expr::Assign { target: left, value: right, .. } => {
                self.resolve_enum_switches_in_expr(left);
                self.resolve_enum_switches_in_expr(right);
            }
            Expr::Ternary { condition, then_expr, else_expr } => {
                self.resolve_enum_switches_in_expr(condition);
                self.resolve_enum_switches_in_expr(then_expr);
                self.resolve_enum_switches_in_expr(else_expr);
            }
            Expr::MethodCall { target, args, .. } => {
                if let Some(target) = target {
                    self.resolve_enum_switches_in_expr(target);
                }
                for arg in args {
                    self.resolve_enum_switches_in_expr(arg);
                }
            }
            _ => {}
        }
    }

    fn resolve_enum_switches_in_stmt(&mut self, stmt_id: StmtId) {
        match self.body.stmts[stmt_id].clone() {
            Stmt::Switch { selector, cases } => {
                self.resolve_enum_switches_in_expr(selector);
                self.resolve_enum_switch_cases(selector, &cases);
                for case in &cases {
                    let (SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. }) = case;
                    for stmt in body {
                        self.resolve_enum_switches_in_stmt(*stmt);
                    }
                }
            }
            Stmt::Block(block) | Stmt::Synchronized(_, block) => {
                self.enter_scope();
                for stmt in &block.stmts {
                    self.resolve_enum_switches_in_stmt(*stmt);
                }
                self.exit_scope();
            }
            Stmt::If { condition, then_branch, else_branch } => {
                self.resolve_enum_switches_in_expr(condition);
                self.resolve_enum_switches_in_stmt(then_branch);
                if let Some(else_branch) = else_branch {
                    self.resolve_enum_switches_in_stmt(else_branch);
                }
            }
            Stmt::While { condition, body } | Stmt::Do { condition, body } => {
                self.resolve_enum_switches_in_expr(condition);
                self.resolve_enum_switches_in_stmt(body);
            }
            Stmt::For { init, condition, update, body } => {
                self.enter_scope();
                if let Some(s) = init { self.resolve_enum_switches_in_stmt(s); }
                if let Some(c) = condition { self.resolve_enum_switches_in_expr(c); }
                for u in update { self.resolve_enum_switches_in_expr(u); }
                self.resolve_enum_switches_in_stmt(body);
                self.exit_scope();
            }
            Stmt::ForEach { var_type, var_name, iterable, body } => {
                self.resolve_enum_switches_in_expr(iterable);
                self.enter_scope();
                self.define_local(var_name, var_type);
                self.resolve_enum_switches_in_stmt(body);
                self.exit_scope();
            }
            Stmt::Labeled { body, .. } => self.resolve_enum_switches_in_stmt(body),
            Stmt::Try(t) => {
                self.enter_scope();
                for r in &t.resources {
                    if let Some(init) = r.initializer {
                        self.resolve_enum_switches_in_expr(init);
                    }
                    self.define_local(r.name, r.ty.clone());
                }
                for s in &t.body.stmts { self.resolve_enum_switches_in_stmt(*s); }
                self.exit_scope();
                for c in &t.catches {
                    self.enter_scope();
                    self.define_local(c.var_name, c.exception_type.clone());
                    for s in &c.body.stmts { self.resolve_enum_switches_in_stmt(*s); }
                    self.exit_scope();
                }
                if let Some(fin) = &t.finally {
                    self.enter_scope();
                    for s in &fin.stmts { self.resolve_enum_switches_in_stmt(*s); }
                    self.exit_scope();
                }
            }
            Stmt::Return(Some(expr)) | Stmt::Expr(expr) | Stmt::Yield(expr) | Stmt::Throw(expr) => {
                self.resolve_enum_switches_in_expr(expr);
            }
            Stmt::LocalVar(var) => {
                if let Some(expr) = var.initializer {
                    self.resolve_enum_switches_in_expr(expr);
                }
                self.define_local(var.name, var.ty.clone());
            }
            _ => {}
        }
    }

    /// Re-try `import static` resolution for unqualified `MethodCall { target: None, .. }`
    /// after lambda parameters and poly calls acquire their inferred types.
    fn resolve_pending_imported_static_calls(&mut self) -> bool {
        if !self.type_resolver.has_static_imports() {
            return false;
        }
        let pending = self
            .body
            .exprs
            .iter()
            .filter_map(|(id, expr)| match expr {
                Expr::MethodCall {
                    target: None,
                    method,
                    args,
                } => Some((id, *method, args.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut updates = Vec::new();
        for (id, method, args) in pending {
            let mut owners = Vec::new();
            let mut cur = id;
            while let Some(&owner) = self.lambda_expression_owners.get(&cur) {
                owners.push(owner);
                cur = owner;
            }
            owners.reverse();
            let mut pushed = 0usize;
            for owner in owners {
                if let Expr::Lambda {
                    params,
                    captured_locals,
                    ..
                } = &self.body.exprs[owner].clone()
                {
                    self.enter_scope();
                    pushed += 1;
                    for cap in captured_locals {
                        self.define_local(cap.source_name.unwrap_or(cap.name), cap.ty.clone());
                    }
                    for param in params {
                        self.define_local(
                            param.name,
                            param.ty.clone().unwrap_or_else(Ty::object),
                        );
                    }
                }
            }
            let arg_types = args
                .iter()
                .map(|arg| self.invocation_arg_ty(*arg))
                .collect::<Vec<_>>();
            let current_has_method = self
                .type_resolver
                .current_class_name()
                .is_some_and(|owner| {
                    self.type_resolver.catalog.has_method_named(owner, method.as_str())
                        || self
                            .type_resolver
                            .catalog
                            .enclosing_method(owner, method.as_str(), &arg_types)
                            .is_some()
                })
                || self.enclosing_static_owner.is_some_and(|owner| {
                    self.type_resolver
                        .catalog
                        .has_method_named(owner.as_str(), method.as_str())
                })
                || self.resolve_call_ref(None, method, &arg_types).is_some();
            let resolved_site = if !current_has_method {
                self.type_resolver
                    .resolve_imported_static_method(method.as_str(), &arg_types)
                    .map(|reference| {
                        self.type_resolver
                            .imported_method_site(method.as_str(), &arg_types, &reference)
                            .unwrap_or(&reference.owner)
                            .to_owned()
                    })
            } else {
                None
            };
            for _ in 0..pushed {
                self.exit_scope();
            }
            if let Some(site) = resolved_site {
                updates.push((id, site));
            }
        }
        let changed = !updates.is_empty();
        for (id, site) in updates {
            let class_expr = self.alloc_expr(Expr::ClassName(Ustr::from(&site)));
            if let Expr::MethodCall { target, .. } = &mut self.body.exprs[id] {
                *target = Some(class_expr);
            }
        }
        changed
    }

    fn known_lambda_targets(&self) -> Vec<(ExprId, Ty)> {
        self.body.exprs.iter().filter_map(|(id, expression)| {
            match expression {
                Expr::Lambda { target_ty: Some(ty), .. } => Some((id, ty.clone())),
                _ => None,
            }
        }).collect()
    }

    fn diamond_sites_snapshot(&self) -> Vec<(ExprId, Ty)> {
        let mut sites = self
            .diamond_creations
            .iter()
            .filter_map(|id| match &self.body.exprs[*id] {
                Expr::NewObject { class, .. } => Some((*id, class.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        sites.sort_by_key(|(id, _)| id.into_raw());
        sites
    }

    fn lambda_targets_snapshot(&self) -> Vec<(Option<Ty>, Vec<Option<Ty>>, Vec<Ty>)> {
        self.body.exprs.iter().filter_map(|(_, expression)| match expression {
            Expr::Lambda { target_ty, params, captured_locals, .. } => Some((
                target_ty.clone(),
                params.iter().map(|param| param.ty.clone()).collect(),
                captured_locals.iter().map(|capture| capture.ty.clone()).collect(),
            )),
            _ => None,
        }).collect()
    }

    fn has_functional_expression(&self) -> bool {
        self.body.exprs.iter().any(|(id, expr)| {
            matches!(expr, Expr::Lambda { .. } | Expr::MethodRef { .. } | Expr::Switch { .. })
                || matches!(expr, Expr::NewObject { anonymous: Some(info), .. } if info.uses_diamond && !info.is_local)
                || matches!(expr, Expr::MethodCall { method, args, .. }
                    if args.is_empty()
                        && !self.body.explicit_type_arguments.contains_key(&id)
                        && self.type_resolver.catalog.has_any_generic_method_named(*method))
        })
    }

    pub(super) fn resolve_expr_lambda_targets(&mut self, expr_id: ExprId, target_ty: &Ty) {
        self.refine_joint_constructor(expr_id, Some(target_ty));
        if !self.has_functional_expression() {
            return;
        }
        for _ in 0..=self.body.exprs.len() {
            let before = (
                self.lambda_targets_snapshot(),
                self.body.expr_types.clone(),
                self.diamond_sites_snapshot(),
            );
            let targets = {
                let _query = infer::InvocationArgumentQuery::enter();
                let mut targets = self.known_lambda_targets();
                let known_end = targets.len();
                self.push_lambda_target(expr_id, target_ty, &mut targets);
                let contextual_end = targets.len();
                for (id, _) in self.body.exprs.iter() {
                    if !self.lambda_expression_owners.contains_key(&id) {
                        self.collect_expr_lambda_targets(id, &mut targets);
                    }
                }
                let mut standalone = targets.split_off(contextual_end);
                let mut contextual = targets.split_off(known_end);
                let contextual_proper: HashSet<ExprId> = contextual
                    .iter()
                    .filter(|(_, ty)| !self.contains_open_call_variable(ty))
                    .map(|(id, _)| *id)
                    .collect();
                let standalone_proper: HashSet<ExprId> = standalone
                    .iter()
                    .filter(|(_, ty)| !self.contains_open_call_variable(ty))
                    .map(|(id, _)| *id)
                    .collect();
                standalone.retain(|(id, _)| !contextual_proper.contains(id));
                contextual.retain(|(id, ty)| {
                    !self.contains_open_call_variable(ty) || !standalone_proper.contains(id)
                });
                targets.extend(contextual);
                targets.extend(standalone);
                dedup_lambda_targets(targets)
            };
            for (id, ty) in targets {
                self.apply_lambda_target(id, ty);
            }
            if before.0 == self.lambda_targets_snapshot()
                && before.1 == self.body.expr_types
                && before.2 == self.diamond_sites_snapshot()
            {
                break;
            }
        }
    }

    fn freeze_invocation_receiver(&mut self, expr_id: ExprId) {
        let expr_id = self.unwrap_parens(expr_id);
        if self.body.explicit_type_arguments.contains_key(&expr_id) { return; }
        let Expr::MethodCall {
            target,
            method,
            args,
        } = &self.body.exprs[expr_id]
        else {
            return;
        };
        let arguments = args
            .iter()
            .map(|argument| self.invocation_arg_ty(*argument))
            .collect::<Vec<_>>();
        // A factory used as a receiver has no downstream target context.
        // Proper inputs may already anchor its variables. Pending functional
        // and nested invocation inputs still need their shared constraints,
        // unless the functional parameter's SAM return type does not mention
        // an unconstrained variable (e.g. `Function2<..., Continuation<? super T>, ?>`).
        let has_pending_non_func = !args.is_empty()
            && args.iter().zip(&arguments).any(|(arg, argument)| {
                let is_lambda = matches!(
                    self.body.exprs[self.unwrap_parens(*arg)],
                    Expr::Lambda { reference: None, .. }
                );
                if is_lambda {
                    false
                } else {
                    self.contains_open_call_variable(argument)
                        || matches!(argument, Ty::MethodReference(..) | Ty::DeferredInvocation(_))
                }
            });
        if has_pending_non_func {
            return;
        }
        let has_functional_arg = !args.is_empty()
            && args.iter().any(|arg| {
                matches!(
                    self.body.exprs[self.unwrap_parens(*arg)],
                    Expr::Lambda { reference: None, .. }
                )
            });
        // An implicit lambda parameter can still have a provisional Object
        // type here. Only postpone receivers depending on those parameters;
        // closed factories in the same lambda still need standalone defaults.
        if !args.is_empty() && !self.active_lambda_params.is_empty() {
            let provisional = self.active_lambda_params.iter().filter_map(|name|
                self.local_ty(*name).filter(|ty| *ty == Ty::object()).map(|ty| (*name, ty)))
                .collect::<HashMap<_, _>>();
            if !provisional.is_empty() && args.iter().any(|argument|
                !self.collect_lambda_captures(&LambdaBody::Expr(*argument), &[], &provisional).0.is_empty()) {
                return;
            }
        }
        let Some(reference) = self.resolve_call_ref(*target, *method, &arguments) else {
            return;
        };
        let receiver = target
            .map(|target| self.expr_ty(target))
            .unwrap_or_else(|| self.type_resolver.current_class_ty());
        let mut defaults = HashMap::new();
        for parameter in self
            .type_resolver
            .catalog
            .function_type_parameters(&receiver, &reference)
        {
            if self.type_resolver.is_declared_type_variable(parameter.id) {
                continue;
            }
            if has_functional_arg {
                // Only default variables that cannot be constrained by any functional
                // argument's return expression (e.g. SAM returns `?` or `void`).
                let constrained_by_func = reference
                    .argument_types(&self.type_resolver.catalog, &arguments)
                    .iter()
                    .zip(args.iter())
                    .any(|(formal, arg)| {
                        if !matches!(
                            self.body.exprs[self.unwrap_parens(*arg)],
                            Expr::Lambda { reference: None, .. }
                        ) {
                            return false;
                        }
                        let Some(sam) = self.type_resolver.catalog.functional_method_for_type(formal)
                        else {
                            return true;
                        };
                        let mut mentions = false;
                        let _ = crate::ty::generic::map_variable_ids(&sam.return_ty, &mut |id| {
                            if id == parameter.id {
                                mentions = true;
                            }
                            id
                        });
                        if !mentions {
                            let formal_bindings = self
                                .type_resolver
                                .catalog
                                .type_bindings_for_member(formal, &sam.owner);
                            for thrown in self.type_resolver.catalog.method_throws(
                                &sam.owner,
                                &sam.name,
                                &sam.descriptor,
                            ) {
                                let substituted =
                                    crate::ty::generic::substitute(&thrown, &formal_bindings);
                                let _ = crate::ty::generic::map_variable_ids(&substituted, &mut |id| {
                                    if id == parameter.id {
                                        mentions = true;
                                    }
                                    id
                                });
                            }
                        }
                        mentions
                    });
                if constrained_by_func {
                    continue;
                }
            }
            if parameter.bounds.is_empty()
                || parameter.bounds.iter().all(|bound| *bound == Ty::object())
            {
                defaults.insert(parameter.id, Ty::object());
            } else {
                let substituted: Vec<Ty> = parameter
                    .bounds
                    .iter()
                    .map(|bound| crate::ty::generic::substitute(bound, &defaults))
                    .collect();
                if substituted
                    .iter()
                    .all(|bound| !self.contains_open_call_variable(bound))
                {
                    let default_ty = if substituted.len() == 1 {
                        substituted.into_iter().next().unwrap()
                    } else {
                        Ty::Intersection(substituted)
                    };
                    defaults.insert(parameter.id, default_ty);
                }
            }
        }
        if !defaults.is_empty() {
            let original = self.expr_ty(expr_id);
            let ty = crate::ty::generic::substitute(&original, &defaults);
            if ty != original {
                self.body.expr_types.insert(expr_id, ty);
            }
        }
    }

    // A downstream result constraint must reach a zero-input factory before
    // its variables are minimized. Reuse only this expression's existing
    // accumulator capture; a proper caller variable remains rigid.
    fn apply_factory_target(&mut self, expr_id: ExprId, ty: &Ty) {
        if let Expr::MethodCall { target, method, args } = &self.body.exprs[expr_id]
            && args.is_empty() && !self.body.explicit_type_arguments.contains_key(&expr_id)
            && let Some(reference) = self.resolve_call_ref(*target, *method, &[])
        {
            if !matches!(reference.return_ty, Ty::Applied(..))
                || !self.type_resolver.catalog.method_throws(&reference.owner, &reference.name, &reference.descriptor).is_empty()
            { return; }
            let receiver = target.map(|target| self.expr_ty(target))
                .unwrap_or_else(|| self.type_resolver.current_class_ty());
            let original = self.expr_ty(expr_id);
            fn capture_context(builder: &BodyBuilder, target: &Ty, original: &Ty, relaxed: &mut bool) -> Ty {
                match (target, original) {
                    // In map(...).map(...).collect(toList()), the receiver's
                    // element type can still be the first map's variable.
                    // Defer that lower bound while an invariant result such
                    // as List<String> fixes the factory variable. The outer
                    // invocation checks the resolved receiver afterwards.
                    (Ty::WildcardSuper(lower), Ty::TypeVar(..))
                        if matches!(lower.as_ref(), Ty::TypeVar(..))
                            && builder.contains_open_call_variable(lower)
                            && builder.contains_open_call_variable(original) =>
                    {
                        *relaxed = true;
                        Ty::Wildcard(None)
                    }
                    (Ty::TypeVar(..), original)
                        if (original.is_capture() || matches!(original, Ty::Wildcard(None)))
                            && builder.contains_open_call_variable(target) =>
                    {
                        original.clone()
                    }
                    (Ty::TypeVar(..), Ty::Applied(..)) if builder.contains_open_call_variable(target) => {
                        *relaxed = true;
                        Ty::Wildcard(None)
                    }
                    (Ty::Applied(owner, args), Ty::Applied(other, originals)) if owner == other && args.len() == originals.len() =>
                        Ty::Applied(*owner, args.iter().zip(originals).map(|(arg, original)| capture_context(builder, arg, original, relaxed)).collect()),
                    _ => target.clone(),
                }
            }
            let mut relaxed = false;
            let mut ty = capture_context(self, &ty, &original, &mut relaxed);
            if !self.contains_open_call_variable(&original)
                && (relaxed || self.contains_open_call_variable(&ty))
            {
                return;
            }
            // A proper lower bound on a factory variable can also determine a
            // pending upper constraint. For Function<T,T> and a List<E> input,
            // project List<E> to Iterable<? extends R> before checking T.
            if let (Ty::Applied(owner, params), Ty::Applied(other, constraints)) = (&reference.return_ty, &ty)
                && owner == other && self.contains_open_call_variable(&ty)
            {
                let mut inputs = HashMap::new();
                for (param, constraint) in params.iter().zip(constraints) {
                    if let (Ty::TypeVar(..), Ty::WildcardSuper(lower)) = (param, constraint)
                        && self.contains_open_call_variable(param)
                        && !self.contains_open_call_variable(lower)
                    {
                        self.type_resolver.catalog.bind_type_args(param, lower, &mut inputs);
                    }
                }
                if !inputs.is_empty() {
                    let mut outputs = HashMap::new();
                    for (param, constraint) in params.iter().zip(constraints) {
                        if let (Ty::TypeVar(id, _), Ty::Wildcard(Some(upper))) = (param, constraint)
                            && let Some(input) = inputs.get(id)
                            && self.contains_open_call_variable(upper)
                        {
                            self.type_resolver.catalog.bind_type_args(upper, input, &mut outputs);
                        }
                    }
                    outputs.retain(|id, value| self.contains_open_call_variable(&Ty::TypeVar(*id, vec![]))
                        && !self.contains_open_call_variable(value));
                    ty = crate::ty::generic::substitute(&ty, &outputs);
                }
            }
            if let Some(result) = self.type_resolver.catalog.method_return_for_target_with_scope(
                &reference, &receiver, &[], &ty, Some(&original), &self.body.declared_type_variables)
                // An open variable from another call can still change in the
                // next round, e.g. mapToObj(f).collect(toList()). Retain the
                // factory's own variables until its result has a proper type.
                && !self.contains_open_call_variable(&result)
            {
                self.body.expr_types.insert(expr_id, result);
            }
            return;
        }
    }

    #[inline(never)]
    fn reference_inputs_became_proper(&self, current: &Ty, previous: &Ty) -> bool {
        // A provisional raw input can later acquire its type arguments from
        // another pertinent input. This refines an already selected target;
        // the reference itself remains inexact during applicability.
        fn parameterized_raw(current: &Ty, previous: &Ty, catalog: &crate::call_resolver::ClassCatalog) -> bool {
            match (current, previous) {
                (Ty::Applied(owner, args), Ty::Class(old)) => owner == old && !args.is_empty()
                    && !catalog.class_type_parameters(old).is_empty(),
                (Ty::Array(current), Ty::Array(old)) => parameterized_raw(current, old, catalog),
                (Ty::Enclosed(outer, member), Ty::Enclosed(old_outer, old_member)) =>
                    parameterized_raw(outer, old_outer, catalog) || parameterized_raw(member, old_member, catalog),
                _ => false,
            }
        }
        self.type_resolver.catalog.functional_method_for_type(current)
            .zip(self.type_resolver.catalog.functional_method_for_type(previous))
            .is_some_and(|(current, old)| current.params.len() == old.params.len()
                && current.params.iter().all(|ty| !self.contains_open_call_variable(ty))
                && (old.params.iter().any(|ty| self.contains_open_call_variable(ty))
                    || current.params.iter().zip(&old.params).any(|(current, old)|
                        parameterized_raw(current, old, &self.type_resolver.catalog))))
    }

    fn contains_raw_generic_type(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Class(name) => !self.type_resolver.catalog.class_type_parameters(name.as_str()).is_empty(),
            Ty::Enclosed(outer, member) => self.contains_raw_generic_type(outer) || self.contains_raw_generic_type(member),
            Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(|arg| self.contains_raw_generic_type(arg)),
            Ty::Array(inner) | Ty::Wildcard(Some(inner)) | Ty::WildcardSuper(inner) => self.contains_raw_generic_type(inner),
            _ => false,
        }
    }

    fn diamond_target_site(&self, class_name: &str, ty: &Ty) -> Option<Ty> {
        let unwrap_wildcard = |arg: &Ty| -> Option<Ty> {
            match arg {
                Ty::Wildcard(None) => None,
                Ty::Wildcard(Some(bound)) | Ty::WildcardSuper(bound) => Some((**bound).clone()),
                other => Some(other.clone()),
            }
        };
        match ty {
            Ty::Applied(owner, arguments) if owner.as_str() == class_name => {
                let inferred = arguments
                    .iter()
                    .map(|arg| {
                        unwrap_wildcard(arg)
                            .filter(|ty| !self.contains_open_call_variable(ty))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(Ty::Applied(*owner, inferred))
            }
            Ty::Applied(owner, _) => {
                let class_params = self.type_resolver.catalog.class_type_parameters(class_name);
                if class_params.is_empty() {
                    None
                } else {
                    let open = Ty::Applied(
                        Ustr::from(class_name),
                        class_params.iter().map(|parameter| parameter.ty()).collect(),
                    );
                    self.type_resolver
                        .catalog
                        .resolve_supertype_application_from(&open, owner.as_str())
                        .and_then(|projected| {
                            let mut bindings = HashMap::new();
                            crate::ty::generic::bind(&projected, ty, &mut bindings);
                            let inferred = class_params
                                .iter()
                                .map(|parameter| {
                                    bindings
                                        .get(&parameter.id)
                                        .and_then(unwrap_wildcard)
                                        .filter(|arg| !self.contains_open_call_variable(arg))
                                })
                                .collect::<Option<Vec<_>>>()?;
                            Some(Ty::Applied(Ustr::from(class_name), inferred))
                        })
                }
            }
            _ => None,
        }
    }

    fn apply_lambda_target(&mut self, expr_id: ExprId, ty: Ty) {
        if self.apply_anonymous_diamond_target(expr_id, &ty) { return; }
        if self.diamond_creations.contains(&expr_id)
            && let Expr::NewObject { class, args, .. } = &self.body.exprs[expr_id]
        {
            let class_name = class.internal_name();
            let args = args.clone();
            let target_site = self.diamond_target_site(&class_name, &ty);
            let target_has_wildcard = matches!(
                &ty,
                Ty::Applied(_, ty_args)
                    if ty_args.iter().any(|a| matches!(a, Ty::Wildcard(_) | Ty::WildcardSuper(_)))
            );
            if let Some(site) = target_site {
                let compatible = !target_has_wildcard || args.is_empty() || {
                    let arg_types = args
                        .iter()
                        .map(|arg| self.invocation_arg_ty(*arg))
                        .collect::<Vec<_>>();
                    self.type_resolver
                        .catalog
                        .resolve_constructor_for_type(&site, &arg_types)
                        .is_some()
                };
                if compatible
                    && let Expr::NewObject { class, .. } = &mut self.body.exprs[expr_id]
                {
                    *class = site;
                    return;
                }
            }
        }
        if matches!(&self.body.exprs[expr_id], Expr::MethodCall { .. }) {
            self.apply_factory_target(expr_id, &ty);
            return;
        }
        self.refresh_lambda_captures(expr_id);
        if let Expr::Switch { ty: switch_ty, .. } = &mut self.body.exprs[expr_id] {
            *switch_ty = ty;
            return;
        }
        let mut ty = ty;
        if let Expr::Lambda { params, .. } = &self.body.exprs[expr_id] {
            ty = self.type_resolver.catalog.ground_lambda_type(
                &ty,
                &params
                    .iter()
                    .map(|p| p.explicit_ty.then(|| p.ty.clone()).flatten())
                    .collect::<Vec<_>>(),
            );
        }
        // Pertinent arguments may fix an inexact reference's inputs while its
        // result is still open. Preserve those proper inputs before adapting
        // the selected target; no reference signature participates in lookup.
        let proper_reference_inputs = if self.contains_open_call_variable(&ty)
            && let Expr::Lambda { reference: Some(_), target_ty: Some(previous), .. } = &self.body.exprs[expr_id]
        { self.reference_inputs_became_proper(&ty, previous) } else { false };
        // An inferred lambda parameter follows the selected invocation's
        // proper input, even if an earlier inference round provisionally used
        // Object or another result from the same generic declaration.
        let proper_lambda_inputs = if let Expr::Lambda { reference: None, params, target_ty: Some(previous), .. } = &self.body.exprs[expr_id]
            && params.iter().all(|parameter| !parameter.explicit_ty)
        {
            self.type_resolver.catalog.functional_method_for_type(&ty)
                .zip(self.type_resolver.catalog.functional_method_for_type(previous))
                .is_some_and(|(current, old)| current.params.len() == old.params.len()
                    && current.params.iter().all(|input| !self.contains_open_call_variable(input))
                    && current.params != old.params)
        } else { false };
        // Choose the effective context before exact-reference input hints or
        // body adaptation. Declared caller variables are already proper types.
        if let Expr::Lambda { target_ty: Some(previous), .. } = &self.body.exprs[expr_id]
            && !proper_reference_inputs && !proper_lambda_inputs
            && self.contains_open_call_variable(&ty)
            && (!self.contains_open_call_variable(previous)
                || unresolved_type_arguments(&ty, &self.type_resolver.catalog, &self.body.declared_type_variables)
                    > unresolved_type_arguments(previous, &self.type_resolver.catalog, &self.body.declared_type_variables))
        {
            ty = previous.clone();
        }
        if let Expr::Lambda { reference: Some(reference), .. } = &self.body.exprs[expr_id]
            && let Some(sam) = self.type_resolver.catalog.functional_method_for_type(&ty)
            && let Some((parameters, _)) = self.reference_signature(reference, sam.params.len())
        {
            let mut bindings = HashMap::new();
            for (expected, actual) in sam.params.iter().zip(&parameters) {
                crate::ty::generic::bind(expected, actual, &mut bindings);
            }
            bindings.retain(|name, _| !self.type_resolver.is_declared_type_variable(*name)
                && !Ty::TypeVar(*name, Vec::new()).is_capture());
            ty = crate::ty::generic::substitute(&ty, &bindings);
        }
        if let Expr::Lambda {
            reference: Some(LambdaReference::TypeMethod { owner, method }),
            ..
        } = &self.body.exprs[expr_id]
            && self
                .type_resolver
                .catalog
                .methods_in_hierarchy(&owner.internal_name(), method.as_str())
                .iter()
                .all(|method| method.access_flags & crate::classfile::ACC_STATIC == 0)
            && let Some(sam) = self.type_resolver.catalog.functional_method_for_type(&ty)
            && let Some(first) = sam.params.first()
            && !first.is_capture()
            && !matches!(first, Ty::TypeVar(name, _) if self.type_resolver.is_declared_type_variable(*name))
            && self
                .type_resolver
                .catalog
                .is_reference_assignable(owner, &first.erasure())
        {
            let mut bindings = HashMap::new();
            crate::ty::generic::bind(first, owner, &mut bindings);
            ty = crate::ty::generic::substitute(&ty, &bindings);
        }
        let (param_types, sam_result) = self.type_resolver.functional_interface_method(&ty)
            .map(|method| (Some(method.params), Some(method.return_ty))).unwrap_or((None, None));
        if let Some(sam_params) = &param_types {
            let already_adapted = matches!(&self.body.exprs[expr_id],Expr::Lambda { params,target_ty:Some(_),reference:Some(_),.. }
                if params.len()==sam_params.len() && params.iter().zip(sam_params).all(|(p,t)| p.ty.as_ref()==Some(t)));
            let constructor_still_raw = matches!(
                &self.body.exprs[expr_id],
                Expr::Lambda {
                    reference: Some(LambdaReference::Constructor(Ty::Class(owner))),
                    body: LambdaBody::Expr(inner),
                    ..
                } if matches!(&self.body.exprs[*inner], Expr::NewObject { class: Ty::Class(_), .. })
                    && !self.type_resolver.catalog.class_type_parameters(owner.as_str()).is_empty()
            );
            if !already_adapted || constructor_still_raw {
                self.adapt_method_reference(expr_id, sam_params, sam_result.as_ref());
            }
        }
        if let Expr::Lambda { reference: Some(_), body: LambdaBody::Expr(call), .. } = &self.body.exprs[expr_id]
            && let Some(previous) = self.body.signature_polymorphic_results.get_mut(call)
            && let Some(result) = &sam_result
        { *previous = result.clone(); }

        let proper_target = !self.contains_open_call_variable(&ty);
        let Expr::Lambda {
            params, target_ty, ..
        } = &mut self.body.exprs[expr_id]
        else {
            return;
        };

        if proper_target || proper_reference_inputs || proper_lambda_inputs || target_ty.as_ref().is_none_or(|previous| unresolved_type_arguments(&ty, &self.type_resolver.catalog, &self.body.declared_type_variables) <= unresolved_type_arguments(previous, &self.type_resolver.catalog, &self.body.declared_type_variables)) {
            *target_ty = Some(ty);
        }
        if let Some(param_types) = param_types {
            for (param, ty) in params.iter_mut().zip(param_types) {
                if !param.explicit_ty
                    && (proper_lambda_inputs || ty.erasure() != Ty::object()
                        || param
                            .ty
                            .as_ref()
                            .is_none_or(|old| old.erasure() == Ty::object()))
                {
                    param.ty = Some(ty.clone());
                }
            }
        }
        self.refine_lambda_target(expr_id);
        self.refresh_lambda_this_capture(expr_id);
    }

    fn refresh_lambda_this_capture(&mut self, expr_id: ExprId) {
        let Expr::Lambda {
            params,
            body,
            captured_locals,
            captures_this: true,
            reference: None,
            ..
        } = self.body.exprs[expr_id].clone()
        else {
            return;
        };
        let mut enclosing_locals = self
            .local_scopes
            .iter()
            .flat_map(|scope| scope.iter().map(|(name, ty)| (*name, ty.clone())))
            .collect::<HashMap<_, _>>();
        for capture in &captured_locals {
            enclosing_locals.insert(capture.source_name.unwrap_or(capture.name), capture.ty.clone());
        }
        self.enter_scope();
        for param in &params {
            self.define_local(param.name, param.ty.clone().unwrap_or_else(Ty::object));
        }
        let (_, captures_this) = self.collect_lambda_captures(&body, &params, &enclosing_locals);
        self.exit_scope();
        if let Expr::Lambda { captures_this: flag, .. } = &mut self.body.exprs[expr_id] {
            *flag = captures_this;
        }
    }

    // A null argument supplies no lower bound for its method variable. When a
    // zero-argument anonymous diamond shares that variable, retain the other
    // known type arguments and use its single proper upper bound. Leave any
    // variables still dependent on a result or another argument unresolved.
    fn complete_anonymous_diamond_target(
        &self,
        target: &mut Ty,
        method: &crate::call_resolver::MethodRef,
        formals: &[Ty],
        actuals: &[Ty],
        index: usize,
    ) {
        if !self.contains_open_call_variable(target)
            || self.contains_open_call_variable(&method.return_ty)
            || formals.iter().zip(actuals).enumerate().any(|(i, (formal, actual))| {
                i != index && *actual != Ty::Null && self.contains_open_call_variable(formal)
            })
        {
            return;
        }
        let variables = self.type_resolver.catalog.method_type_param_names(method);
        let mut defaults = HashMap::new();
        for (formal, actual) in formals.iter().zip(actuals) {
            let (Ty::TypeVar(id, bounds), Ty::Null) = (formal, actual) else { continue; };
            if !variables.contains(id) || self.type_resolver.is_declared_type_variable(*id) {
                continue;
            }
            let bound = match bounds.as_slice() {
                [] => Ty::object(),
                [bound] if !self.contains_open_call_variable(bound) => bound.clone(),
                _ => continue,
            };
            defaults.insert(*id, bound);
        }
        if !defaults.is_empty() {
            *target = crate::ty::generic::substitute(target, &defaults);
        }
    }

    fn apply_anonymous_diamond_target(&mut self, expr_id: ExprId, target: &Ty) -> bool {
        let Expr::NewObject { class, anonymous: Some(info), .. } = &self.body.exprs[expr_id] else { return false; };
        if !info.uses_diamond || info.is_local { return false; }
        let class_name = class.internal_name();
        let name = info.class_name;
        let Some(site) = self.diamond_target_site(&class_name, target) else { return false; };
        let Ty::Applied(owner, arguments) = &site else { return false; };
        fn named(ty: &Ty, resolver: &TypeResolver) -> bool {
            match ty {
                Ty::TypeVar(name, _) => !ty.is_capture() && resolver.is_declared_type_variable(*name),
                Ty::Intersection(_) => false,
                Ty::Applied(_, arguments) => arguments.iter().all(|arg| named(arg, resolver)),
                Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => named(element, resolver),
                _ => true,
            }
        }
        if !arguments.iter().all(|arg| named(arg, &self.type_resolver))
            || self.type_resolver.catalog.type_argument_error(&site).is_some()
        {
            return false;
        }
        let Some(declaration) = self.anonymous_types.iter_mut().find(|decl| decl.name == name) else { return false; };
        let declaration = Arc::make_mut(declaration);
        let is_interface = self.type_resolver.catalog.is_interface(owner.as_str());
        if is_interface { declaration.interfaces = vec![site.clone()]; }
        else { declaration.super_class = Some(site.clone()); }
        let signature = super::signature::ty_signature(&site);
        declaration.generic_signature = Some(if is_interface { format!("Ljava/lang/Object;{signature}") } else { signature });
        self.type_resolver.catalog.replace_parent_types(name.as_str(), vec![site.clone()]);
        self.type_resolver.catalog.replace_parent_enclosing_types(name.as_str(), declaration.generic_signature.as_deref());
        if let Expr::NewObject { class, .. } = &mut self.body.exprs[expr_id] { *class = site; }
        self.body.expr_types.remove(&expr_id);
        true
    }

    fn refine_lambda_target(&mut self, id: ExprId) {
        let Expr::Lambda {
            params,
            body,
            target_ty: Some(target),
            captured_locals,
            reference,
            ..
        } = self.body.exprs[id].clone()
        else {
            return;
        };
        let Some(sam) = self
            .type_resolver
            .catalog
            .functional_method_for_type(&target)
        else {
            return;
        };
        if !self.refining_lambdas.insert(id) {
            return;
        }
        let mut bindings = HashMap::new();
        for (param, expected) in params.iter().zip(&sam.params) {
            if param.explicit_ty
                && let Some(actual) = &param.ty
            {
                crate::ty::generic::bind(expected, actual, &mut bindings);
            }
        }
        self.enter_scope();
        for cap in captured_locals {
            self.define_local(cap.name, cap.ty);
        }
        for param in params {
            self.define_local(param.name, param.ty.unwrap_or_else(Ty::object));
        }
        self.refresh_lambda_resources(id);
        let nested_targets = {
            let _query = infer::InvocationArgumentQuery::enter();
            let mut nested_targets = Vec::new();
            match &body {
                LambdaBody::Expr(expr) => {
                    self.push_lambda_target(*expr, &sam.return_ty, &mut nested_targets);
                    self.collect_expr_lambda_targets(*expr, &mut nested_targets);
                }
                LambdaBody::Block(block) => {
                    for stmt in &block.stmts {
                        self.collect_lambda_targets(
                            &self.body.stmts[*stmt],
                            &sam.return_ty,
                            &mut nested_targets,
                        );
                    }
                }
            }
            // These expressions need the lambda's parameter and capture scope.
            // A global arena scan would resolve their identifiers as outer locals.
            for (expression, _) in self.body.exprs.iter() {
                if self.lambda_expression_owners.get(&expression) == Some(&id) {
                    self.collect_expr_lambda_targets(expression, &mut nested_targets);
                }
            }
            dedup_lambda_targets(nested_targets)
        };
        for (nested, ty) in nested_targets {
            if nested != id {
                self.apply_lambda_target(nested, ty);
            }
        }
        let mut returns = Vec::new();
        match body {
            LambdaBody::Expr(expr) => returns.push(expr),
            LambdaBody::Block(block) => {
                let mut work = block.stmts;
                while let Some(id) = work.pop() {
                    match &self.body.stmts[id] {
                        Stmt::Return(Some(expr)) => returns.push(*expr),
                        Stmt::Block(b) | Stmt::Synchronized(_, b) => work.extend(&b.stmts),
                        Stmt::If {
                            then_branch,
                            else_branch,
                            ..
                        } => {
                            work.push(*then_branch);
                            work.extend(else_branch);
                        }
                        Stmt::While { body, .. }
                        | Stmt::Do { body, .. }
                        | Stmt::For { body, .. }
                        | Stmt::ForEach { body, .. }
                        | Stmt::Labeled { body, .. } => work.push(*body),
                        Stmt::Try(t) => {
                            work.extend(&t.body.stmts);
                            for c in &t.catches {
                                work.extend(&c.body.stmts);
                            }
                            if let Some(b) = &t.finally {
                                work.extend(&b.stmts);
                            }
                        }
                        Stmt::Switch { cases, .. } => {
                            for c in cases {
                                let (SwitchCase::Case { body, .. }
                                | SwitchCase::Default { body, .. }) = c;
                                work.extend(body);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let mut result = None;
        let mut consistent = true;
        let multiple_results = returns.len() > 1;
        for expr in returns {
            let inner = self.unwrap_parens(expr);
            // An open SAM result cannot supply the arguments for new Box<>(...).
            // Infer them from the constructor while lambda parameters are in scope
            // so the next invocation in the chain sees the parameterized result.
            if let Expr::NewObject { class, args, anonymous: None } = &self.body.exprs[inner]
                && !args.is_empty() && matches!(class.member_type(), Ty::Class(_))
                && self.diamond_creations.contains(&inner)
                && self.contains_open_call_variable(&sam.return_ty)
                && sam.params.iter().all(|p| !self.contains_open_call_variable(p))
            {
                self.refine_diamond_site(inner);
            }
            // Field typing falls back to int during lowering. An unresolved
            // receiver must not turn that placeholder into a result constraint
            // before an earlier operation has supplied the lambda input.
            if let Expr::FieldAccess { target, field } = &self.body.exprs[inner]
                && let receiver = self.expr_ty(*target)
                && self.contains_open_call_variable(&receiver)
                && self.type_resolver.catalog.resolve_field(&receiver, field.as_str()).is_none()
            {
                consistent = false;
                break;
            }
            if let Expr::MethodCall {
                target,
                method,
                args,
            } = &self.body.exprs[inner]
            {
                let arg_types = args
                    .iter()
                    .map(|arg| {
                        let expression = self.unwrap_parens(*arg);
                        if let Expr::Lambda {
                            reference: Some(reference),
                            target_ty: Some(ty),
                            ..
                        } = &self.body.exprs[expression]
                            && self.contains_open_call_variable(ty)
                        {
                            Ty::MethodReference(
                                self.reference_exact(reference),
                                self.reference_returns_void(reference),
                                self.reference_arity(reference),
                                self.reference_returns_primitive(reference),
                                infer::compute_reference_candidates(self, &self.body, reference),
                            )
                        } else {
                            self.invocation_arg_ty(*arg)
                        }
                    })
                    .collect::<Vec<_>>();
                if self
                    .resolve_call_ref(*target, *method, &arg_types)
                    .is_none()
                {
                    consistent = false;
                    break;
                }
            }
            // A poly conditional contributes its LUB before the surrounding
            // invocation captures that value. Capturing here would make the
            // lambda's two independent wildcard branches equal to one CAP.
            let mut ty = if matches!(self.body.exprs[inner], Expr::Ternary { .. }) {
                infer::variable_ty(self, &self.body, expr)
            } else { self.expr_ty(expr) };
            // An outer result variable is still a constraint to solve. It
            // cannot replace the referenced invocation's actual input-derived
            // result before that result has constrained the outer variable.
            let result_target = match &sam.return_ty {
                Ty::TypeVar(_, bounds) => bounds.first().unwrap_or(&sam.return_ty),
                target => target,
            };
            // A variable with a proper declared bound still supplies useful
            // context, e.g. Supplier<M> with M extends Node<String, Integer>.
            let proper_result_bound = matches!(sam.return_ty, Ty::TypeVar(..))
                && *result_target != Ty::object()
                && !self.contains_open_call_variable(result_target);
            if reference.is_some()
                && (!self.contains_open_call_variable(&sam.return_ty) || proper_result_bound)
                && let Expr::MethodCall { target, method, args } = &self.body.exprs[inner]
            {
                let arguments = args.iter().map(|argument| self.invocation_arg_ty(*argument)).collect::<Vec<_>>();
                if let Some(method) = self.resolve_call_ref(*target, *method, &arguments) {
                    let receiver = target.map(|target| self.expr_ty(target))
                        .unwrap_or_else(|| self.type_resolver.current_class_ty());
                    if let Some(inferred) = self.type_resolver.catalog.method_return_for_target_with_scope(
                        &method, &receiver, &arguments, result_target, None, &self.body.declared_type_variables,
                    ) { ty = inferred; }
                }
            }
            if matches!(ty, Ty::Void | Ty::Functional(_) | Ty::MethodReference(..)) {
                consistent = false;
                break;
            }
            // A generic factory left open by its arguments receives its target
            // from the other returns. Validation checks every return against
            // the resulting SAM, including the deferred invocation's bounds.
            if multiple_results && self.contains_open_call_variable(&sam.return_ty)
                && self.contains_open_call_variable(&ty)
                && matches!(&self.body.exprs[inner], Expr::MethodCall { .. })
                && !self.body.explicit_type_arguments.contains_key(&inner)
            {
                continue;
            }
            // A constructor reference can still be waiting for the element
            // type in a bound like C extends Collection<T>. A raw placeholder
            // would erase the surrounding factory's entire return type.
            if matches!(&reference, Some(LambdaReference::Constructor(Ty::Class(_))))
                && matches!(&ty, Ty::Class(_))
                && let Ty::TypeVar(_, bounds) = &sam.return_ty
                && bounds.iter().any(|bound| self.contains_open_call_variable(bound))
                && self.contains_raw_generic_type(&ty)
            {
                continue;
            }
            if result.as_ref().is_some_and(|old| *old != ty) {
                consistent = false;
                break;
            }
            result = Some(ty);
        }
        self.exit_scope();
        if consistent && let Some(result) = result {
            // Result constraints use the actual supertype application, e.g.
            // Set<Entry<K,V>> contributes Entry<K,V> to Iterable<E>.
            self.type_resolver.catalog.bind_type_args(&sam.return_ty, &result, &mut bindings);
        }
        bindings.retain(|name, _| !self.type_resolver.is_declared_type_variable(*name)
            && !Ty::TypeVar(*name, vec![]).is_capture());
        let inferred = crate::ty::generic::substitute(&target, &bindings);
        if let Expr::Lambda { target_ty, .. } = &mut self.body.exprs[id] {
            *target_ty = Some(inferred);
        }
        self.refining_lambdas.remove(&id);
    }

    fn refresh_lambda_resources(&mut self, lambda: ExprId) {
        // Resource lowering precedes contextual lambda parameter inference.
        // Refresh inferred resources only in their owning lambda's scope.
        let updates = self.body.stmts.iter().flat_map(|(statement, stmt)| {
            let Stmt::Try(try_stmt) = stmt else { return Vec::new(); };
            try_stmt.resources.iter().enumerate().filter_map(|(index, resource)| {
                let initializer = resource.initializer?;
                if !resource.infer_type
                    || self.lambda_expression_owners.get(&initializer) != Some(&lambda)
                { return None; }
                // Locals declared inside the lambda are not in this parameter
                // scope. Do not replace an already known resource type with an
                // unresolved identifier/member fallback from such a scope.
                let resolved = match &self.body.exprs[self.unwrap_parens(initializer)] {
                    Expr::Ident(name) => self.local_ty(*name).is_some()
                        || TypeEnvironment::field_ty(self, *name).is_some(),
                    Expr::FieldAccess { target, field } => {
                        if let Expr::ClassName(owner) = self.body.exprs[*target] {
                            self.type_resolver.catalog.resolve_static_field(owner.as_str(), field.as_str()).is_some()
                        } else {
                            self.type_resolver.catalog.resolve_field(&self.expr_ty(*target), field.as_str()).is_some()
                        }
                    }
                    Expr::MethodCall { target, method, args } => {
                        let arguments = args.iter().map(|arg| self.invocation_arg_ty(*arg)).collect::<Vec<_>>();
                        self.resolve_call_ref(*target, *method, &arguments).is_some()
                    }
                    _ => true,
                };
                if !resolved { return None; }
                let ty = self.expr_ty(initializer);
                (ty != resource.ty && !self.contains_open_call_variable(&ty))
                    .then_some((statement, index, ty))
            }).collect::<Vec<_>>()
        }).collect::<Vec<_>>();
        for (statement, index, ty) in updates {
            if let Stmt::Try(try_stmt) = &mut self.body.stmts[statement] {
                try_stmt.resources[index].ty = ty;
            }
        }
    }

    // In repeated generic calls such as flatMap(...).flatMap(...), an early
    // round can give an input the concrete result type of the *second* call.
    // The enclosing parameter remains authoritative for a nested capture.
    fn enclosing_lambda_input(&self, mut id: ExprId, name: Ustr) -> Option<&Ty> {
        while let Some(&owner) = self.lambda_expression_owners.get(&id) {
            let Expr::Lambda { params, .. } = &self.body.exprs[owner] else { break };
            if let Some(param) = params.iter().find(|param| param.name == name) {
                return param.ty.as_ref().filter(|ty| !self.contains_open_call_variable(ty));
            }
            id = owner;
        }
        None
    }

    fn refresh_lambda_captures(&mut self, expr_id: ExprId) {
        let Expr::Lambda {
            captured_locals,
            reference,
            ..
        } = &self.body.exprs[expr_id]
        else {
            return;
        };
        let mut updates = captured_locals
            .iter()
            .filter_map(|capture| {
                let name = capture.source_name.unwrap_or(capture.name);
                if let Some(input) = self.enclosing_lambda_input(expr_id, name) {
                    return (*input != capture.ty).then(|| (capture.name, input.clone()));
                }
                self.local_ty(name)
                    .filter(|ty| *ty != Ty::object())
                    // A nested lambda may capture an enclosing lambda parameter
                    // before generic invocation inference has fixed its type.
                    .filter(|ty| capture.ty == Ty::object()
                        || (self.contains_open_call_variable(&capture.ty)
                            && !self.contains_open_call_variable(ty)))
                    .map(|ty| (capture.name, ty))
            })
            .collect::<HashMap<_, _>>();
        if let Some(LambdaReference::BoundMethod {
            receiver,
            capture: Some(capture),
            ..
        }) = reference
        {
            let input = match self.body.exprs[self.unwrap_parens(*receiver)] {
                Expr::Ident(name) => self.enclosing_lambda_input(expr_id, name),
                _ => None,
            };
            let ty = input.cloned().unwrap_or_else(|| self.expr_ty(*receiver));
            if ty != capture.ty && !ty.is_primitive() && ty != Ty::Void
                && (input.is_some() || ty != Ty::object())
                && (input.is_some() || capture.ty == Ty::object()
                    || (self.contains_open_call_variable(&capture.ty)
                        && !self.contains_open_call_variable(&ty)))
            {
                updates.insert(capture.name, ty);
            }
        }
        let Expr::Lambda {
            captured_locals,
            reference,
            ..
        } = &mut self.body.exprs[expr_id]
        else {
            return;
        };
        for capture in captured_locals {
            if let Some(ty) = updates.get(&capture.name) {
                capture.ty = ty.clone();
            }
        }
        if let Some(LambdaReference::BoundMethod {
            capture: Some(capture),
            ..
        }) = reference
            && let Some(ty) = updates.get(&capture.name)
        {
            capture.ty = ty.clone();
        }
    }

    fn reference_signature(
        &self,
        reference: &LambdaReference,
        arity: usize,
    ) -> Option<(Vec<Ty>, Ty)> {
        infer::reference_signature(self, &self.body, reference, Some(arity))
    }

    fn constructor_reference_result_evidence(&self, expression: ExprId) -> Option<Ty> {
        // Before target typing, every constructor reference has an empty
        // placeholder parameter list, even A::new for A(String). Only an
        // adapted reference can supply evidence for a zero-argument factory.
        let Expr::Lambda { reference: Some(LambdaReference::Constructor(_)), params,
            target_ty: Some(_), body: LambdaBody::Expr(creation), .. } = &self.body.exprs[self.unwrap_parens(expression)]
        else { return None; };
        if !params.is_empty() { return None; }
        let Expr::NewObject { class, .. } = &self.body.exprs[*creation] else { return None; };
        if self.contains_open_call_variable(class) || self.contains_raw_generic_type(class) { return None; }
        // The constructor produces its concrete class even when a previous
        // round targeted Supplier<Interface>. That interface is an upper bound
        // on the invocation result, not the constructor's result equality.
        Some(Ty::Functional(Box::new(crate::ty::types::FunctionalShape {
            arity: 0, void_compatible: true, value_compatible: true, structural: true,
            primitive_result: Some(false), param_types: None,
            result_types: Some(vec![class.clone()].into_boxed_slice()), result_constant_ints: None,
        })))
    }

    fn constructor_context_argument(&self, expression: ExprId) -> Option<Ty> {
        if let Some(result) = self.constructor_reference_result_evidence(expression) { return Some(result); }
        let Expr::Lambda { params, body, reference, .. } = &self.body.exprs[self.unwrap_parens(expression)]
        else { return None; };
        Some(if let Some(reference) = reference {
            Ty::MethodReference(self.reference_exact(reference), self.reference_returns_void(reference),
                self.reference_arity(reference), self.reference_returns_primitive(reference),
                infer::compute_reference_candidates(self, &self.body, reference))
        } else {
            let mut shape = infer::lambda_shape(self, &self.body, params.len(),
                params.iter().all(|parameter| parameter.explicit_ty), body);
            if !params.is_empty() && params.iter().all(|parameter| parameter.explicit_ty) {
                shape.param_types = params.iter().map(|parameter| parameter.ty.clone())
                    .collect::<Option<Vec<_>>>().map(Vec::into_boxed_slice);
            }
            Ty::Functional(Box::new(shape))
        })
    }

    fn adapt_method_reference(&mut self, expr_id: ExprId, sam_params: &[Ty], sam_result: Option<&Ty>) {
        let Expr::Lambda {
            reference: Some(reference),
            ..
        } = &self.body.exprs[expr_id]
        else {
            return;
        };
        let reference = reference.clone();
        let signature_polymorphic = match &reference {
            LambdaReference::BoundMethod { receiver, method, .. }
                if crate::call_resolver::MethodRef::possible_signature_polymorphic_name(method.as_str()) => self.type_resolver.catalog
                .resolve_signature_polymorphic_method(&self.expr_ty(*receiver), method.as_str(), sam_params),
            LambdaReference::TypeMethod { owner, method } if !sam_params.is_empty() => self.type_resolver.catalog
                .resolve_signature_polymorphic_method(owner, method.as_str(), &sam_params[1..]),
            _ => None,
        }.filter(|method| method.return_ty == Ty::object());
        let mut params = Vec::new();
        let mut args = Vec::new();
        for (index, ty) in sam_params.iter().enumerate() {
            let name = Ustr::from(&format!("$methodRef{}_{}", self.body.exprs.len(), index));
            params.push(LambdaParam {
                is_final: false,
                name,
                ty: Some(ty.clone()),
                explicit_ty: false,
            });
            args.push(self.alloc_expr(Expr::Ident(name)));
        }
        let expr = match reference {
            LambdaReference::TypeMethod { owner, method } => {
                let unbound = sam_params.first().is_some_and(|first| {
                    self.type_resolver
                        .catalog
                        .is_reference_assignable(first, &owner)
                }) && self
                    .type_resolver
                    .catalog
                    .resolve_instance_method(&owner, method.as_str(), &sam_params[1..])
                    .is_some();
                let target = if unbound {
                    args.remove(0)
                } else {
                    self.alloc_expr(Expr::ClassName(Ustr::from(&owner.internal_name())))
                };
                Expr::MethodCall {
                    target: Some(target),
                    method,
                    args,
                }
            }
            LambdaReference::BoundMethod {
                receiver,
                method,
                capture,
            } => {
                let target = capture
                    .map(|cap| self.alloc_expr(Expr::Ident(cap.name)))
                    .unwrap_or(receiver);
                Expr::MethodCall {
                    target: Some(target),
                    method,
                    args,
                }
            }
            LambdaReference::Constructor(class) => {
                let class = if let Ty::Class(owner) = &class {
                    let class_params = self
                        .type_resolver
                        .catalog
                        .class_type_parameters(owner.as_str());
                    if !class_params.is_empty() {
                        let result_has_open =
                            sam_result.is_some_and(|t| self.contains_open_call_variable(t));
                        let params_have_open =
                            sam_params.iter().any(|p| self.contains_open_call_variable(p));
                        let from_result = sam_result.and_then(|target| {
                            if !self.contains_open_call_variable(target) {
                                self.diamond_target_site(owner.as_str(), target)
                            } else {
                                None
                            }
                            .or_else(|| {
                                if let Ty::TypeVar(id, bounds) = target {
                                    let resolved;
                                    let effective = if bounds.is_empty() && !target.is_capture() {
                                        resolved = self
                                            .type_resolver
                                            .catalog
                                            .declared_variable_bounds(*id)
                                            .unwrap_or_default();
                                        resolved.as_slice()
                                    } else {
                                        bounds.as_slice()
                                    };
                                    effective
                                        .iter()
                                        .filter(|b| {
                                            !matches!(b, Ty::WildcardSuper(_))
                                                && **b != Ty::object()
                                                && !self.contains_open_call_variable(b)
                                        })
                                        .find_map(|b| self.diamond_target_site(owner.as_str(), b))
                                } else {
                                    None
                                }
                            })
                        });
                        let result_unbounded_open = match sam_result {
                            Some(Ty::TypeVar(id, bounds)) if result_has_open => {
                                let resolved;
                                let effective = if bounds.is_empty() && !id.is_capture() {
                                    resolved = self
                                        .type_resolver
                                        .catalog
                                        .declared_variable_bounds(*id)
                                        .unwrap_or_default();
                                    resolved.as_slice()
                                } else {
                                    bounds.as_slice()
                                };
                                effective.iter().all(|b| *b == Ty::object())
                            }
                            _ => false,
                        };
                        if let Some(site) = from_result {
                            site
                        } else if !sam_params.is_empty()
                            && !params_have_open
                            && let Some(site) = self.type_resolver.catalog.inferred_diamond_site(
                                &Ty::Applied(*owner, vec![]),
                                sam_params,
                                self.body.exprs.len() as u64,
                                &self.body.declared_type_variables,
                            )
                        {
                            site
                        } else if (!result_has_open || result_unbounded_open) && !params_have_open {
                            let inferred_args: Vec<Ty> = class_params
                                .iter()
                                .map(|param| {
                                    let mentions_self = param.bounds.iter().any(|b| {
                                        let mut found = false;
                                        let _ = crate::ty::generic::map_variable_ids(b, &mut |id| {
                                            if id == param.id {
                                                found = true;
                                            }
                                            id
                                        });
                                        found
                                    });
                                    if mentions_self {
                                        Ty::Wildcard(None)
                                    } else if param.bounds.is_empty()
                                        || param.bounds.iter().all(|b| *b == Ty::object())
                                    {
                                        Ty::object()
                                    } else if param.bounds.len() == 1
                                        && !self.contains_open_call_variable(&param.bounds[0])
                                    {
                                        param.bounds[0].clone()
                                    } else {
                                        Ty::object()
                                    }
                                })
                                .collect();
                            Ty::Applied(*owner, inferred_args)
                        } else {
                            class
                        }
                    } else {
                        class
                    }
                } else {
                    class
                };
                Expr::NewObject {
                    class,
                    args,
                    anonymous: None,
                }
            }
            LambdaReference::ArrayConstructor(ty) => {
                let Ty::Array(element_type) = ty else {
                    return;
                };
                Expr::NewArray {
                    element_type: *element_type,
                    dimensions: args.into_iter().map(Some).collect(),
                    initializer: None,
                }
            }
        };
        let body_expr = self.alloc_expr(expr);
        if signature_polymorphic.is_some() && let Some(result) = sam_result {
            self.body.signature_polymorphic_results.insert(body_expr, result.clone());
        }
        if let Expr::Lambda {
            params: old_params,
            body,
            ..
        } = &mut self.body.exprs[expr_id]
        {
            *old_params = params;
            *body = LambdaBody::Expr(body_expr);
        }
    }

    fn collect_lambda_targets(
        &self,
        stmt: &Stmt,
        method_return_ty: &Ty,
        targets: &mut Vec<(ExprId, Ty)>,
    ) {
        match stmt {
            Stmt::LocalVar(decl) => {
                if let Some(init) = decl.initializer {
                    self.push_lambda_target(init, &decl.ty, targets);
                }
            }
            Stmt::Return(expr) => {
                if let Some(expr_id) = expr {
                    self.push_lambda_target(*expr_id, method_return_ty, targets);
                }
            }
            Stmt::Expr(expr_id) => {
                self.collect_expr_lambda_targets(*expr_id, targets);
            }
            Stmt::Block(block) => {
                for &s in &block.stmts {
                    self.collect_lambda_targets(&self.body.stmts[s], method_return_ty, targets);
                }
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.collect_lambda_targets(
                    &self.body.stmts[*then_branch],
                    method_return_ty,
                    targets,
                );
                if let Some(eb) = else_branch {
                    self.collect_lambda_targets(&self.body.stmts[*eb], method_return_ty, targets);
                }
            }
            Stmt::For { body, .. }
            | Stmt::ForEach { body, .. }
            | Stmt::While { body, .. }
            | Stmt::Do { body, .. } => {
                self.collect_lambda_targets(&self.body.stmts[*body], method_return_ty, targets);
            }
            Stmt::Labeled { body, .. } => {
                self.collect_lambda_targets(&self.body.stmts[*body], method_return_ty, targets);
            }
            Stmt::Synchronized(_, block) => {
                for &s in &block.stmts {
                    self.collect_lambda_targets(&self.body.stmts[s], method_return_ty, targets);
                }
            }
            Stmt::Try(try_stmt) => {
                for res in &try_stmt.resources {
                    if let Some(init) = res.initializer {
                        self.push_lambda_target(init, &res.ty, targets);
                    }
                }
                for &s in &try_stmt.body.stmts {
                    self.collect_lambda_targets(&self.body.stmts[s], method_return_ty, targets);
                }
                for catch in &try_stmt.catches {
                    for &s in &catch.body.stmts {
                        self.collect_lambda_targets(&self.body.stmts[s], method_return_ty, targets);
                    }
                }
                if let Some(finally) = &try_stmt.finally {
                    for &s in &finally.stmts {
                        self.collect_lambda_targets(&self.body.stmts[s], method_return_ty, targets);
                    }
                }
            }
            Stmt::Switch { cases, .. } => {
                for case in cases {
                    let stmts = match case {
                        SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. } => body,
                    };
                    for &s in stmts {
                        self.collect_lambda_targets(&self.body.stmts[s], method_return_ty, targets);
                    }
                }
            }
            Stmt::Assert {
                condition: _,
                message,
            } => {
                if let Some(msg) = message {
                    self.collect_expr_lambda_targets(*msg, targets);
                }
            }
            Stmt::Yield(expr_id) => self.push_lambda_target(*expr_id, method_return_ty, targets),
            Stmt::Throw(expr_id) => {
                self.collect_expr_lambda_targets(*expr_id, targets);
            }
            Stmt::Empty | Stmt::Break(_) | Stmt::Continue(_) | Stmt::LocalClass { .. } => {}
        }
    }

    fn collect_expr_lambda_targets(&self, expr_id: ExprId, targets: &mut Vec<(ExprId, Ty)>) {
        match &self.body.exprs[expr_id] {
            Expr::NewArray {
                element_type,
                dimensions,
                initializer: Some(init),
            } => {
                let mut component = element_type.clone();
                for _ in 1..dimensions.len().max(1) {
                    component = Ty::Array(Box::new(component));
                }
                for expr in &init.elements {
                    self.push_lambda_target(*expr, &component, targets);
                    self.collect_expr_lambda_targets(*expr, targets);
                }
            }
            Expr::Cast { ty, expr } => {
                if matches!(
                    self.body.exprs[self.unwrap_parens(*expr)],
                    Expr::Lambda { .. } | Expr::MethodRef { .. }
                ) {
                    self.push_lambda_target(*expr, ty, targets);
                }
                self.collect_expr_lambda_targets(*expr, targets);
            }
            Expr::ConstructorCall { owner, args, .. }
            | Expr::NewObject {
                class: owner, args, ..
            } => {
                let defer_unspecialized_diamond = self.diamond_creations.contains(&expr_id)
                    && matches!(owner.member_type(), Ty::Class(_))
                    && targets.iter().any(|(id, target_ty)| {
                        *id == expr_id
                            && self
                                .diamond_target_site(&owner.internal_name(), target_ty)
                                .is_some()
                    });
                let inference_site = self.body.constructor_invocation_site(expr_id, owner);
                let owner = &inference_site;
                let arg_types = args
                    .iter()
                    .map(|arg| {
                        let expression = self.unwrap_parens(*arg);
                        if let Expr::Lambda {
                            reference: Some(reference),
                            target_ty: Some(ty),
                            ..
                        } = &self.body.exprs[expression]
                            && self.contains_open_call_variable(ty)
                        {
                            Ty::MethodReference(
                                self.reference_exact(reference),
                                self.reference_returns_void(reference),
                                self.reference_arity(reference),
                                self.reference_returns_primitive(reference),
                                infer::compute_reference_candidates(self, &self.body, reference),
                            )
                        } else {
                            self.invocation_arg_ty(*arg)
                        }
                    })
                    .collect::<Vec<_>>();
                if !defer_unspecialized_diamond
                    && let Some(reference) = self.type_resolver.resolve_constructor(owner, &arg_types)
                {
                    let reference =
                        self.type_resolver
                            .catalog
                            .instantiate(reference, Some(owner), &arg_types);
                    for (arg, ty) in args
                        .iter()
                        .zip(reference.argument_types(&self.type_resolver.catalog, &arg_types))
                    {
                        self.push_lambda_target(*arg, &ty, targets);
                    }
                }
                for arg in args {
                    self.collect_expr_lambda_targets(*arg, targets);
                }
                match &self.body.exprs[expr_id] {
                    Expr::NewObject { anonymous: Some(info), .. } => {
                        for expr in info.enclosing_instance.iter().chain(info.super_enclosing_instance.iter()) {
                            self.collect_expr_lambda_targets(*expr, targets);
                        }
                    }
                    Expr::ConstructorCall { enclosing_instance: Some(expr), .. } => self.collect_expr_lambda_targets(*expr, targets),
                    _ => {}
                }
            }
            Expr::Assign { target, value, .. } => {
                let target_ty = infer::variable_ty(self, &self.body, *target);
                self.push_lambda_target(*value, &target_ty, targets);
            }
            Expr::MethodCall {
                target,
                method,
                args,
            } => {
                // Provisional raw/open targets of sibling inexact references are
                // not settled evidence for this invocation's variables, while
                // settled witnesses with proper inputs and results remain visible.
                let constructor_result = args.iter().any(|arg| self.constructor_reference_result_evidence(*arg).is_some());
                let arg_types = args
                    .iter()
                    .map(|arg| {
                        if constructor_result && let Some(evidence) = self.constructor_context_argument(*arg) { return evidence; }
                        let expression = self.unwrap_parens(*arg);
                        if let Expr::Lambda { reference: Some(reference), params, target_ty: Some(ty), .. } = &self.body.exprs[expression]
                            && self.reference_signature(reference, params.len()).is_none()
                            && (self.contains_open_call_variable(ty)
                                || self.type_resolver.catalog.functional_method_for_type(ty).is_some_and(|sam| {
                                    sam.params.iter().any(|param| self.contains_raw_generic_type(param))
                                }))
                        {
                            Ty::MethodReference(
                                self.reference_exact(reference),
                                self.reference_returns_void(reference),
                                self.reference_arity(reference),
                                self.reference_returns_primitive(reference),
                                infer::compute_reference_candidates(self, &self.body, reference),
                            )
                        } else {
                            self.invocation_arg_ty(*arg)
                        }
                    })
                    .collect::<Vec<_>>();
                let deferred_inputs = args.iter().any(|arg| self.unresolved_lambda_call(*arg));
                let explicit = self.body.explicit_type_arguments.get(&expr_id);
                if let Some(reference) = self.resolve_call_ref(*target, *method, &arg_types)
                    .filter(|_| !deferred_inputs)
                    .or_else(|| self.resolve_deferred_lambda_call(*target, *method, args, &arg_types)
                        .filter(|reference| self.type_resolver.catalog.method_type_param_names(reference).is_empty()
                            || args.iter().zip(reference.argument_types(&self.type_resolver.catalog, &arg_types))
                                .all(|(arg, ty)| !self.contains_deferred_lambda(*arg)
                                    || self.type_resolver.catalog.functional_method_for_type(&ty).is_some()
                                    || !self.contains_open_call_variable(&ty))))
                {
                    let reference = self.specialize_explicit_type_args(expr_id, *target, reference);
                    for (index, arg) in args.iter().enumerate() {
                        // Only expressions handled by push_lambda_target can
                        // consume the contextual formal. Ordinary arguments
                        // have already participated in overload selection.
                        let expression = &self.body.exprs[self.unwrap_parens(*arg)];
                        if !matches!(expression, Expr::Lambda { .. } | Expr::MethodRef { .. }
                            | Expr::NewObject { .. } | Expr::MethodCall { .. } | Expr::Switch { .. }
                            | Expr::Ternary { .. } | Expr::Cast { .. }) {
                            continue;
                        }
                        // A method reference gets its target from the other
                        // arguments. Its previous provisional target must not
                        // constrain itself during the next inference round.
                        let replacement = if let Expr::Lambda { reference, params, body, .. } = expression {
                            Some(if reference.is_some() {
                                reference.as_ref().and_then(|reference| self.reference_signature(reference, params.len()))
                                    .filter(|(_, result)| *result != Ty::Void)
                                    .map(|(_, result)| Ty::Functional(Box::new(crate::ty::types::FunctionalShape {
                                        arity: params.len(),
                                        void_compatible: true,
                                        value_compatible: true,
                                        structural: true,
                                        primitive_result: Some(result.is_primitive()),
                                        param_types: None,
                                        result_types: Some(vec![result].into()),
                                        result_constant_ints: None,
                                    })))
                                    .unwrap_or_else(|| Ty::MethodReference(false, None, Some(params.len()), None, None))
                            } else {
                                let mut shape = infer::lambda_shape(self, &self.body, params.len(), params.iter().all(|param| param.explicit_ty), body);
                                if !params.is_empty() && params.iter().all(|param| param.explicit_ty) {
                                    shape.param_types = params.iter().map(|param| param.ty.clone()).collect::<Option<Vec<_>>>().map(Vec::into_boxed_slice);
                                }
                                Ty::Functional(Box::new(shape))
                            })
                        } else { None };
                        let contextual = if let Some(replacement) = replacement
                            && !deferred_inputs && explicit.is_none() && replacement != arg_types[index]
                        {
                            let mut contextual = arg_types.clone();
                            contextual[index] = replacement;
                            self.resolve_call_ref(*target, *method, &contextual)
                                .filter(|candidate| candidate.owner == reference.owner && candidate.descriptor == reference.descriptor)
                                .unwrap_or_else(|| reference.clone())
                        } else { reference.clone() };
                        let contextual = self.with_contextual_parameter_bounds(contextual, *target);
                        let formals = contextual.argument_types(&self.type_resolver.catalog, &arg_types);
                        let mut ty = formals[index].clone();
                        if let Some(frozen) = self.body.expr_types.get(&expr_id)
                            && self.contains_open_call_variable(&ty)
                            && !self.contains_open_call_variable(frozen)
                        {
                            let mut frozen_bindings = HashMap::new();
                            self.type_resolver.catalog.bind_type_args(
                                &contextual.return_ty,
                                frozen,
                                &mut frozen_bindings,
                            );
                            frozen_bindings.retain(|name, _| {
                                !self.type_resolver.is_declared_type_variable(*name)
                                    && !Ty::TypeVar(*name, Vec::new()).is_capture()
                            });
                            if !frozen_bindings.is_empty() {
                                ty = crate::ty::generic::substitute(&ty, &frozen_bindings);
                            }
                        }
                        if let Expr::NewObject { anonymous: Some(info), args, .. } = &self.body.exprs[self.unwrap_parens(*arg)]
                            && info.uses_diamond && !info.is_local && args.is_empty()
                        {
                            self.complete_anonymous_diamond_target(&mut ty, &contextual, &formals, &arg_types, index);
                        }
                        self.push_lambda_target(*arg, &ty, targets);
                    }
                }
                for arg in args {
                    self.collect_expr_lambda_targets(*arg, targets);
                }
            }
            Expr::Parens(inner) => {
                self.collect_expr_lambda_targets(*inner, targets);
            }
            _ => {}
        }
    }

    fn specialize_explicit_type_args(
        &self,
        expr_id: ExprId,
        target: Option<ExprId>,
        mut reference: crate::call_resolver::MethodRef,
    ) -> crate::call_resolver::MethodRef {
        if let Some(explicit) = self.body.explicit_type_arguments.get(&expr_id) {
            let receiver = target
                .map(|target| self.expr_ty(target))
                .unwrap_or_else(|| self.type_resolver.current_class_ty());
            if let Ok((specialized, _)) = self
                .type_resolver
                .catalog
                .with_explicit_type_arguments(reference.clone(), &receiver, explicit)
            {
                reference = specialized;
            }
        }
        reference
    }

    fn resolve_call_ref(
        &self,
        target: Option<ExprId>,
        method: Ustr,
        arg_types: &[Ty],
    ) -> Option<crate::call_resolver::MethodRef> {
        if let Some(target) = target {
            if let Expr::ClassName(owner) = self.body.exprs[target] {
                self.type_resolver
                    .resolve_static_method(owner.as_str(), method.as_str(), arg_types)
            } else {
                self.type_resolver.resolve_instance_method(
                    &self.expr_ty(target),
                    method.as_str(),
                    arg_types,
                )
            }
        } else {
            let owner = self.type_resolver.current_class_ty();
            match self.type_resolver.catalog.lookup_unqualified_method(&owner, method.as_str(), arg_types) {
                Ok(Some(reference)) => return Some(reference),
                Err(()) => return None,
                Ok(None) => {}
            }
            if let Some(enclosing) = self.enclosing_static_owner {
                let receiver = self.type_resolver.catalog.symbolic_type(enclosing.as_str());
                match self.type_resolver.catalog.lookup_unqualified_method(&receiver, method.as_str(), arg_types) {
                    Ok(Some(reference)) => return Some(reference),
                    Err(()) => return None,
                    Ok(None) => {}
                }
            }
            self.type_resolver.current_class_name().and_then(|owner| {
                self.type_resolver.catalog.enclosing_method(owner, method.as_str(), arg_types)
            })
        }
    }

    fn push_lambda_target(&self, expr_id: ExprId, target_ty: &Ty, targets: &mut Vec<(ExprId, Ty)>) {
        let unwrapped = self.unwrap_parens(expr_id);
        match &self.body.exprs[unwrapped] {
            Expr::NewObject { class, args, anonymous, .. } if self.diamond_creations.contains(&unwrapped)
                || anonymous.as_ref().is_some_and(|info| info.uses_diamond && !info.is_local) => {
                targets.push((unwrapped, target_ty.clone()));
                // A unique constructor can provide its applied-site input
                // context before an exact reference's provisional target is
                // tested as an invariant interface value. Overloaded choices
                // still use their normal applicability checks.
                if class.internal_name() == target_ty.internal_name()
                    && matches!(target_ty, Ty::Applied(..) | Ty::Enclosed(..))
                {
                    let partial_args: Vec<Option<Ty>> = args
                        .iter()
                        .map(|arg| {
                            let unwrapped_arg = self.unwrap_parens(*arg);
                            if matches!(
                                self.body.exprs[unwrapped_arg],
                                Expr::Lambda { .. } | Expr::MethodRef { .. }
                            ) {
                                None
                            } else {
                                Some(self.invocation_arg_ty(*arg))
                            }
                        })
                        .collect();
                    if let Some(constructor) = self
                        .type_resolver
                        .catalog
                        .resolve_partial_constructor(&class.internal_name(), &partial_args)
                        .or_else(|| {
                            self.type_resolver.catalog.resolve_partial_constructor(
                                &class.internal_name(),
                                &vec![None; args.len()],
                            )
                        })
                    {
                        let actual = args
                            .iter()
                            .map(|argument| self.invocation_arg_ty(*argument))
                            .collect::<Vec<_>>();
                        let constructor = self.type_resolver.catalog.instantiate(
                            constructor,
                            Some(target_ty),
                            &actual,
                        );
                        for (argument, formal) in args.iter().zip(
                            constructor.argument_types(&self.type_resolver.catalog, &actual),
                        ) {
                            self.push_lambda_target(*argument, &formal, targets);
                        }
                    }
                }
            }
            Expr::Switch { cases, .. } => {
                targets.push((unwrapped, target_ty.clone()));
                for case in cases {
                    let (SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. }) = case;
                    for stmt in body {
                        self.collect_lambda_targets(&self.body.stmts[*stmt], target_ty, targets);
                    }
                }
            }
            Expr::Lambda { .. } => {
                targets.push((unwrapped, target_ty.clone()));
            }
            Expr::MethodCall {
                target,
                method,
                args,
            } => {
                if args.is_empty() && !self.body.explicit_type_arguments.contains_key(&unwrapped) {
                    targets.push((unwrapped, target_ty.clone()));
                }
                let constructor_result = args.iter().any(|arg| self.constructor_reference_result_evidence(*arg).is_some());
                let arg_types = args
                    .iter()
                    .map(|arg| {
                        if constructor_result && let Some(evidence) = self.constructor_context_argument(*arg) { return evidence; }
                        let expression = self.unwrap_parens(*arg);
                        if let Expr::Lambda {
                            reference: Some(reference),
                            target_ty: Some(ty),
                            ..
                        } = &self.body.exprs[expression]
                            && self.contains_open_call_variable(ty)
                        {
                            Ty::MethodReference(
                                self.reference_exact(reference),
                                self.reference_returns_void(reference),
                                self.reference_arity(reference),
                                self.reference_returns_primitive(reference),
                                infer::compute_reference_candidates(self, &self.body, reference),
                            )
                        } else {
                            self.invocation_arg_ty(*arg)
                        }
                    })
                    .collect::<Vec<_>>();
                if let Some(mut reference) = self.resolve_call_ref(*target, *method, &arg_types)
                    .or_else(|| self.resolve_deferred_lambda_call(*target, *method, args, &arg_types))
                {
                    let initial_return_ty = reference.return_ty.clone();
                    let explicit = self.body.explicit_type_arguments.get(&unwrapped);
                    reference = self.specialize_explicit_type_args(unwrapped, *target, reference);
                    fn closed_result(ty: &Ty) -> bool {
                        match ty {
                            Ty::DeferredInvocation(_) | Ty::TypeVar(..) | Ty::Functional(_) | Ty::MethodReference(..) | Ty::Null => false,
                            Ty::Enclosed(outer, member) => closed_result(outer) && closed_result(member),
                            Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(closed_result),
                            Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => closed_result(ty),
                            Ty::Conditional(standalone, branches) => closed_result(standalone) && branches.iter().all(closed_result),
                            _ => true,
                        }
                    }
                    let compatible_result = closed_result(&reference.return_ty)
                        && self.type_resolver.catalog.is_reference_assignable(&reference.return_ty, target_ty)
                        && self.type_resolver.catalog.generic_arguments_assignable_without_unchecked(&reference.return_ty, target_ty, false);
                    let mut reset_previous = None;
                    if explicit.is_none() && !compatible_result
                        && !self.type_resolver.catalog.method_type_param_names(&reference).is_empty()
                        && let Some(raw) = self.type_resolver.catalog.methods_on_owner(&reference.owner, &reference.name)
                            .unwrap_or_default().into_iter().find(|method| method.descriptor == reference.descriptor)
                    {
                        let receiver = target.map(|target| self.expr_ty(target))
                            .unwrap_or_else(|| self.type_resolver.current_class_ty());
                        reset_previous = Some(reference.clone());
                        reference = self.type_resolver.catalog.instantiate(raw, Some(&receiver), &[]);
                    }
                    // Recomputed constructor result evidence supersedes the
                    // provisional functional targets stored by an earlier round.
                    let fixed_inputs = if !constructor_result
                        && let Ty::DeferredInvocation(call) = self.invocation_arg_ty(unwrapped)
                        && call.pertinent_result.is_some()
                    { Some(call.pertinent_parameters) } else { None };
                    let mut bindings = HashMap::new();
                    if *target_ty != Ty::Void && fixed_inputs.is_none() {
                        let primitive_result = if target_ty.is_primitive()
                            && let Ty::DeferredInvocation(call) = self.invocation_arg_ty(unwrapped)
                        { self.type_resolver.catalog.deferred_invocation_result(&call, target_ty) } else { None };
                        let bounded_result = if matches!(reference.return_ty, Ty::TypeVar(..))
                            && !target_ty.is_primitive()
                            && !self.body.explicit_type_arguments.contains_key(&unwrapped)
                            && !self.contains_open_call_variable(target_ty) {
                            let receiver = target.map(|target| self.expr_ty(target))
                                .unwrap_or_else(|| self.type_resolver.current_class_ty());
                            self.type_resolver.catalog.method_return_for_target_with_scope(
                                &reference, &receiver, &arg_types, target_ty, None,
                                &self.body.declared_type_variables)
                        } else { None };
                        // An assignment to Object is only an upper constraint.
                        // A bounded result variable can require Collection<T>,
                        // which also supplies the proper Supplier result target.
                        let projected_target = if matches!(reference.return_ty, Ty::TypeVar(..))
                            && !compatible_result
                            && matches!(target_ty, Ty::Applied(..))
                            && matches!(&initial_return_ty, Ty::Applied(owner, _) if owner.as_str() != target_ty.internal_name())
                        {
                            self.type_resolver
                                .catalog
                                .resolve_supertype_application_from(&initial_return_ty, &target_ty.internal_name())
                                .and_then(|projected| {
                                    let mut open_bindings = HashMap::new();
                                    crate::ty::generic::bind(&projected, target_ty, &mut open_bindings);
                                    open_bindings.retain(|id, _| {
                                        !self.type_resolver.is_declared_type_variable(*id)
                                            && !Ty::TypeVar(*id, Vec::new()).is_capture()
                                    });
                                    if open_bindings.is_empty() {
                                        None
                                    } else {
                                        Some(crate::ty::generic::substitute(&initial_return_ty, &open_bindings))
                                    }
                                })
                        } else {
                            None
                        };
                        crate::ty::generic::bind(&reference.return_ty,
                            bounded_result.as_ref().or(primitive_result.as_ref()).or(projected_target.as_ref()).unwrap_or(target_ty), &mut bindings);
                        bindings.retain(|id, val| {
                            // The assignment target may widen the receiver's
                            // capture, but cannot replace it inside a callback.
                            if id.is_capture() { return false; }
                            if !self.contains_open_call_variable(val) {
                                return true;
                            }
                            let has_non_object_bound = self
                                .type_resolver
                                .catalog
                                .declared_variable_bounds(*id)
                                .is_some_and(|bounds| bounds.iter().any(|b| *b != Ty::object()));
                            !has_non_object_bound
                        });
                    }
                    if let Some(previous) = reset_previous {
                        let mut prev_bindings = HashMap::new();
                        for (formal, prev) in reference.params.iter().zip(&previous.params) {
                            if !self.contains_open_call_variable(prev) {
                                crate::ty::generic::bind(formal, prev, &mut prev_bindings);
                            }
                        }
                        for (id, ty) in prev_bindings {
                            if !self.type_resolver.is_declared_type_variable(id)
                                && !Ty::TypeVar(id, Vec::new()).is_capture()
                                && !self.contains_open_call_variable(&ty)
                            {
                                bindings.entry(id).or_insert(ty);
                            }
                        }
                    }
                    if let Some(parameters) = fixed_inputs { reference.params = parameters; }
                    fn sub_with_var_bounds(
                        ty: &Ty,
                        bindings: &HashMap<crate::ty::TypeVariableId, Ty>,
                    ) -> Ty {
                        match ty {
                            Ty::TypeVar(id, bounds) if !bindings.contains_key(id) && !bounds.is_empty() => {
                                Ty::TypeVar(
                                    *id,
                                    bounds
                                        .iter()
                                        .map(|b| crate::ty::generic::substitute(b, bindings))
                                        .collect(),
                                )
                            }
                            Ty::Applied(owner, args) => Ty::Applied(
                                *owner,
                                args.iter().map(|a| sub_with_var_bounds(a, bindings)).collect(),
                            ),
                            Ty::Enclosed(outer, member) => Ty::enclosed(
                                sub_with_var_bounds(outer, bindings),
                                sub_with_var_bounds(member, bindings),
                            ),
                            Ty::Array(inner) => Ty::Array(Box::new(sub_with_var_bounds(inner, bindings))),
                            Ty::Wildcard(Some(inner)) => {
                                Ty::Wildcard(Some(Box::new(sub_with_var_bounds(inner, bindings))))
                            }
                            Ty::WildcardSuper(inner) => {
                                Ty::WildcardSuper(Box::new(sub_with_var_bounds(inner, bindings)))
                            }
                            _ => crate::ty::generic::substitute(ty, bindings),
                        }
                    }
                    reference.params = reference
                        .params
                        .iter()
                        .map(|ty| sub_with_var_bounds(ty, &bindings))
                        .collect();
                    for (arg, ty) in args
                        .iter()
                        .zip(reference.argument_types(&self.type_resolver.catalog, &arg_types))
                    {
                        self.push_lambda_target(*arg, &ty, targets);
                    }
                }
            }
            Expr::Ternary {
                then_expr,
                else_expr,
                ..
            } => {
                self.push_lambda_target(*then_expr, target_ty, targets);
                self.push_lambda_target(*else_expr, target_ty, targets);
            }
            Expr::Cast { ty, expr } => {
                if matches!(
                    self.body.exprs[self.unwrap_parens(*expr)],
                    Expr::Lambda { .. } | Expr::MethodRef { .. }
                ) {
                    self.push_lambda_target(*expr, ty, targets);
                }
                self.collect_expr_lambda_targets(*expr, targets);
            }
            _ => {}
        }
    }

    fn contains_deferred_lambda(&self, expr: ExprId) -> bool {
        let expr = self.unwrap_parens(expr);
        if self.body.explicit_type_arguments.contains_key(&expr) { return false; }
        match &self.body.exprs[expr] {
            Expr::Lambda { .. } => true,
            Expr::MethodCall { args, .. } => args.iter().any(|arg| self.contains_deferred_lambda(*arg)),
            Expr::Ternary { then_expr, else_expr, .. } => self.contains_deferred_lambda(*then_expr) || self.contains_deferred_lambda(*else_expr),
            _ => false,
        }
    }

    // Bounds on remaining variables carry constraints from the other inputs:
    // after T2 becomes String, Consumer<U extends T2> must expose that bound.
    fn with_contextual_parameter_bounds(&self, mut reference: crate::call_resolver::MethodRef, target: Option<ExprId>) -> crate::call_resolver::MethodRef {
        let variables = self.type_resolver.catalog.method_type_param_names(&reference).into_iter().collect::<HashSet<_>>();
        if variables.is_empty() { return reference; }
        let Some(raw) = self.type_resolver.catalog.declared_methods(&reference.owner).into_iter()
            .find(|method| method.name == reference.name && method.descriptor == reference.descriptor)
        else { return reference; };
        let mut bindings = HashMap::new();
        for (formal, actual) in raw.params.iter().zip(&reference.params) {
            crate::ty::generic::bind(formal, actual, &mut bindings);
        }
        bindings.retain(|name, _| variables.contains(name));
        let receiver = target.map(|target| self.expr_ty(target))
            .unwrap_or_else(|| self.type_resolver.current_class_ty());
        let bounds = self.type_resolver.catalog.function_type_parameters(&receiver, &raw).into_iter()
            .map(|parameter| (parameter.id, parameter.bounds.iter()
                .map(|bound| crate::ty::generic::substitute(bound, &bindings)).collect()))
            .collect::<HashMap<crate::ty::TypeVariableId, Vec<Ty>>>();
        let declared = self.type_resolver.declared_type_variables();
        fn substitute_bounds(ty: &Ty, bindings: &HashMap<crate::ty::TypeVariableId, Ty>, bounds: &HashMap<crate::ty::TypeVariableId, Vec<Ty>>, declared: &HashSet<crate::ty::TypeVariableId>) -> Ty {
            match ty {
                Ty::TypeVar(name, _) if ty.is_capture() || declared.contains(name) => ty.clone(),
                Ty::TypeVar(name, old) => {
                    let source = if old.is_empty() { bounds.get(name).map(Vec::as_slice).unwrap_or(old) } else { old };
                    Ty::TypeVar(*name, source.iter().map(|bound| crate::ty::generic::hydrate(
                        &crate::ty::generic::substitute(bound, bindings), bounds)).collect())
                }
                Ty::Applied(owner, args) => Ty::Applied(*owner, args.iter().map(|arg| substitute_bounds(arg, bindings, bounds, declared)).collect()),
                Ty::Intersection(parts) => Ty::Intersection(parts.iter().map(|part| substitute_bounds(part, bindings, bounds, declared)).collect()),
                Ty::Array(ty) => Ty::Array(Box::new(substitute_bounds(ty, bindings, bounds, declared))),
                Ty::Wildcard(Some(ty)) => Ty::Wildcard(Some(Box::new(substitute_bounds(ty, bindings, bounds, declared)))),
                Ty::WildcardSuper(ty) => Ty::WildcardSuper(Box::new(substitute_bounds(ty, bindings, bounds, declared))),
                other => other.clone(),
            }
        }
        reference.params = reference.params.iter().map(|ty| substitute_bounds(ty, &bindings, &bounds, &declared)).collect();
        reference
    }

    fn contains_open_call_variable(&self, ty: &Ty) -> bool {
        match ty {
            Ty::DeferredInvocation(call) => call.pertinent_result.as_ref()
                .is_none_or(|result| self.contains_open_call_variable(result)),
            Ty::TypeVar(name, _) => !ty.is_capture() && !self.type_resolver.is_declared_type_variable(*name),
            Ty::Enclosed(outer, member) => self.contains_open_call_variable(outer) || self.contains_open_call_variable(member),
            Ty::Conditional(standalone, branches) => self.contains_open_call_variable(standalone) || branches.iter().any(|branch| self.contains_open_call_variable(branch)),
            Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(|arg| self.contains_open_call_variable(arg)),
            Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => self.contains_open_call_variable(ty),
            _ => false,
        }
    }

    fn unresolved_lambda_call(&self, expr: ExprId) -> bool {
        let expr = self.unwrap_parens(expr);
        if !self.contains_deferred_lambda(expr) { return false; }
        if let Expr::Ternary { then_expr, else_expr, .. } = &self.body.exprs[expr] {
            return self.unresolved_lambda_call(*then_expr) || self.unresolved_lambda_call(*else_expr);
        }
        let Expr::MethodCall { target, method, args } = &self.body.exprs[expr] else { return false; };
        args.iter().any(|arg| self.unresolved_lambda_call(*arg)) || {
            let arg_types = args.iter().map(|arg| self.invocation_arg_ty(*arg)).collect::<Vec<_>>();
            self.resolve_call_ref(*target, *method, &arg_types).is_none()
                || self.contains_open_call_variable(&self.expr_ty(expr))
        }
    }

    fn resolve_deferred_lambda_call(
        &self, target: Option<ExprId>, method: Ustr, args: &[ExprId], arg_types: &[Ty],
    ) -> Option<crate::call_resolver::MethodRef> {
        let receiver = target.map(|target| self.expr_ty(target))
            .unwrap_or_else(|| self.type_resolver.current_class_ty());
        let mut signatures = HashSet::new();
        for declaration in self.type_resolver.catalog.methods_in_hierarchy(&receiver.internal_name(), method.as_str()) {
            let arity_matches = if declaration.is_varargs { args.len() >= declaration.params.len().saturating_sub(1) }
                else { args.len() == declaration.params.len() };
            if arity_matches && declaration.access_flags & crate::classfile::ACC_BRIDGE == 0 {
                signatures.insert(declaration.descriptor.split(')').next()?.to_owned());
            }
        }
        // This only recovers an already unique declaration's input context.
        // Deferred lambda bodies cannot choose between overloaded declarations.
        // Arity is already known, including the minimum arity of varargs;
        // an unrelated zero-input overload must not block an input context.
        if signatures.len() != 1 { return None; }
        let mut provisional = arg_types.to_vec();
        let mut changed = false;
        for (index, arg) in args.iter().enumerate() {
            if self.contains_deferred_lambda(*arg)
                && !matches!(&self.body.exprs[self.unwrap_parens(*arg)], Expr::Lambda { target_ty: Some(_), .. })
            {
                provisional[index] = Ty::Null;
                changed = true;
            }
        }
        if !changed { return None; }
        self.resolve_call_ref(target, method, &provisional)
    }

    fn unwrap_parens(&self, mut expr_id: ExprId) -> ExprId {
        loop {
            match &self.body.exprs[expr_id] {
                Expr::Parens(inner) => expr_id = *inner,
                _ => break expr_id,
            }
        }
    }

    pub(super) fn lower_expr_tokens(
        &mut self,
        tokens: &[ExprToken],
    ) -> LowerResult<Option<ExprId>> {
        if tokens.is_empty() {
            return Ok(None);
        }

        let mut parser = ExprLowerer {
            tokens,
            pos: 0,
            body: self,
        };
        let expr = parser.parse_expr()?;
        if parser.peek().is_some() {
            return Err(parser.unsupported_expression());
        }
        Ok(Some(expr))
    }

    pub(super) fn lower_initializer_tokens(
        &mut self,
        tokens: &[ExprToken],
        ty: &Ty,
    ) -> LowerResult<Option<ExprId>> {
        if tokens
            .first()
            .is_some_and(|t| t.kind == JavaSyntaxKind::LBrace)
        {
            let Ty::Array(element) = ty else {
                return Err(LowerError::UnsupportedExpression);
            };
            let mut parser = ExprLowerer {
                tokens,
                pos: 1,
                body: self,
            };
            let initializer = parser.parse_typed_array_initializer(element)?;
            if parser.peek().is_some() {
                return Err(parser.unsupported_expression());
            }
            return Ok(Some(parser.body.alloc_expr(Expr::NewArray {
                element_type: (**element).clone(),
                dimensions: vec![None],
                initializer: Some(initializer),
            })));
        }
        self.lower_expr_tokens(tokens)
    }

    pub(super) fn expr_ty(&self, expr_id: ExprId) -> Ty {
        infer::expr_ty(self, &self.body, expr_id)
    }

    fn inference_invocation_id(&self, expr: ExprId) -> u64 {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        *self.inference_invocations.borrow_mut().entry(expr).or_insert_with(||
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    fn refine_diamond_site(&mut self, expression: ExprId) {
        let expression = self.unwrap_parens(expression);
        if !self.diamond_creations.contains(&expression) { return; }
        if self.refine_joint_constructor(expression, None) { return; }
        let Expr::NewObject { class, args, .. } = self.body.exprs[expression].clone() else { return; };
        if !matches!(class.member_type(), Ty::Class(_)) { return; }
        let arguments = args.iter().map(|argument| self.invocation_arg_ty(*argument)).collect::<Vec<_>>();
        let invocation = self.inference_invocation_id(expression);
        if let Some(site) = self.type_resolver.catalog.inferred_diamond_site(&class, &arguments, invocation,
            &self.body.declared_type_variables)
            && let Expr::NewObject { class, .. } = &mut self.body.exprs[expression] {
            *class = site;
        }
    }

    fn has_wildcard_super(ty: &Ty) -> bool {
        match ty {
            Ty::WildcardSuper(_) => true,
            Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(Self::has_wildcard_super),
            Ty::Enclosed(outer, member) => {
                Self::has_wildcard_super(outer) || Self::has_wildcard_super(member)
            }
            Ty::Array(ty) | Ty::Wildcard(Some(ty)) => Self::has_wildcard_super(ty),
            _ => false,
        }
    }

    // A nested new Maker<>(arg) can supply a proper argument to the
    // enclosing constructor when e.g. Class<T> fixes T by equality. A
    // plain T parameter supplies only a lower bound: leave that diamond
    // open so the enclosing target can still widen its type.
    fn refine_invariant_diamond_argument(&mut self, argument: ExprId) {
        let argument = self.unwrap_parens(argument);
        if !self.diamond_creations.contains(&argument) { return; }
        let Expr::NewObject { class, args, anonymous: None } = &self.body.exprs[argument] else { return; };
        let Ty::Class(owner) = class.member_type() else { return; };
        let catalog = &self.type_resolver.catalog;
        let parameters = catalog.class_type_parameters(owner);
        if parameters.is_empty() || args.is_empty() { return; }
        let actual = args.iter().map(|arg| self.invocation_arg_ty(*arg)).collect::<Vec<_>>();
        let site = Ty::Applied(*owner, vec![]);
        let Some(ctor) = catalog.resolve_constructor_for_type(&site, &actual) else { return; };
        let fixed = parameters.iter().all(|parameter| {
            ctor.params.iter().zip(&actual).any(|(formal, actual)| {
                let (Ty::Applied(f, formals), Ty::Applied(a, values)) = (formal, actual) else { return false; };
                f == a && formals.iter().zip(values).any(|(formal, value)| {
                    matches!(formal, Ty::TypeVar(id, _) if *id == parameter.id)
                        && !matches!(value, Ty::Wildcard(_) | Ty::WildcardSuper(_))
                        && !value.is_capture()
                })
            })
        });
        if fixed {
            self.refine_diamond_site(argument);
        }
    }

    fn has_joint_constructor(&self) -> bool {
        self.diamond_creations.iter().any(|expression| {
            let Expr::NewObject { class, args, anonymous: None } = &self.body.exprs[*expression] else { return false; };
            if self.type_resolver.catalog.class_type_parameters(&class.internal_name()).is_empty() {
                return false;
            }
            self.type_resolver.catalog.declared_methods(&class.internal_name()).iter().any(|method| {
                method.name == "<init>"
                    && (!self.type_resolver.catalog.method_type_param_names(method).is_empty()
                        || method.params.iter().any(Self::has_wildcard_super))
            })
                || args.iter().any(|arg| {
                    matches!(self.body.exprs[self.unwrap_parens(*arg)], Expr::MethodCall { .. })
                })
        })
    }

    fn refine_joint_constructor(&mut self, expression: ExprId, target: Option<&Ty>) -> bool {
        let expression = self.unwrap_parens(expression);
        // An implicitly typed lambda's body has not yet acquired its proper
        // parameter environment. Do not solve construction from provisional
        // Object locals, or reuse another invocation's undeclared variables.
        if !self.active_lambda_params.is_empty() || !self.diamond_creations.contains(&expression)
            || self.body.explicit_type_arguments.contains_key(&expression) { return false; }
        let Expr::NewObject { class, args, anonymous: None } = self.body.exprs[expression].clone() else { return false; };
        let has_own_ctor_params = self.type_resolver.catalog.declared_methods(&class.internal_name()).iter().any(|method|
            method.name == "<init>" && !self.type_resolver.catalog.method_type_param_names(method).is_empty());
        let has_call_arg = args.iter().any(|arg| {
            matches!(self.body.exprs[self.unwrap_parens(*arg)], Expr::MethodCall { .. })
        });
        let has_contravariant_ctor = target.is_some()
            && self.type_resolver.catalog.declared_methods(&class.internal_name()).iter().any(|method|
                method.name == "<init>" && method.params.iter().any(Self::has_wildcard_super));
        if self.type_resolver.catalog.class_type_parameters(&class.internal_name()).is_empty()
            || (!has_own_ctor_params && !has_call_arg && !has_contravariant_ctor)
        {
            return false;
        }
        fn proper(ty: &Ty, declared: &HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::TypeVar(id, _) => declared.contains(id) || id.is_capture(),
                Ty::Enclosed(outer, member) => proper(outer, declared) && proper(member, declared),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(|ty| proper(ty, declared)),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => proper(ty, declared),
                Ty::DeferredInvocation(_) | Ty::Functional(_) | Ty::MethodReference(..) | Ty::Conditional(..) => false,
                _ => true,
            }
        }
        if has_own_ctor_params {
            for argument in &args {
                self.refine_invariant_diamond_argument(*argument);
            }
        }
        let arguments = args.iter().map(|argument| self.invocation_arg_ty(*argument)).collect::<Vec<_>>();
        let mut poly = Vec::new();
        for (index, argument) in args.iter().enumerate() {
            let argument = self.unwrap_parens(*argument);
            let call = if !self.body.explicit_type_arguments.contains_key(&argument)
                && let Expr::MethodCall { target, method, args } = &self.body.exprs[argument]
            {
                let actual = args.iter().map(|arg| self.invocation_arg_ty(*arg)).collect::<Vec<_>>();
                if let Some(reference) = self.resolve_call_ref(*target, *method, &actual)
                    && reference.access_flags & crate::classfile::ACC_STATIC != 0
                    && !self.type_resolver.catalog.method_type_param_names(&reference).is_empty()
                    && actual.iter().all(|ty| proper(ty, &self.body.declared_type_variables))
                {
                    Some(crate::call_resolver::ConstructorPolyArgument {
                        receiver: target.map(|target| self.expr_ty(target)).unwrap_or_else(|| self.type_resolver.current_class_ty()),
                        method: reference, arguments: actual, invocation: self.inference_invocation_id(argument),
                    })
                } else { None }
            } else { None };
            if call.is_none() && !proper(&arguments[index], &self.body.declared_type_variables) { return false; }
            poly.push(call);
        }
        if target.is_some_and(|ty| !proper(ty, &self.body.declared_type_variables)) { return false; }
        fn supported_input(catalog: &crate::call_resolver::ClassCatalog, ty: &Ty) -> bool {
            match ty {
                Ty::Class(owner) => catalog.class_type_parameters(owner).is_empty(),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(|ty| supported_input(catalog, ty)),
                Ty::Enclosed(outer, member) => supported_input(catalog, outer) && supported_input(catalog, member),
                Ty::Array(ty) => supported_input(catalog, ty),
                Ty::Wildcard(None) => true,
                Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => supported_input(catalog, ty),
                _ => true,
            }
        }
        // When a nested diamond still needs a target, the exact outer
        // application already fixes its class variables. Make those visible
        // to argument validation even if joint inference must defer.
        if has_own_ctor_params
            && let Some(Ty::Applied(owner, values)) = target
            && *owner == class.internal_name()
            && !values.iter().any(|ty| matches!(ty, Ty::Wildcard(_) | Ty::WildcardSuper(_)))
            && args.iter().zip(&arguments).any(|(arg, ty)| {
                matches!(ty, Ty::Class(_)) && self.diamond_creations.contains(&self.unwrap_parens(*arg))
            })
            && let Expr::NewObject { class, .. } = &mut self.body.exprs[expression]
        {
            *class = Ty::Applied(*owner, values.clone());
        }
        if arguments.iter().zip(&poly).any(|(ty, call)| call.is_none() && !supported_input(&self.type_resolver.catalog, ty))
            || poly.iter().flatten().any(|call| call.arguments.iter().any(|ty| !supported_input(&self.type_resolver.catalog, ty))) { return false; }
        let Some(inference) = self.type_resolver.catalog.infer_joint_constructor(&class, &arguments, &poly,
            target, self.inference_invocation_id(expression), &self.body.declared_type_variables) else { return false; };
        let solution = match inference {
            crate::call_resolver::ConstructorInference::Solved(solution) => solution,
            crate::call_resolver::ConstructorInference::Rejected => {
                if has_own_ctor_params || has_call_arg {
                    self.body.incompatible_diamond_targets.insert(expression);
                }
                return false;
            }
        };
        self.body.incompatible_diamond_targets.remove(&expression);
        for ((argument, invocation), ty) in args.iter().zip(solution.invocations).zip(solution.arguments) {
            if let Some(invocation) = invocation {
                let argument = self.unwrap_parens(*argument);
                self.body.expr_types.insert(argument, ty);
                self.body.inferred_invocations.insert(argument, invocation);
            }
        }
        if let Expr::NewObject { class, .. } = &mut self.body.exprs[expression] { *class = solution.site; }
        true
    }

    pub(super) fn anonymous_enclosing_type(&self, expr: ExprId) -> Ty {
        let expr = self.unwrap_parens(expr);
        let mut ty = self.expr_ty(expr);
        if let Expr::MethodCall { target, method, args } = &self.body.exprs[expr] {
            let arguments = args.iter().map(|arg| self.invocation_arg_ty(*arg)).collect::<Vec<_>>();
            let actual = args.iter().map(|arg| self.anonymous_enclosing_type(*arg)).collect::<Vec<_>>();
            let reference = self.resolve_call_ref(*target, *method, &arguments).or_else(|| {
                target.is_none().then(|| self.type_resolver.resolve_imported_static_method(method.as_str(), &arguments)).flatten()
            });
            if let Some(reference) = reference {
                let receiver = target.map(|expr| self.expr_ty(expr))
                    .unwrap_or_else(|| self.type_resolver.current_class_ty());
                let parameters = self.type_resolver.catalog.function_type_parameters(&receiver, &reference);
                // Give inference variables identities distinct from equally
                // named source type parameters. An argument or explicit type
                // argument can then bind one back to a named source variable.
                let invocation = self.inference_invocation_id(expr);
                let mut rename = parameters.iter().enumerate().map(|(index, parameter)| (parameter.id,
                    Ty::TypeVar(crate::ty::TypeVariableId::inference(invocation,
                        parameter.id.declaration_origin().unwrap_or_else(|| crate::ty::TypeVariableOrigin::Method {
                            owner: Ustr::from(&reference.owner), name: Ustr::from(&reference.name), descriptor: Ustr::from(&reference.descriptor), index: index as u16,
                        }), parameter.name), vec![])))
                    .collect::<HashMap<_, _>>();
                let names = rename.clone();
                for parameter in &parameters {
                    if let Ty::TypeVar(name, _) = names[&parameter.id] {
                        rename.insert(parameter.id, Ty::TypeVar(name, parameter.bounds.iter()
                            .map(|bound| crate::ty::generic::substitute(bound, &names)).collect()));
                    }
                }
                let mut bindings = HashMap::new();
                if let Some(explicit) = self.body.explicit_type_arguments.get(&expr) {
                    for (parameter, argument) in parameters.iter().zip(explicit) {
                        if let Ty::TypeVar(name, _) = names[&parameter.id] { bindings.insert(name, argument.clone()); }
                    }
                }
                if let Some(raw) = self.type_resolver.catalog.declared_methods(&reference.owner).into_iter()
                    .find(|raw| raw.name == reference.name && raw.descriptor == reference.descriptor)
                {
                    for (formal, actual) in raw.argument_types(&self.type_resolver.catalog, &arguments).iter().zip(&actual) {
                        let formal = crate::ty::generic::substitute(formal, &rename);
                        crate::ty::generic::bind(&formal, actual, &mut bindings);
                    }
                }
                bindings.retain(|name, _| names.values().any(|ty| matches!(ty, Ty::TypeVar(variable, _) if variable == name)));
                ty = crate::ty::generic::substitute(&crate::ty::generic::substitute(&ty, &rename), &bindings);
            }
        }
        // Capture conversion applies to the immediate site's arguments only;
        // List<?> inside Outer<List<?>> remains a denotable wildcard type.
        if let Ty::Applied(owner, arguments) = ty {
            Ty::Applied(owner, arguments.into_iter().enumerate().map(|(index, argument)| match argument {
                Ty::WildcardSuper(lower) if *lower == Ty::object() => Ty::object(),
                Ty::Wildcard(_) | Ty::WildcardSuper(_) => Ty::TypeVar(
                    crate::ty::TypeVariableId::capture(Ustr::from(&format!("anonymous:{}:{expr:?}", self.inference_invocation_id(expr))),
                        Ustr::from(self.type_resolver.current_class_name().unwrap_or("")), 1, index as u32,
                        Ustr::from(&format!("<anonymous-capture:{expr:?}:{index}>"))), vec![]),
                other => other,
            }).collect())
        } else { ty }
    }

    pub(super) fn alloc_expr(&mut self, expr: Expr) -> ExprId {
        let mut expr = expr;
        if let Expr::Lambda {
            body, params, captured_locals, captures_this,
            reference: Some(LambdaReference::Constructor(_)), ..
        } = &mut expr
        {
            // Constructing a local class forwards its hidden captures through
            // the reference's lambda body, just like an explicit new expression.
            let enclosing_locals = self.local_scopes.iter()
                .flat_map(|scope| scope.iter().map(|(name, ty)| (*name, ty.clone())))
                .collect();
            (*captured_locals, *captures_this) =
                self.collect_lambda_captures(body, params, &enclosing_locals);
        }
        if let Expr::NewObject {
            class, anonymous, ..
        } = &mut expr
        {
            if anonymous.is_none() {
                *anonymous = self
                    .type_resolver
                    .catalog
                    .local_class(&class.internal_name());
            }
            if let Some(info) = anonymous
                && info.is_local
                && info.captures_enclosing_this
                && info.enclosing_instance.is_none()
                && let Some(outer) = &info.enclosing_this_ty
            {
                info.enclosing_instance =
                    Some(self.body.exprs.alloc(if self.type_resolver.is_source_local_type(info.class_name.as_str()) {
                        Expr::QualifiedThis(outer.clone())
                    } else { Expr::EnclosingThis(outer.clone()) }));
            }
        }
        let super_ty = matches!(expr, Expr::Super).then(|| self.type_resolver.current_super_ty());
        let id = self.body.exprs.alloc(expr);
        if let Some(ty) = super_ty { self.body.expr_types.insert(id, ty); }
        self.refine_poly_call_arguments(id);
        id
    }

    fn refine_poly_call_arguments(&mut self, expression: ExprId) {
        let (target, method, args, constructor) = match self.body.exprs[expression].clone() {
            Expr::MethodCall { target, method, args } => (target, method, args, None),
            Expr::NewObject { class, args, .. } | Expr::ConstructorCall { owner: class, args, .. }
                if self.type_resolver.catalog.all_class_type_parameters(&class.internal_name()).is_empty() =>
                (None, Ustr::from("<init>"), args, Some(class)),
            _ => return,
        };
        let resolve = |this: &Self, arguments: &[Ty]| {
            if let Some(owner) = &constructor {
                let reference = this.type_resolver.resolve_constructor(owner, arguments)?;
                if !this.type_resolver.catalog.function_type_parameters(owner, &reference).is_empty() {
                    return None;
                }
                Some((this.type_resolver.catalog.instantiate(reference, Some(owner), arguments), None))
            } else if let Some(reference) = this.resolve_call_ref(target, method, arguments) {
                Some((reference, None))
            } else if target.is_none()
                && !this.type_resolver.current_class_name().is_some_and(|owner| {
                    this.type_resolver.catalog.has_method_named(owner, method.as_str())
                        || this.type_resolver.catalog.enclosing_method(owner, method.as_str(), arguments).is_some()
                })
                && !this.enclosing_static_owner.is_some_and(|owner| {
                    this.type_resolver.catalog.has_method_named(owner.as_str(), method.as_str())
                })
            {
                let reference = this.type_resolver.resolve_imported_static_method(method.as_str(), arguments)?;
                let site = this
                    .type_resolver
                    .imported_method_site(method.as_str(), arguments, &reference)
                    .unwrap_or(&reference.owner)
                    .to_owned();
                Some((reference, Some(site)))
            } else {
                None
            }
        };
        if args.is_empty() {
            return;
        }
        let mut poly = Vec::new();
        for (index, argument) in args.iter().enumerate() {
            let argument = self.unwrap_parens(*argument);
            if self.body.explicit_type_arguments.contains_key(&argument) {
                continue;
            }
            let Expr::MethodCall { target, method, args } = &self.body.exprs[argument] else {
                continue;
            };
            // Solve an invocation's own result variable with all original
            // argument and declared-bound constraints before caching a type.
            let inner_args = args.iter().map(|arg| self.invocation_arg_ty(*arg)).collect::<Vec<_>>();
            let Some(reference) = self.resolve_call_ref(*target, *method, &inner_args) else {
                continue;
            };
            let receiver = target.map(|target| self.expr_ty(target))
                .unwrap_or_else(|| self.type_resolver.current_class_ty());
            let variables = self.type_resolver.catalog.function_type_parameters(&receiver, &reference)
                .into_iter().map(|parameter| parameter.id).collect::<std::collections::HashSet<_>>();
            fn pending(ty: &Ty, variables: &std::collections::HashSet<crate::ty::TypeVariableId>) -> bool {
                match ty {
                    Ty::DeferredInvocation(call) => call.pertinent_result.as_ref().is_some_and(|ty| pending(ty, variables)),
                    Ty::TypeVar(name, _) => !ty.is_capture() && variables.contains(name),
                    Ty::Enclosed(outer, member) => pending(outer, variables) || pending(member, variables),
                    Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(|ty| pending(ty, variables)),
                    Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => pending(ty, variables),
                    _ => false,
                }
            }
            // Standalone inference may already have captured an argument's
            // wildcard or defaulted a bounded method type parameter (e.g. `<A extends Annotation>`).
            // The declaration still identifies this as a poly result.
            let declared_result = (!variables.is_empty()).then(|| {
                self.type_resolver.catalog.declared_methods(&reference.owner)
                    .into_iter().find(|declaration| declaration.name == reference.name && declaration.descriptor == reference.descriptor)
                    .map(|declaration| declaration.return_ty)
            }).flatten();
            if !pending(declared_result.as_ref().unwrap_or(&reference.return_ty), &variables) { continue; }
            fn closed_argument(ty: &Ty, declared: &std::collections::HashSet<crate::ty::TypeVariableId>) -> bool {
                match ty {
                    Ty::TypeVar(id, _) => ty.is_capture() || declared.contains(id),
                    Ty::DeferredInvocation(call) => {
                        call.pertinent_result.is_some()
                            || (!call.arguments.is_empty()
                                && call.arguments.iter().all(|a| closed_argument(a, declared)))
                    }
                    Ty::Functional(_) | Ty::MethodReference(..) => false,
                    Ty::Enclosed(outer, member) => closed_argument(outer, declared) && closed_argument(member, declared),
                    Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(|a| closed_argument(a, declared)),
                    Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => closed_argument(ty, declared),
                    Ty::Conditional(standalone, branches) => closed_argument(standalone, declared) && branches.iter().all(|b| closed_argument(b, declared)),
                    _ => true,
                }
            }
            let target_args = args
                .iter()
                .map(|arg| {
                    let unwrapped = self.unwrap_parens(*arg);
                    if matches!(self.body.exprs[unwrapped], Expr::MethodCall { .. }) {
                        infer::target_argument_ty(self, &self.body, *arg)
                    } else {
                        self.invocation_arg_ty(*arg)
                    }
                })
                .collect::<Vec<_>>();
            let allow_method_ref_arg = target_args
                .iter()
                .any(|ty| matches!(ty, Ty::MethodReference(..)))
                && target_args.iter().all(|ty| {
                    closed_argument(ty, &self.body.declared_type_variables)
                        || matches!(ty, Ty::MethodReference(..))
                });
            // Applied results with still-open input constraints need a shared
            // inference context; do not turn a caller's symbolic input into a
            // fresh factory variable here. A nongeneric constructor supplies
            // proper input types; MRT checks its target together with every
            // original argument, using the caller's declared variable identities.
            if constructor.is_none()
                && !matches!(reference.return_ty, Ty::TypeVar(..))
                && !target_args.iter().all(|ty| closed_argument(ty, &self.body.declared_type_variables))
                && !allow_method_ref_arg
            {
                continue;
            }
            poly.push((index, argument, receiver, reference, target_args));
        }
        if poly.is_empty() {
            return;
        }
        let arguments = args.iter().map(|argument| self.invocation_arg_ty(*argument)).collect::<Vec<_>>();
        if resolve(self, &arguments).is_some() {
            // Preserve the existing standalone solution for plain result
            // variables, especially inference variables carrying throws kind.
            poly.retain(|(_, _, _, reference, _)| !matches!(reference.return_ty, Ty::TypeVar(..)));
            if poly.is_empty() { return; }
        }
        let mut provisional = arguments.clone();
        // Null is only an applicability witness for these unconstrained
        // reference results. No expression type is changed until the actual
        // contextual types validate and resolve to this same declaration.
        let poly_refs = poly
            .iter()
            .map(|(index, argument, receiver, reference, inner_args)| {
                (*index, (*argument, receiver.clone(), reference.clone(), inner_args.clone()))
            })
            .collect::<HashMap<_, _>>();
        for (index, ..) in &poly {
            if let Some((argument, receiver, reference, inner_args)) = poly_refs.get(index)
                && !matches!(reference.return_ty, Ty::TypeVar(..))
            {
                let standalone = self.expr_ty(*argument);
                provisional[*index] = Ty::DeferredInvocation(Box::new(crate::ty::types::DeferredInvocation {
                    assignment_context: true,
                    standalone: Box::new(standalone),
                    receiver: Box::new(receiver.clone()),
                    owner: Ustr::from(&reference.owner),
                    name: Ustr::from(&reference.name),
                    descriptor: Ustr::from(&reference.descriptor),
                    arguments: inner_args.clone(),
                    pertinent_result: None,
                    pertinent_parameters: reference.params.clone(),
                }));
            } else {
                provisional[*index] = Ty::Null;
            }
        }
        let Some((candidate, _)) = resolve(self, &provisional) else {
            return;
        };
        let expected = candidate.argument_types(&self.type_resolver.catalog, &provisional);
        let candidate_receiver = constructor.clone().unwrap_or_else(|| target.map(|target| self.expr_ty(target))
            .unwrap_or_else(|| self.type_resolver.current_class_ty()));
        let thrown_variables = self.type_resolver.catalog.method_throws(&candidate.owner, &candidate.name, &candidate.descriptor)
            .iter().filter_map(|ty| match ty { Ty::TypeVar(name, _) => Some(*name), _ => None })
            .collect::<std::collections::HashSet<_>>();
        let candidate_params = self.type_resolver.catalog.function_type_parameters(&candidate_receiver, &candidate);
        let param_bounds = candidate_params.iter()
            .map(|parameter| (parameter.id, parameter.bounds.clone()))
            .collect::<HashMap<_, _>>();
        let variables = candidate_params
            .into_iter().map(|parameter| parameter.id).filter(|name| !thrown_variables.contains(name))
            .collect::<std::collections::HashSet<_>>();
        let mut contextual_bindings = HashMap::new();
        if let Some(raw) = self.type_resolver.catalog.methods_in_hierarchy(&candidate.owner, &candidate.name)
            .into_iter().find(|method| method.descriptor == candidate.descriptor)
        {
            for (raw, resolved) in raw.params.iter().zip(&candidate.params) {
                crate::ty::generic::bind(raw, resolved, &mut contextual_bindings);
            }
        }
        contextual_bindings.retain(|name, ty| variables.contains(name) && !matches!(ty, Ty::TypeVar(other, _) if name == other));
        fn contextual_upper(
            ty: &Ty,
            variables: &std::collections::HashSet<crate::ty::TypeVariableId>,
            bindings: &HashMap<crate::ty::TypeVariableId, Ty>,
            param_bounds: &HashMap<crate::ty::TypeVariableId, Vec<Ty>>,
            active: &mut std::collections::HashSet<crate::ty::TypeVariableId>,
        ) -> Ty {
            match ty {
                Ty::TypeVar(name, bounds) if !ty.is_capture() && variables.contains(name) => {
                    if let Some(bound) = bindings.get(name) { return bound.clone(); }
                    if !active.insert(*name) { return ty.clone(); }
                    let effective = param_bounds.get(name).map(Vec::as_slice).unwrap_or(bounds.as_slice());
                    let bounds = effective.iter().filter(|bound| **bound != Ty::object())
                        .map(|bound| contextual_upper(bound, variables, bindings, param_bounds, active)).collect::<Vec<_>>();
                    active.remove(name);
                    match bounds.len() { 0 => ty.clone(), 1 => bounds[0].clone(), _ => Ty::Intersection(bounds) }
                }
                Ty::Enclosed(outer, member) => Ty::Enclosed(Box::new(contextual_upper(outer, variables, bindings, param_bounds, active)), Box::new(contextual_upper(member, variables, bindings, param_bounds, active))),
                Ty::Applied(owner, args) => Ty::Applied(*owner, args.iter().map(|arg| contextual_upper(arg, variables, bindings, param_bounds, active)).collect()),
                Ty::Array(ty) => Ty::Array(Box::new(contextual_upper(ty, variables, bindings, param_bounds, active))),
                Ty::Wildcard(Some(ty)) => Ty::Wildcard(Some(Box::new(contextual_upper(ty, variables, bindings, param_bounds, active)))),
                Ty::WildcardSuper(ty) => Ty::WildcardSuper(Box::new(contextual_upper(ty, variables, bindings, param_bounds, active))),
                Ty::Intersection(types) => Ty::Intersection(types.iter().map(|ty| contextual_upper(ty, variables, bindings, param_bounds, active)).collect()),
                _ => ty.clone(),
            }
        }
        let mut inferred = arguments;
        let mut updates = Vec::new();
        for (index, argument, receiver, reference, inner_args) in poly {
            let contextual = if matches!(reference.return_ty, Ty::TypeVar(..)) { expected[index].clone() } else {
                contextual_upper(&expected[index], &variables, &contextual_bindings, &param_bounds, &mut std::collections::HashSet::new())
            };
            if self.contains_open_call_variable(&contextual)
                && !self.contains_open_call_variable(&inferred[index])
            {
                continue;
            }
            let Some((params, ty)) = self.type_resolver.catalog.method_for_target_with_scope(
                &reference, &receiver, &inner_args, &contextual, None, &self.body.declared_type_variables,
            ) else {
                return;
            };
            if self.contains_open_call_variable(&ty)
                && (!self.contains_open_call_variable(&inferred[index])
                    || inner_args.iter().any(|a| matches!(a, Ty::MethodReference(..))))
            {
                continue;
            }
            inferred[index] = ty.clone();
            updates.push((argument, ty, params));
        }
        if updates.is_empty() {
            return;
        }
        let Some((resolved, static_site)) = resolve(self, &inferred) else {
            return;
        };
        if resolved.owner != candidate.owner || resolved.descriptor != candidate.descriptor {
            return;
        }
        if target.is_none()
            && constructor.is_none()
            && let Some(site) = static_site
        {
            let class_expr = self.body.exprs.alloc(Expr::ClassName(Ustr::from(&site)));
            if let Expr::MethodCall { target: call_target, .. } = &mut self.body.exprs[expression] {
                *call_target = Some(class_expr);
            }
        }
        for (argument, ty, params) in updates {
            self.body.expr_types.insert(argument, ty);
            self.propagate_poly_call_args(argument, &params);
        }
    }

    fn propagate_poly_call_args(&mut self, call_expr: ExprId, expected_params: &[Ty]) {
        let Expr::MethodCall { args, .. } = self.body.exprs[call_expr].clone() else {
            return;
        };
        for (arg_id, param_ty) in args.iter().zip(expected_params) {
            if self.contains_open_call_variable(param_ty) {
                continue;
            }
            let inner = self.unwrap_parens(*arg_id);
            if self.body.explicit_type_arguments.contains_key(&inner) {
                continue;
            }
            let Expr::MethodCall { target, method, args: sub_args } = self.body.exprs[inner].clone() else {
                continue;
            };
            let sub_actual = sub_args
                .iter()
                .map(|a| self.invocation_arg_ty(*a))
                .collect::<Vec<_>>();
            let Some(sub_ref) = self.resolve_call_ref(target, method, &sub_actual) else {
                continue;
            };
            let sub_target_args = sub_args
                .iter()
                .map(|a| {
                    let unwrapped = self.unwrap_parens(*a);
                    if matches!(self.body.exprs[unwrapped], Expr::MethodCall { .. }) {
                        infer::target_argument_ty(self, &self.body, *a)
                    } else {
                        self.invocation_arg_ty(*a)
                    }
                })
                .collect::<Vec<_>>();
            let sub_recv = target
                .map(|t| self.expr_ty(t))
                .unwrap_or_else(|| self.type_resolver.current_class_ty());
            if let Some((sub_params, sub_ty)) = self.type_resolver.catalog.method_for_target_with_scope(
                &sub_ref,
                &sub_recv,
                &sub_target_args,
                param_ty,
                None,
                &self.body.declared_type_variables,
            ) && !self.contains_open_call_variable(&sub_ty)
            {
                self.body.expr_types.insert(inner, sub_ty);
                self.propagate_poly_call_args(inner, &sub_params);
            }
        }
    }

    pub(super) fn invocation_arg_ty(&self, expression: ExprId) -> Ty {
        infer::invocation_argument_ty(self, &self.body, expression)
    }

    pub(super) fn lower_type(&self, node: &crate::ast::JavaSyntaxNode) -> LowerResult<Ty> {
        lower_type(node, &self.type_resolver)
    }

    fn resolve_type_name(&self, name: &str) -> LowerResult<Ty> {
        class_type_from_name(name, 1, &self.type_resolver)
    }
}

impl TypeEnvironment for BodyBuilder {
    fn memoize_query_expr_ty(&self) -> bool { true }
    fn class_catalog(&self) -> Option<&crate::call_resolver::ClassCatalog> { Some(&self.type_resolver.catalog) }
    fn refine_call(&self, receiver: Option<&Ty>, static_call: bool, name: &str, arguments: &[Ty], originals: &[Ty], result: Ty) -> Ty {
        self.type_resolver.catalog.refine_call_return(self.type_resolver.current_class_name().unwrap_or(""), receiver, static_call, name, arguments, originals, result)
    }
    fn capture_type(&self, ty: Ty, scope: usize, expression: ExprId) -> Ty {
        self.type_resolver.catalog.capture_type(ty, scope, expression)
    }
    fn least_upper_bound(&self, left: &Ty, right: &Ty) -> Ty {
        self.type_resolver.catalog.least_upper_bound(left, right)
    }

    fn reference_returns_primitive(&self, reference: &LambdaReference) -> Option<bool> {
        let methods = match reference {
            LambdaReference::TypeMethod { owner, method } => self
                .type_resolver
                .catalog
                .methods_in_hierarchy(&owner.internal_name(), method.as_str()),
            LambdaReference::BoundMethod {
                receiver, method, ..
            } => self
                .type_resolver
                .catalog
                .methods_in_hierarchy(&self.expr_ty(*receiver).internal_name(), method.as_str()),
            LambdaReference::Constructor(_) | LambdaReference::ArrayConstructor(_) => {
                return Some(false);
            }
        };
        let first = methods.first()?.return_ty.is_primitive();
        methods
            .iter()
            .all(|method| method.return_ty.is_primitive() == first)
            .then_some(first)
    }
    fn reference_returns_void(&self, reference: &LambdaReference) -> Option<bool> {
        let methods = match reference {
            LambdaReference::TypeMethod { owner, method } => self
                .type_resolver
                .catalog
                .methods_in_hierarchy(&owner.internal_name(), method.as_str()),
            LambdaReference::BoundMethod {
                receiver, method, ..
            } => self
                .type_resolver
                .catalog
                .methods_in_hierarchy(&self.expr_ty(*receiver).internal_name(), method.as_str()),
            LambdaReference::Constructor(_) | LambdaReference::ArrayConstructor(_) => {
                return Some(false);
            }
        };
        let first = methods.first()?.return_ty == Ty::Void;
        methods
            .iter()
            .all(|method| (method.return_ty == Ty::Void) == first)
            .then_some(first)
    }
    fn reference_arity(&self, reference: &LambdaReference) -> Option<usize> {
        let catalog = &self.type_resolver.catalog;
        let (methods, unbound) = match reference {
            LambdaReference::TypeMethod {
                owner: Ty::Array(_),
                method,
            } if method == "clone" => return Some(1),
            LambdaReference::BoundMethod {
                receiver, method, ..
            } if method == "clone" && matches!(self.expr_ty(*receiver), Ty::Array(_)) => {
                return Some(0);
            }
            LambdaReference::TypeMethod { owner, method } => (
                catalog.methods_in_hierarchy(&owner.internal_name(), method.as_str()),
                true,
            ),
            LambdaReference::BoundMethod {
                receiver, method, ..
            } => (
                catalog.methods_in_hierarchy(
                    &self.expr_ty(*receiver).internal_name(),
                    method.as_str(),
                ),
                false,
            ),
            LambdaReference::Constructor(ty) => (
                catalog
                    .declared_methods(&ty.internal_name())
                    .into_iter()
                    .filter(|m| m.name == "<init>")
                    .collect(),
                false,
            ),
            LambdaReference::ArrayConstructor(_) => return Some(1),
        };
        let mut arities = HashSet::new();
        for method in methods {
            if method.is_varargs {
                return None;
            }
            if method.access_flags & 0x0040 != 0 {
                continue;
            }
            let hidden = if method.name == "<init>" {
                catalog.local_class(&method.owner).map_or(0, |i| {
                    usize::from(i.captures_enclosing_this) + i.captured_locals.len()
                })
            } else {
                0
            };
            arities.insert(
                method.params.len().saturating_sub(hidden)
                    + usize::from(
                        unbound && method.access_flags & crate::classfile::ACC_STATIC == 0,
                    ),
            );
        }
        if arities.is_empty() && matches!(reference, LambdaReference::Constructor(_)) {
            return Some(0);
        }
        (arities.len() == 1).then(|| *arities.iter().next().unwrap())
    }
    fn reference_exact(&self, reference: &LambdaReference) -> bool {
        infer::reference_signature(self, &self.body, reference, None).is_some()
    }
    fn local_ty(&self, name: Ustr) -> Option<Ty> {
        BodyBuilder::local_ty(self, name)
    }

    fn field_ty(&self, name: Ustr) -> Option<Ty> {
        // Direct source declarations retain enclosing type arguments such as
        // Outer<T>.Registry. Inherited fields still hide lexical outer fields.
        self.outer_fields
            .iter()
            .find(|field| field.name == name)
            .map(|field| field.ty.clone())
            .or_else(|| {
                self.type_resolver
                    .catalog
                    .resolve_field(&self.type_resolver.current_class_ty(), name.as_str())
                    .map(|field| field.ty)
            })
            .or_else(|| {
                self.type_resolver
                    .current_class_name()
                    .and_then(|owner| {
                        self.type_resolver
                            .catalog
                            .enclosing_field(owner, name.as_str())
                    })
                    .map(|field| field.ty)
            })
            .or_else(|| {
                self.type_resolver
                    .lexical_fields
                    .iter()
                    .find(|field| field.source_name.unwrap_or(field.name) == name)
                    .map(|field| field.ty.clone())
            })
            .or_else(|| {
                self.enclosing_static_owner.and_then(|owner| {
                    self.type_resolver
                        .catalog
                        .resolve_lexical_static_field(owner.as_str(), name.as_str())
                        .map(|field| field.ty)
                })
            })
            .or_else(|| self.type_resolver.lexical_locals.get(&name).cloned())
    }

    fn resolve_static_field(&self, owner: &str, name: &str) -> Option<Ty> {
        self.type_resolver
            .resolve_static_field(owner, name)
            .map(|field| field.ty)
    }

    fn resolve_instance_field(&self, receiver: &Ty, name: &str) -> Option<Ty> {
        self.type_resolver
            .catalog
            .resolve_field_from(receiver, name, self.type_resolver.current_class_name().unwrap_or(""))
            .map(|field| field.ty)
    }

    fn resolve_instance_method(&self, receiver: &Ty, name: &str, args: &[Ty]) -> Option<Ty> {
        self.type_resolver
            .resolve_instance_method(receiver, name, args)
            .map(|method| method.return_ty)
    }

    fn resolve_static_method(&self, owner: &str, name: &str, args: &[Ty]) -> Option<Ty> {
        self.type_resolver
            .resolve_static_method(owner, name, args)
            .map(|method| method.return_ty)
    }

    fn resolve_current_method(&self, name: Ustr, args: &[Ty]) -> Option<Ty> {
        let owner = self.type_resolver.current_class_ty();
        match self.type_resolver.catalog.lookup_unqualified_method(&owner, name.as_str(), args) {
            Ok(Some(method)) => return Some(method.return_ty),
            Err(()) => return None,
            Ok(None) => {}
        }
        self.type_resolver.resolve_imported_static_method(name.as_str(), args)
            .or_else(|| self.type_resolver.current_class_name().and_then(|owner| {
                self.type_resolver.catalog.enclosing_method(owner, name.as_str(), args)
            })).map(|method| method.return_ty)
    }

    fn this_ty(&self) -> Ty {
        self.type_resolver.current_class_ty()
    }

    fn super_ty(&self) -> Ty {
        self.type_resolver.current_super_ty()
    }
}

struct ExprLowerer<'a, 'b> {
    tokens: &'a [ExprToken],
    pos: usize,
    body: &'b mut BodyBuilder,
}

impl ExprLowerer<'_, '_> {
    fn unsupported_expression(&self) -> LowerError {
        if let Some(token) = self.peek() {
            LowerError::UnsupportedExpressionAt {
                line: token.line,
                range: Some(token.range),
            }
        } else if let Some(token) = self.tokens.last() {
            LowerError::UnsupportedExpressionAt {
                line: token.line,
                range: Some(token.range),
            }
        } else {
            LowerError::UnsupportedExpression
        }
    }

    fn parse_expr(&mut self) -> LowerResult<ExprId> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> LowerResult<ExprId> {
        let target = self.parse_ternary()?;
        let Some(op) = self.peek_assign_op() else {
            return Ok(target);
        };

        self.pos += 1;
        let value = self.parse_assignment()?;
        Ok(self.body.alloc_expr(Expr::Assign { target, op, value }))
    }

    fn parse_ternary(&mut self) -> LowerResult<ExprId> {
        let condition = self.parse_binary(1)?;
        if !self.eat(JavaSyntaxKind::Question) {
            return Ok(condition);
        }

        let (yes, no) = crate::hir::pattern::condition(&self.body.body, condition);
        self.body.enter_scope();
        self.body.define_pattern_bindings(yes);
        let then_line = self.peek().map(|token| token.line);
        let then_expr = self.parse_expr()?;
        if let Some(line) = then_line { self.body.body.expr_lines.entry(then_expr).or_insert(line); }
        self.body.exit_scope();
        self.expect(JavaSyntaxKind::Colon)?;
        self.body.enter_scope();
        self.body.define_pattern_bindings(no);
        let else_line = self.peek().map(|token| token.line);
        let else_expr = self.parse_ternary()?;
        if let Some(line) = else_line { self.body.body.expr_lines.entry(else_expr).or_insert(line); }
        self.body.exit_scope();
        let expr = self.body.alloc_expr(Expr::Ternary {
            condition,
            then_expr,
            else_expr,
        });
        // Constant folding must retain numeric promotion even when only one
        // branch is selected, e.g. true ? 9 : 9.9 still has type double.
        // Skip caching inside implicitly-typed lambdas where unresolved calls
        // against provisional `Object` parameters would fall back to `Ty::Int`.
        if self.body.active_lambda_params.is_empty() {
            let ty = self.body.expr_ty(expr);
            if ty.is_numeric() {
                self.body.body.expr_types.insert(expr, ty);
            }
        }
        Ok(expr)
    }

    fn parse_binary(&mut self, min_prec: u8) -> LowerResult<ExprId> {
        let mut left = self.parse_unary()?;

        loop {
            if self.peek_kind() == Some(JavaSyntaxKind::InstanceofKw) {
                let prec = 7;
                if prec < min_prec {
                    break;
                }
                self.pos += 1;
                let (source_ty, source) = self.body.pattern_input.take().unwrap_or_else(|| (self.body.expr_ty(left), left));
                left = self.parse_match_pattern(left, &source_ty, false, &mut HashSet::new(), Some(source))?;
                continue;
            }

            let Some((op, prec)) = self.peek_binary_op() else {
                break;
            };
            if prec < min_prec {
                break;
            }
            self.pos += 1;

            self.body.enter_scope();
            let (yes, no) = crate::hir::pattern::condition(&self.body.body, left);
            if op == BinaryOp::AndAnd { self.body.define_pattern_bindings(yes); }
            else if op == BinaryOp::OrOr { self.body.define_pattern_bindings(no); }
            let right = self.parse_binary(prec + 1)?;
            self.body.exit_scope();
            left = self.body.alloc_expr(Expr::Binary { op, left, right });
        }

        Ok(left)
    }

    fn parse_match_pattern(
        &mut self,
        input: ExprId,
        source_ty: &Ty,
        component: bool,
        names: &mut HashSet<Ustr>,
        source: Option<ExprId>,
    ) -> LowerResult<ExprId> {
        let start = self.tokens.get(self.pos).ok_or(LowerError::UnsupportedExpression)?.clone();
        let is_final = self.eat(JavaSyntaxKind::FinalKw);
        let inferred_binding = self.eat(JavaSyntaxKind::VarKw);
        if inferred_binding && !component {
            return Err(LowerError::Semantic { message: "var is only allowed as a record component pattern".to_owned(), line: start.line, range: Some(start.range) });
        }
        let mut ty = if inferred_binding { source_ty.clone() } else { self.parse_type()? };
        let mut record = None;
        if self.eat(JavaSyntaxKind::LParen) {
            if inferred_binding { return Err(LowerError::Semantic { message: "var requires a binding name".to_owned(), line: start.line, range: Some(start.range) }); }
            if is_final { return Err(LowerError::Semantic { message: "final is not allowed on a record pattern".to_owned(), line: start.line, range: Some(start.range) }); }
            let inferred = matches!(&ty, Ty::Class(owner) if !self.body.type_resolver.catalog.class_type_parameters(owner.as_str()).is_empty());
            ty = crate::hir::pattern::infer_pattern_type(&self.body.type_resolver.catalog, source_ty, &ty)
                .ok_or_else(|| LowerError::Semantic { message: "cannot infer record pattern type".to_owned(), line: start.line, range: Some(start.range) })?;
            let site = self.body.type_resolver.catalog.capture_type(ty.clone(), Arc::as_ptr(&self.body.body.capture_scope) as usize, input);
            let components = self.body.type_resolver.catalog.record_components(&site)
                .ok_or_else(|| LowerError::Semantic { message: "record pattern requires a record type".to_owned(), line: start.line, range: Some(start.range) })?;
            let mut nested = Vec::new();
            while self.peek_kind() != Some(JavaSyntaxKind::RParen) {
                let Some(metadata) = components.get(nested.len()) else { return Err(LowerError::Semantic { message: "record pattern has the wrong number of components".to_owned(), line: start.line, range: Some(start.range) }); };
                let full_ty = metadata.ty.upward_projection();
                let operand = self.body.alloc_expr(Expr::NullLiteral);
                self.body.body.expr_types.insert(operand, full_ty.clone());
                let pattern = self.parse_match_pattern(operand, &full_ty, true, names, None)?;
                let Expr::Instanceof { ty: nested_ty, record: nested_record, .. } = &self.body.body.exprs[pattern] else { unreachable!() };
                let allow_null = nested_record.is_none() && (full_ty == *nested_ty || self.body.type_resolver.catalog.is_reference_assignable(&full_ty.erasure(), &nested_ty.erasure()));
                nested.push(RecordComponentPattern { name: Ustr::from(&metadata.name), ty: full_ty, descriptor: metadata.descriptor.clone(), pattern, allow_null });
                if !self.eat(JavaSyntaxKind::Comma) { break; }
                if self.peek_kind() == Some(JavaSyntaxKind::RParen) { return Err(LowerError::Semantic { message: "trailing comma is not allowed in a record pattern".to_owned(), line: start.line, range: Some(start.range) }); }
            }
            self.expect(JavaSyntaxKind::RParen)?;
            if nested.len() != components.len() { return Err(LowerError::Semantic { message: "record pattern has the wrong number of components".to_owned(), line: start.line, range: Some(start.range) }); }
            record = Some(Box::new(RecordPattern { components: nested, inferred, source }));
        }
        let binding = if record.is_none() && self.peek_kind() == Some(JavaSyntaxKind::Ident) {
            let name = Ustr::from(&self.expect_ident()?);
            if self.body.local_ty(name).is_some() || !names.insert(name) {
                return Err(LowerError::Semantic { message: format!("variable {name} is already defined"), line: start.line, range: Some(start.range) });
            }
            self.body.pattern_names.insert(name);
            Some(name)
        } else { None };
        if component && record.is_none() && binding.is_none() { return Err(self.unsupported_expression()); }
        let required = if record.is_some() || (binding.is_some() && self.body.type_resolver.catalog.is_reference_assignable(source_ty, &ty)) { 21 }
            else if binding.is_some() || !crate::hir::pattern::is_reifiable(&ty) { 16 } else { 0 };
        self.body.body.minimum_source_version = self.body.body.minimum_source_version.max(required);
        let pattern = self.body.alloc_expr(Expr::Instanceof { expr: input, ty, binding, record });
        self.body.body.expr_lines.insert(pattern, start.line);
        if is_final { self.body.body.final_pattern_bindings.insert(pattern); }
        Ok(pattern)
    }

    fn parse_unary(&mut self) -> LowerResult<ExprId> {
        if self.eat(JavaSyntaxKind::Plus) {
            return self.parse_unary();
        }
        if self.looks_like_cast() {
            self.expect(JavaSyntaxKind::LParen)?;
            let mut bounds = vec![self.parse_type()?];
            while self.eat(JavaSyntaxKind::Amp) {
                bounds.push(self.parse_type()?);
            }
            let ty = if bounds.len() == 1 {
                bounds.pop().unwrap()
            } else {
                Ty::Intersection(bounds)
            };
            self.expect(JavaSyntaxKind::RParen)?;
            let expr = self.parse_unary()?;
            return Ok(self.body.alloc_expr(Expr::Cast { ty, expr }));
        }
        if self.eat(JavaSyntaxKind::Minus) {
            if let Some(token) = self.peek()
                && matches!(token.kind, JavaSyntaxKind::IntLiteral | JavaSyntaxKind::LongLiteral) {
                let is_long = token.kind == JavaSyntaxKind::LongLiteral || token.text.ends_with(['l', 'L']);
                if let Some(value) = literal::negative_decimal_boundary(&token.text, is_long) {
                    self.pos += 1;
                    return Ok(self.body.alloc_expr(if is_long {Expr::LongLiteral(value)} else {Expr::IntLiteral(value)}));
                }
            }
            let operand = self.parse_unary()?;
            return Ok(self.body.alloc_expr(Expr::Unary {
                op: UnaryOp::Neg,
                operand,
            }));
        }
        if self.eat(JavaSyntaxKind::Bang) {
            let operand = self.parse_unary()?;
            return Ok(self.body.alloc_expr(Expr::Unary {
                op: UnaryOp::Not,
                operand,
            }));
        }
        if self.eat(JavaSyntaxKind::Tilde) {
            let operand = self.parse_unary()?;
            return Ok(self.body.alloc_expr(Expr::Unary {
                op: UnaryOp::BitNot,
                operand,
            }));
        }
        if self.eat(JavaSyntaxKind::Inc) {
            let operand = self.parse_unary()?;
            return Ok(self.body.alloc_expr(Expr::Unary {
                op: UnaryOp::PreInc,
                operand,
            }));
        }
        if self.eat(JavaSyntaxKind::Dec) {
            let operand = self.parse_unary()?;
            return Ok(self.body.alloc_expr(Expr::Unary {
                op: UnaryOp::PreDec,
                operand,
            }));
        }

        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> LowerResult<ExprId> {
        let mut reference_line = self.peek().map(|token| token.line);
        let mut expr = self.parse_primary()?;

        loop {
            // A receiver has no assignment/invocation target context. Infer
            // its standalone diamond type before resolving the member.
            if matches!(self.peek_kind(), Some(JavaSyntaxKind::Dot | JavaSyntaxKind::ColonColon)) {
                self.body.refine_diamond_site(expr);
            }
            if self.eat(JavaSyntaxKind::ColonColon) {
                let explicit_arguments = self.peek_kind() == Some(JavaSyntaxKind::Lt);
                if explicit_arguments {
                    let _ = self.parse_type_arguments()?;
                }
                if self.eat(JavaSyntaxKind::NewKw) {
                    let Expr::ClassName(owner) = self.body.body.exprs[expr] else {
                        return Err(self.unsupported_expression());
                    };
                    self.check_inferred_constructor_reference(&Ty::Class(owner), explicit_arguments)?;
                    let new_obj = self.body.alloc_expr(Expr::NewObject {
                        class: Ty::Class(owner),
                        args: Vec::new(),
                        anonymous: None,
                    });
                    return Ok(self.body.alloc_expr(Expr::Lambda {
                        params: Vec::new(),
                        body: LambdaBody::Expr(new_obj),
                        target_ty: None,
                        captured_locals: Vec::new(),
                        captures_this: false,
                        reference: Some(LambdaReference::Constructor(Ty::Class(owner))),
                    }));
                }
                let method = Ustr::from(&self.expect_ident()?);
                if let Expr::ClassName(owner) = self.body.body.exprs[expr] {
                    let parameter =
                        Ustr::from(&format!("$methodRef{}", self.body.body.exprs.len()));
                    let target = self.body.alloc_expr(Expr::Ident(parameter));
                    let call = self.body.alloc_expr(Expr::MethodCall {
                        target: Some(target),
                        method,
                        args: Vec::new(),
                    });
                    return Ok(self.body.alloc_expr(Expr::Lambda {
                        params: vec![LambdaParam {
                            is_final: false,
                            name: parameter,
                            ty: Some(Ty::Class(owner)),
                            explicit_ty: false,
                        }],
                        body: LambdaBody::Expr(call),
                        target_ty: None,
                        captured_locals: Vec::new(),
                        captures_this: false,
                        reference: Some(LambdaReference::TypeMethod {
                            owner: Ty::Class(owner),
                            method,
                        }),
                    }));
                }
                let capture = if matches!(self.body.body.exprs[expr], Expr::Super | Expr::QualifiedSuper { .. }) {
                    None
                } else {
                    Some(CapturedField {
                        source_name: None,
                        name: Ustr::from(&format!(
                            "$methodRefReceiver{}",
                            self.body.body.exprs.len()
                        )),
                        ty: self.body.expr_ty(expr),
                        access_flags: 0,
                    })
                };
                let receiver = capture
                    .as_ref()
                    .map(|capture| self.body.alloc_expr(Expr::Ident(capture.name)))
                    .unwrap_or(expr);
                let call = self.body.alloc_expr(Expr::MethodCall {
                    target: Some(receiver),
                    method,
                    args: Vec::new(),
                });
                let mut enclosing_locals = HashMap::new();
                for scope in &self.body.local_scopes {
                    enclosing_locals.extend(scope.iter().map(|(name, ty)| (*name, ty.clone())));
                }
                let lambda_body = LambdaBody::Expr(call);
                let (mut captured_locals, captures_this) =
                    self.body
                        .collect_lambda_captures(&lambda_body, &[], &enclosing_locals);
                captured_locals.extend(capture.iter().cloned());
                let reference = self.body.alloc_expr(Expr::Lambda {
                    params: Vec::new(),
                    body: lambda_body,
                    target_ty: None,
                    captured_locals,
                    captures_this,
                    reference: Some(LambdaReference::BoundMethod {
                        receiver: expr,
                        method,
                        capture,
                    }),
                });
                if let Some(line) = reference_line { self.body.body.expr_lines.insert(reference, line); }
                return Ok(reference);
            }
            if self.eat(JavaSyntaxKind::LBrack) {
                reference_line = Some(self.tokens[self.pos - 1].line);
                let index = self.parse_expr()?;
                self.expect(JavaSyntaxKind::RBrack)?;
                expr = self
                    .body
                    .alloc_expr(Expr::ArrayAccess { array: expr, index });
                continue;
            }

            if self.eat(JavaSyntaxKind::Dot) {
                let selection_line = self.tokens[self.pos - 1].line;
                self.body.freeze_invocation_receiver(expr);
                let type_arguments = self.parse_type_arguments()?;
                if self.eat(JavaSyntaxKind::ThisKw) {
                    let owner = match &self.body.body.exprs[expr] {
                        Expr::ClassName(owner) => self.body.type_resolver.catalog.qualified_this_receiver(
                            self.body.type_resolver.current_class_name().unwrap_or(""), owner.as_str()),
                        _ => self.body.expr_ty(expr),
                    };
                    // Keep the source qualifier: javac's blank-final rules
                    // distinguish C.this.field from this.field even in C.
                    let owner = if owner.erasure() == self.body.type_resolver.current_class_ty().erasure() {
                        self.body.type_resolver.current_class_ty()
                    } else { owner };
                    expr = self.body.alloc_expr(Expr::QualifiedThis(owner));
                    continue;
                }
                if self.eat(JavaSyntaxKind::SuperKw) {
                    if self.eat(JavaSyntaxKind::LParen) {
                        let args = self.parse_constructor_args()?;
                        expr = self.body.alloc_expr(Expr::ConstructorCall {
                            owner: self.body.type_resolver.current_super_ty(),
                            args,
                            enclosing_instance: Some(expr),
                        });
                        self.body.with_explicit_type_arguments(expr, type_arguments);
                        continue;
                    }
                    let interface = match self.body.body.exprs[expr] {
                        Expr::ClassName(owner)
                            if self.body.type_resolver.catalog.is_interface(owner.as_str()) =>
                        {
                            Some(Ty::Class(owner))
                        }
                        _ => None,
                    };
                    if let Some(interface) = interface {
                        expr = self.body.alloc_expr(Expr::Super);
                        self.body.body.expr_types.insert(expr, interface);
                    } else if let Expr::ClassName(owner) = self.body.body.exprs[expr] {
                        let owner = self.body.type_resolver.catalog.symbolic_type(owner.as_str());
                        let super_ty = self.body.type_resolver.catalog.instantiated_parent_types(&owner)
                            .into_iter().find(|ty| !self.body.type_resolver.catalog.is_interface(&ty.internal_name()))
                            .unwrap_or_else(Ty::object);
                        expr = self.body.alloc_expr(Expr::QualifiedSuper { owner, super_ty });
                    } else {
                        expr = self.body.alloc_expr(Expr::Super);
                    }
                    continue;
                }
                if self.eat(JavaSyntaxKind::NewKw) {
                    let constructor_type_arguments = self.parse_type_arguments()?;
                    let type_start = self.pos;
                    self.skip_annotations();
                    let inner_name = self.expect_ident()?;
                    let member_applied = self.peek_kind() == Some(JavaSyntaxKind::Lt);
                    let member_type_arguments = self.parse_type_arguments()?;
                    let type_end = self.pos;
                    let uses_diamond = member_applied && member_type_arguments.is_empty();
                    let outer_internal = if let Expr::ClassName(owner) = self.body.body.exprs[expr]
                    {
                        owner.to_string()
                    } else {
                        self.body.expr_ty(expr).internal_name()
                    };
                    let candidate = format!("{outer_internal}${inner_name}");
                    let class_ty = if self
                        .body
                        .type_resolver
                        .catalog
                        .contains_internal_class(&candidate)
                    {
                        Ty::class(candidate)
                    } else {
                        self.body.resolve_type_name(&inner_name)?
                    };
                    let qualifier = self.body.expr_ty(expr);
                    if self.body.type_resolver.member_type_flags(&class_ty) & crate::classfile::ACC_STATIC != 0 {
                        return Err(LowerError::Semantic {
                            message: "qualified new cannot instantiate a static member type".to_owned(),
                            line: self.peek().map_or(1, |token| token.line),
                            range: self.peek().map(|token| token.syntax.text_range()),
                        });
                    }
                    self.body.type_resolver.check_rare_member_type(&qualifier, matches!(qualifier, Ty::Applied(..)),
                        &class_ty, member_applied, self.peek().map_or(1, |token| token.line))?;
                    let class_ty = if member_type_arguments.is_empty() { class_ty } else {
                        Ty::Applied(Ustr::from(&class_ty.internal_name()), member_type_arguments)
                    };
                    self.expect(JavaSyntaxKind::LParen)?;
                    let args = self.parse_args_after_open_paren()?;
                    expr = if self.peek_kind() == Some(JavaSyntaxKind::LBrace)
                        || self.at_anonymous_body_member()
                    {
                        self.finish_anonymous_object(class_ty, args, uses_diamond, Some(expr), self.tokens[type_start..type_end].to_vec())?
                    } else {
                        let mut info = self
                            .body
                            .type_resolver
                            .catalog
                            .local_class(&class_ty.internal_name())
                            .unwrap_or(AnonymousObject {
                                uses_diamond: false,
                                class_name: Ustr::from(&class_ty.internal_name()),
                                constructor_params: vec![],
                                captures_enclosing_this: true, enclosing_this_is_capture: false,
                                captured_locals: vec![],
                                is_local: true,
                                enclosing_this_ty: Some(self.body.expr_ty(expr)),
                                enclosing_instance: None,
                                super_enclosing_instance: None,
                            });
                        info.enclosing_instance = Some(expr);
                        self.body.alloc_expr(Expr::NewObject {
                            class: class_ty,
                            args,
                            anonymous: Some(info),
                        })
                    };
                    self.body
                        .with_explicit_type_arguments(expr, constructor_type_arguments);
                    continue;
                }
                let name = self.expect_ident()?;
                let name = Ustr::from(&name);
                let line = self.peek().map(|token| token.line).unwrap_or(1);
                expr = if self.eat(JavaSyntaxKind::LParen) {
                    let args = self.parse_args_after_open_paren()?;
                    self.body.alloc_expr(Expr::MethodCall {
                        target: Some(expr),
                        method: name,
                        args,
                    })
                } else {
                    if !type_arguments.is_empty() {
                        return Err(LowerError::Semantic {
                            message: "explicit type arguments require a method invocation"
                                .to_owned(),
                            line: self.tokens[self.pos - 1].line,
                            range: None,
                        });
                    }
                    self.body.alloc_expr(Expr::FieldAccess {
                        target: expr,
                        field: name,
                    })
                };
                reference_line = Some(if matches!(self.body.body.exprs[expr], Expr::MethodCall { .. }) {
                    line
                } else { selection_line });
                self.body.body.expr_lines.insert(expr, line);
                self.body.with_explicit_type_arguments(expr, type_arguments);
                continue;
            }

            if self.peek_kind() == Some(JavaSyntaxKind::LParen) {
                let line = self.peek().map(|token| token.line).unwrap_or(1);
                self.pos += 1;
                let args = if matches!(self.body.body.exprs[expr], Expr::This | Expr::Super) {
                    self.parse_constructor_args()?
                } else { self.parse_args_after_open_paren()? };
                let type_arguments = self
                    .body
                    .body
                    .explicit_type_arguments
                    .get(&expr)
                    .cloned()
                    .unwrap_or_default();
                expr = self.finish_direct_call(expr, args)?;
                reference_line = Some(line);
                self.body.body.expr_lines.insert(expr, line);
                self.body.with_explicit_type_arguments(expr, type_arguments);
                continue;
            }

            if self.eat(JavaSyntaxKind::Inc) {
                return Ok(self.body.alloc_expr(Expr::PostInc(expr)));
            }
            if self.eat(JavaSyntaxKind::Dec) {
                return Ok(self.body.alloc_expr(Expr::PostDec(expr)));
            }

            return Ok(expr);
        }
    }

    fn parse_primary(&mut self) -> LowerResult<ExprId> {
        if self.at_class_literal() {
            let ty = self.parse_type()?;
            self.expect(JavaSyntaxKind::Dot)?;
            self.expect(JavaSyntaxKind::ClassKw)?;
            return Ok(self.body.alloc_expr(Expr::ClassLiteral(ty)));
        }
        if self.at_type_method_ref() {
            return self.parse_type_method_ref();
        }
        let Some(token) = self.peek().cloned() else {
            return Err(self.unsupported_expression());
        };

        if matches!(token.kind, JavaSyntaxKind::IntLiteral | JavaSyntaxKind::LongLiteral)
            && !literal::integer_literal_in_range(&token.text,
                token.kind == JavaSyntaxKind::LongLiteral || token.text.ends_with(['l', 'L'])) {
            return Err(LowerError::Semantic { message: "integer number too large".to_owned(),
                line: token.line, range: Some(token.range) });
        }

        match token.kind {
            JavaSyntaxKind::IntLiteral => {
                self.pos += 1;
                if token.text.ends_with(['l', 'L']) {
                    return Ok(self
                        .body
                        .alloc_expr(Expr::LongLiteral(literal::parse_long_literal(&token.text))));
                }
                Ok(self
                    .body
                    .alloc_expr(Expr::IntLiteral(literal::parse_int_literal(&token.text))))
            }
            JavaSyntaxKind::LongLiteral => {
                self.pos += 1;
                Ok(self
                    .body
                    .alloc_expr(Expr::LongLiteral(literal::parse_long_literal(&token.text))))
            }
            JavaSyntaxKind::FloatLiteral => {
                self.pos += 1;
                if literal::has_float_suffix(&token.text) {
                    Ok(self
                        .body
                        .alloc_expr(Expr::FloatLiteral(literal::parse_float_literal(
                            &token.text,
                        ))))
                } else {
                    Ok(self
                        .body
                        .alloc_expr(Expr::DoubleLiteral(literal::parse_double_literal(
                            &token.text,
                        ))))
                }
            }
            JavaSyntaxKind::DoubleLiteral => {
                self.pos += 1;
                Ok(self
                    .body
                    .alloc_expr(Expr::DoubleLiteral(literal::parse_double_literal(
                        &token.text,
                    ))))
            }
            JavaSyntaxKind::CharLiteral => {
                self.pos += 1;
                Ok(self
                    .body
                    .alloc_expr(Expr::CharLiteral(literal::parse_char_literal(&token.text))))
            }
            JavaSyntaxKind::StringLiteral | JavaSyntaxKind::TextBlockLiteral => {
                self.pos += 1;
                let value = if token.kind == JavaSyntaxKind::TextBlockLiteral {
                    self.body.body.minimum_source_version = self.body.body.minimum_source_version.max(15);
                    literal::text_block_literal_value(&token.text)
                } else {
                    literal::string_literal_value(&token.text)
                };
                let expr = match value {
                    literal::StringLiteralValue::Utf8(s) => Expr::StringLiteral(s),
                    literal::StringLiteralValue::Utf16(units) => Expr::StringLiteralUnits(units),
                };
                Ok(self.body.alloc_expr(expr))
            }
            JavaSyntaxKind::TrueKw | JavaSyntaxKind::FalseKw => {
                self.pos += 1;
                Ok(self
                    .body
                    .alloc_expr(Expr::BoolLiteral(token.kind == JavaSyntaxKind::TrueKw)))
            }
            JavaSyntaxKind::NullKw => {
                self.pos += 1;
                Ok(self.body.alloc_expr(Expr::NullLiteral))
            }
            JavaSyntaxKind::ThisKw => {
                self.pos += 1;
                Ok(self.body.alloc_expr(Expr::This))
            }
            JavaSyntaxKind::SuperKw => {
                self.pos += 1;
                Ok(self.body.alloc_expr(Expr::Super))
            }
            JavaSyntaxKind::Lt if self.at_type_args_before_ctor_call() => {
                let arguments = self.parse_type_arguments()?;
                if self.eat(JavaSyntaxKind::ThisKw) {
                    let expr = self.body.alloc_expr(Expr::This);
                    Ok(self.body.with_explicit_type_arguments(expr, arguments))
                } else if self.eat(JavaSyntaxKind::SuperKw) {
                    let expr = self.body.alloc_expr(Expr::Super);
                    Ok(self.body.with_explicit_type_arguments(expr, arguments))
                } else {
                    Err(self.unsupported_expression())
                }
            }
            JavaSyntaxKind::NewKw => self.parse_new_expr(),
            JavaSyntaxKind::SwitchKw => {
                let switch = token
                    .syntax
                    .parent()
                    .and_then(|parent| {
                        parent
                            .ancestors()
                            .find(|node| node.kind() == JavaSyntaxKind::SwitchStmt)
                    })
                    .ok_or_else(|| self.unsupported_expression())?;
                let end = switch.text_range().end();
                while self
                    .peek()
                    .is_some_and(|token| token.syntax.text_range().end() <= end)
                {
                    self.pos += 1;
                }
                super::stmt::lower_switch_expr(&switch, self.body)
            }
            JavaSyntaxKind::Ident if self.at_ident_lambda() => {
                self.parse_ident_lambda(token.text.as_str())
            }
            JavaSyntaxKind::Ident => {
                let ident = Ustr::from(&token.text);
                // Method names have their own namespace. A same-named local,
                // constant or imported field cannot turn f(...) into a field call.
                if self.tokens.get(self.pos + 1).is_some_and(|token| token.kind == JavaSyntaxKind::LParen) {
                    self.pos += 1;
                    return Ok(self.body.alloc_expr(Expr::Ident(ident)));
                }
                if let Some(value) = self.body.constant(ident) {
                    let declared_ty = self.body.local_ty(ident).or_else(|| self.body.field_ty(ident));
                    self.pos += 1;
                    let expr = self.body.alloc_constant(value);
                    if let Some(ty) = declared_ty
                        && matches!(ty, Ty::Byte | Ty::Short)
                    {
                        self.body.body.expr_types.insert(expr, ty);
                    }
                    Arc::make_mut(&mut self.body.body.constant_read_sources).insert(expr, ident);
                    return Ok(expr);
                }
                if self.body.local_ty(ident).is_none()
                    && self.body.field_ty(ident).is_none()
                    && let Some(field) = self
                        .body
                        .type_resolver
                        .resolve_imported_static_field(ident.as_str(), token.line)?
                {
                    self.pos += 1;
                    let site = self.body.type_resolver.imported_field_site(ident.as_str(), &field)
                        .unwrap_or(&field.owner).to_owned();
                    let target = self.body.alloc_expr(Expr::ClassName(Ustr::from(&site)));
                    return Ok(self.body.alloc_expr(Expr::FieldAccess {
                        target,
                        field: ident,
                    }));
                }
                if self
                    .body
                    .local_ty(Ustr::from(token.text.as_str()))
                    .is_none()
                    && self
                        .body
                        .field_ty(Ustr::from(token.text.as_str()))
                        .is_none()
                {
                    let mut names = vec![token.text.clone()];
                    let mut end = self.pos + 1;
                    while self
                        .tokens
                        .get(end)
                        .is_some_and(|t| t.kind == JavaSyntaxKind::Dot)
                        && self
                            .tokens
                            .get(end + 1)
                            .is_some_and(|t| t.kind == JavaSyntaxKind::Ident)
                    {
                        names.push(self.tokens[end + 1].text.clone());
                        end += 2;
                    }
                    // An expression name is reclassified at each prefix: a
                    // field wins over a same-named member type. Keep the type
                    // namespace for constructor references (and class literals,
                    // which were handled before ordinary primary expressions).
                    let mut after_reference = end + 1;
                    if self.tokens.get(after_reference).is_some_and(|t| t.kind == JavaSyntaxKind::Lt) {
                        after_reference = self.matching_rangle(after_reference).map_or(after_reference, |end| end + 1);
                    }
                    let constructor_reference = self.tokens.get(end).is_some_and(|t| t.kind == JavaSyntaxKind::ColonColon)
                        && self.tokens.get(after_reference).is_some_and(|t| t.kind == JavaSyntaxKind::NewKw);
                    if !constructor_reference {
                        for length in 1..names.len() {
                            if let Some(owner) = self.body.type_resolver.resolve_class_reference(&names[..length].join("."))
                                && self.body.type_resolver.catalog.resolve_field(&Ty::class(&owner), &names[length]).is_some() {
                                    self.pos += length * 2 - 1;
                                    return Ok(self.body.alloc_expr(Expr::ClassName(Ustr::from(&owner))));
                                }
                        }
                    }
                    for length in (1..=names.len()).rev() {
                        if let Some(owner) = self
                            .body
                            .type_resolver
                            .resolve_class_reference(&names[..length].join("."))
                        {
                            self.pos += length * 2 - 1;
                            return Ok(self.body.alloc_expr(Expr::ClassName(Ustr::from(&owner))));
                        }
                    }
                }
                let name = self.expect_ident()?;
                let name = Ustr::from(&name);
                if self.peek_kind() == Some(JavaSyntaxKind::Dot)
                    && self.body.local_ty(name).is_none()
                    && self.body.field_ty(name).is_none()
                    && let Some(class_name) = self
                        .body
                        .type_resolver
                        .resolve_class_reference(name.as_str())
                {
                    return Ok(self
                        .body
                        .alloc_expr(Expr::ClassName(Ustr::from(&class_name))));
                }
                if self.body.pattern_name_is_out_of_scope(name) {
                    // Preserve the source binding when an inactive pattern has
                    // the same spelling as a field. Codegen may still have a
                    // slot for that pattern on the opposite control-flow path.
                    let current = self.body.type_resolver.current_class_ty();
                    let field = self.body.type_resolver.catalog.resolve_field(&current, name.as_str())
                        .map(|field| (field, false))
                        .or_else(|| self.body.type_resolver.current_class_name().and_then(|owner| {
                            self.body.type_resolver.catalog.enclosing_field(owner, name.as_str())
                        }).map(|field| (field, true)));
                    if let Some((field, enclosing)) = field {
                        let target = if field.access_flags & crate::classfile::ACC_STATIC != 0 {
                            Expr::ClassName(Ustr::from(&field.owner))
                        } else if enclosing {
                            Expr::QualifiedThis(Ty::class(&field.owner))
                        } else { Expr::This };
                        let target = self.body.alloc_expr(target);
                        let id = self.body.alloc_expr(Expr::FieldAccess { target, field: name });
                        self.body.body.expr_types.insert(id, field.ty);
                        return Ok(id);
                    }
                    return Err(LowerError::PatternVariableOutOfScope(name.to_string()));
                }
                let ty = self
                    .body
                    .local_ty(name)
                    .or_else(|| self.body.field_ty(name));
                let id = self.body.alloc_expr(Expr::Ident(name));
                if !self.body.active_lambda_params.contains(&name)
                    && let Some(ty) = ty
                {
                    self.body.body.expr_types.insert(id, ty);
                }
                Ok(id)
            }
            JavaSyntaxKind::LParen if self.is_lambda_paren() => self.parse_parenthesized_lambda(),
            JavaSyntaxKind::LParen => {
                self.pos += 1;
                let inner = self.parse_expr()?;
                self.expect(JavaSyntaxKind::RParen)?;
                Ok(self.body.alloc_expr(Expr::Parens(inner)))
            }
            _ => Err(self.unsupported_expression()),
        }
    }

    fn at_class_literal(&self) -> bool {
        self.class_literal_at(self.pos)
    }

    fn class_literal_at(&self, position: usize) -> bool {
        use JavaSyntaxKind::*;
        let mut index = self.skip_annotations_from(position);
        while self.tokens.get(index).is_some_and(|token| {
            matches!(
                token.kind,
                Ident
                    | Dot
                    | LBrack
                    | RBrack
                    | At
                    | BooleanKw
                    | ByteKw
                    | CharKw
                    | ShortKw
                    | IntKw
                    | LongKw
                    | FloatKw
                    | DoubleKw
                    | VoidKw
            )
        }) {
            if self.tokens[index].kind == At {
                index = self.skip_annotations_from(index);
            } else {
                index += 1;
            }
        }
        index > position
            && self.tokens[index - 1].kind == Dot
            && self
                .tokens
                .get(index)
                .is_some_and(|token| token.kind == ClassKw)
    }

    fn at_type_method_ref(&self) -> bool {
        use JavaSyntaxKind::*;
        let mut index = self.skip_annotations_from(self.pos);
        let mut needs_type_syntax = index > self.pos;
        let Some(first) = self.tokens.get(index) else {
            return false;
        };
        if is_primitive_type_token(first.kind) {
            needs_type_syntax = true;
            index += 1;
        } else if first.kind == Ident {
            if self.body.type_resolver.is_type_variable(&first.text) {
                needs_type_syntax = true;
            }
            index += 1;
            loop {
                if self.tokens.get(index).is_some_and(|t| t.kind == Lt) {
                    let Some(close_gt) = self.matching_rangle(index) else {
                        return false;
                    };
                    needs_type_syntax = true;
                    index = close_gt + 1;
                }
                if self.tokens.get(index).is_some_and(|t| t.kind == Dot) {
                    let after_dot = self.skip_annotations_from(index + 1);
                    if self.tokens.get(after_dot).is_some_and(|t| t.kind == Ident) {
                        index = after_dot + 1;
                        continue;
                    }
                }
                break;
            }
        } else {
            return false;
        }
        loop {
            index = self.skip_annotations_from(index);
            if self.tokens.get(index).is_some_and(|t| t.kind == LBrack)
                && self.tokens.get(index + 1).is_some_and(|t| t.kind == RBrack)
            {
                needs_type_syntax = true;
                index += 2;
            } else {
                break;
            }
        }
        needs_type_syntax && self.tokens.get(index).is_some_and(|t| t.kind == ColonColon)
    }

    fn at_type_args_before_ctor_call(&self) -> bool {
        let Some(close_gt) = self.matching_rangle(self.pos) else {
            return false;
        };
        self.tokens.get(close_gt + 1).is_some_and(|token| {
            matches!(token.kind, JavaSyntaxKind::ThisKw | JavaSyntaxKind::SuperKw)
        })
    }

    fn check_inferred_constructor_reference(&self, owner: &Ty, explicit_arguments: bool) -> LowerResult<()> {
        if explicit_arguments && matches!(owner, Ty::Class(_))
            && !self.body.type_resolver.catalog.class_type_parameters(&owner.internal_name()).is_empty()
        {
            return Err(LowerError::Semantic {
                message: "constructor reference cannot combine inferred class arguments with explicit constructor type arguments".to_owned(),
                line: self.tokens.get(self.pos.saturating_sub(1)).map_or(1, |token| token.line),
                range: self.tokens.get(self.pos.saturating_sub(1)).map(|token| token.range),
            });
        }
        Ok(())
    }

    fn parse_type_method_ref(&mut self) -> LowerResult<ExprId> {
        let ty = self.parse_type()?;
        self.expect(JavaSyntaxKind::ColonColon)?;
        let explicit_arguments = self.peek_kind() == Some(JavaSyntaxKind::Lt);
        if explicit_arguments {
            let _ = self.parse_type_arguments()?;
        }
        if self.eat(JavaSyntaxKind::NewKw) {
            self.check_inferred_constructor_reference(&ty, explicit_arguments)?;
            let constructor_ty = ty.clone();
            if let Ty::Array(element) = ty {
                let len_param = Ustr::from(&format!("$methodRefLen{}", self.body.body.exprs.len()));
                let len_ident = self.body.alloc_expr(Expr::Ident(len_param));
                let mut dims = vec![Some(len_ident)];
                let mut inner = *element;
                while let Ty::Array(next) = inner {
                    dims.push(None);
                    inner = *next;
                }
                let new_arr = self.body.alloc_expr(Expr::NewArray {
                    element_type: inner,
                    dimensions: dims,
                    initializer: None,
                });
                return Ok(self.body.alloc_expr(Expr::Lambda {
                    params: vec![LambdaParam {
                        is_final: false,
                        name: len_param,
                        ty: Some(Ty::Int),
                        explicit_ty: false,
                    }],
                    body: LambdaBody::Expr(new_arr),
                    target_ty: None,
                    captured_locals: Vec::new(),
                    captures_this: false,
                    reference: Some(LambdaReference::ArrayConstructor(constructor_ty)),
                }));
            }
            let new_obj = self.body.alloc_expr(Expr::NewObject {
                class: ty,
                args: Vec::new(),
                anonymous: None,
            });
            return Ok(self.body.alloc_expr(Expr::Lambda {
                params: Vec::new(),
                body: LambdaBody::Expr(new_obj),
                target_ty: None,
                captured_locals: Vec::new(),
                captures_this: false,
                reference: Some(LambdaReference::Constructor(constructor_ty)),
            }));
        }
        let method = Ustr::from(&self.expect_ident()?);
        let parameter = Ustr::from(&format!("$methodRef{}", self.body.body.exprs.len()));
        let target = self.body.alloc_expr(Expr::Ident(parameter));
        let call = self.body.alloc_expr(Expr::MethodCall {
            target: Some(target),
            method,
            args: Vec::new(),
        });
        Ok(self.body.alloc_expr(Expr::Lambda {
            params: vec![LambdaParam {
                is_final: false,
                name: parameter,
                ty: Some(ty.clone()),
                explicit_ty: false,
            }],
            body: LambdaBody::Expr(call),
            target_ty: None,
            captured_locals: Vec::new(),
            captures_this: false,
            reference: Some(LambdaReference::TypeMethod { owner: ty, method }),
        }))
    }

    fn parse_ident_lambda(&mut self, name: &str) -> LowerResult<ExprId> {
        self.pos += 1;
        self.expect(JavaSyntaxKind::Arrow)?;
        self.finish_lambda(vec![lambda_param(Ustr::from(name))])
    }

    fn parse_parenthesized_lambda(&mut self) -> LowerResult<ExprId> {
        self.expect(JavaSyntaxKind::LParen)?;
        let params = self.parse_lambda_params()?;
        self.expect(JavaSyntaxKind::Arrow)?;
        self.finish_lambda(params)
    }

    fn parse_lambda_params(&mut self) -> LowerResult<Vec<LambdaParam>> {
        let mut params = Vec::new();
        if self.eat(JavaSyntaxKind::RParen) {
            return Ok(params);
        }

        loop {
            let mut is_final = false;
            while self.peek_kind() == Some(JavaSyntaxKind::At)
                || self.peek_kind() == Some(JavaSyntaxKind::FinalKw)
            {
                if self.eat(JavaSyntaxKind::FinalKw) {
                    is_final = true;
                    continue;
                }
                self.skip_annotations();
            }
            if self.eat(JavaSyntaxKind::VarKw) {
                self.body.body.minimum_source_version = self.body.body.minimum_source_version.max(11);
                let name = Ustr::from(&self.expect_ident()?);
                params.push(lambda_param(name));
            } else if self.peek_kind() == Some(JavaSyntaxKind::Ident)
                && self.tokens.get(self.pos + 1).is_some_and(|t| {
                    matches!(t.kind, JavaSyntaxKind::Comma | JavaSyntaxKind::RParen)
                })
            {
                let name = Ustr::from(&self.expect_ident()?);
                params.push(lambda_param(name));
            } else {
                let mut ty = self.parse_type()?;
                if self.eat(JavaSyntaxKind::Ellipsis) {
                    ty = Ty::Array(Box::new(ty));
                }
                let name = Ustr::from(&self.expect_ident()?);
                while self.eat(JavaSyntaxKind::LBrack) {
                    self.expect(JavaSyntaxKind::RBrack)?;
                    ty = Ty::Array(Box::new(ty));
                }
                params.push(LambdaParam {
                    is_final,
                    name,
                    ty: Some(ty),
                    explicit_ty: true,
                });
            }
            if let Some(param) = params.last_mut() {
                param.is_final = is_final;
            }
            if self.eat(JavaSyntaxKind::Comma) {
                continue;
            }
            self.expect(JavaSyntaxKind::RParen)?;
            return Ok(params);
        }
    }

    fn finish_lambda(&mut self, params: Vec<LambdaParam>) -> LowerResult<ExprId> {
        let mut enclosing_locals = HashMap::new();
        for scope in &self.body.local_scopes {
            enclosing_locals.extend(scope.iter().map(|(name, ty)| (*name, ty.clone())));
        }
        self.body.enter_scope();
        let saved = self.body.active_lambda_params.len();
        self.body
            .active_lambda_params
            .extend(params.iter().map(|param| param.name));
        for param in &params {
            enclosing_locals.remove(&param.name);
            self.body
                .define_local(param.name, param.ty.clone().unwrap_or_else(Ty::object));
        }
        let expression_start = self.body.body.exprs.len();
        let body = self.parse_lambda_body()?;
        let expression_end = self.body.body.exprs.len();
        self.body.exit_scope();
        self.body.active_lambda_params.truncate(saved);
        let (captured_locals, captures_this) =
            self.body
                .collect_lambda_captures(&body, &params, &enclosing_locals);
        let lambda = self.body.alloc_expr(Expr::Lambda {
            params,
            body,
            target_ty: None,
            captured_locals,
            captures_this,
            reference: None,
        });
        for index in expression_start..expression_end {
            let expression = ExprId::from_raw(la_arena::RawIdx::from_u32(index as u32));
            // Nested lambda bodies already have their nearest owner.
            self.body.lambda_expression_owners.entry(expression).or_insert(lambda);
        }
        Ok(lambda)
    }

    fn parse_lambda_body(&mut self) -> LowerResult<LambdaBody> {
        if self.at_lambda_block() {
            // Keep the original syntax node, source positions, and surrounding
            // bindings. Skipping these tokens silently discarded lambda code.
            let block = self
                .peek()
                .and_then(|token| token.syntax.parent())
                .filter(|node| node.kind() == JavaSyntaxKind::Block)
                .ok_or_else(|| self.unsupported_expression())?;
            self.take_anonymous_body_tokens()?;
            return Ok(LambdaBody::Block(super::stmt::lower_block(
                &block, self.body,
            )?));
        }
        Ok(LambdaBody::Expr(self.parse_expr()?))
    }

    fn parse_new_expr(&mut self) -> LowerResult<ExprId> {
        self.expect(JavaSyntaxKind::NewKw)?;
        let constructor_type_arguments = self.parse_type_arguments()?;
        let type_start = self.pos;
        let line = self.peek().map_or(1, |token| token.line);
        let mut type_sites = Vec::new();
        let element_type = self.parse_type_base_with_sites(Some(&mut type_sites))?;
        let type_end = self.pos;
        let uses_diamond = self.pos >= 2 && self.tokens[self.pos-2].kind == JavaSyntaxKind::Lt
            && self.tokens[self.pos-1].kind == JavaSyntaxKind::Gt;

        if self.eat(JavaSyntaxKind::LParen) {
            let args = self.parse_args_after_open_paren()?;
            if self.peek_kind() == Some(JavaSyntaxKind::LBrace) || self.at_anonymous_body_member() {
                let expr = self.finish_anonymous_object(element_type, args, uses_diamond, None, self.tokens[type_start..type_end].to_vec())?;
                return Ok(self
                    .body
                    .with_explicit_type_arguments(expr, constructor_type_arguments));
            }
            let expr = self.body.alloc_expr(Expr::NewObject {
                class: element_type,
                args,
                anonymous: None,
            });
            if uses_diamond {
                self.body.diamond_creations.insert(expr);
                self.body.body.diamond_creations.insert(expr);
            }
            return Ok(self
                .body
                .with_explicit_type_arguments(expr, constructor_type_arguments));
        }

        // A raw generic segment makes the nonstatic member chain raw as
        // well. Static nesting starts a separate chain of type arguments.
        let mut raw_component = false;
        for site in type_sites.iter().rev() {
            if matches!(site, Ty::Class(owner) if !self.body.type_resolver.catalog.class_type_parameters(owner.as_str()).is_empty()) {
                raw_component = true;
                break;
            }
            if self.body.type_resolver.member_type_flags(site) & crate::classfile::ACC_STATIC != 0 { break; }
        }
        let element_type = if raw_component { element_type.erasure() } else { element_type };
        self.check_array_enclosing_types(&element_type, &type_sites, line)?;
        let mut dimensions = Vec::new();
        loop {
            self.skip_annotations();
            if !self.eat(JavaSyntaxKind::LBrack) {
                break;
            }
            let size = if self.eat(JavaSyntaxKind::RBrack) {
                None
            } else {
                let size = self.parse_expr()?;
                self.expect(JavaSyntaxKind::RBrack)?;
                Some(size)
            };
            dimensions.push(size);
        }

        let initializer = if self.eat(JavaSyntaxKind::LBrace) {
            let mut component = element_type.clone();
            for _ in 1..dimensions.len().max(1) {
                component = Ty::Array(Box::new(component));
            }
            Some(self.parse_typed_array_initializer(&component)?)
        } else {
            None
        };

        Ok(self.body.alloc_expr(Expr::NewArray {
            element_type,
            dimensions,
            initializer,
        }))
    }

    fn finish_anonymous_object(&mut self, base_type: Ty, args: Vec<ExprId>, uses_diamond: bool, super_enclosing: Option<ExprId>, type_tokens: Vec<ExprToken>) -> LowerResult<ExprId> {
        let annotations = super::super_annotations::anonymous(&type_tokens,
            self.body.type_resolver.is_interface(&base_type.internal_name()), &self.body.type_resolver)?;
        let body_tokens = self.take_anonymous_body_tokens()?;
        let expr = anonymous::lower_object(self.body, base_type, args, body_tokens, uses_diamond, super_enclosing)?;
        if !annotations.is_empty() && let Some(declaration) = self.body.anonymous_types.last_mut() {
            Arc::make_mut(declaration).scoped_annotation_groups.extend(annotations);
        }
        Ok(expr)
    }

    fn take_anonymous_body_tokens(&mut self) -> LowerResult<Vec<ExprToken>> {
        if self.peek_kind() != Some(JavaSyntaxKind::LBrace) {
            return self.take_body_tokens_without_open_brace();
        }

        let mut depth = 0usize;
        let mut tokens = Vec::new();
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(self.unsupported_expression());
            };
            self.pos += 1;
            match token.kind {
                JavaSyntaxKind::LBrace => depth += 1,
                JavaSyntaxKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    tokens.push(token);
                    if depth == 0 {
                        return Ok(tokens);
                    }
                    continue;
                }
                _ => {}
            }
            tokens.push(token);
        }
    }

    fn take_body_tokens_without_open_brace(&mut self) -> LowerResult<Vec<ExprToken>> {
        let mut depth = 0usize;
        let mut tokens = Vec::new();
        loop {
            let Some(token) = self.peek().cloned() else {
                return Err(self.unsupported_expression());
            };
            self.pos += 1;
            match token.kind {
                JavaSyntaxKind::LBrace => {
                    depth += 1;
                    tokens.push(token);
                }
                JavaSyntaxKind::RBrace if depth == 0 => return Ok(tokens),
                JavaSyntaxKind::RBrace => {
                    depth -= 1;
                    tokens.push(token);
                }
                _ => tokens.push(token),
            }
        }
    }

    fn finish_direct_call(&mut self, expr: ExprId, args: Vec<ExprId>) -> LowerResult<ExprId> {
        match self.body.body.exprs[expr].clone() {
            Expr::Ident(method) => {
                // Preserve the source form before static-import resolution can
                // replace the implicit receiver with a class qualifier.
                if method.as_str() == "yield" {
                    self.body.body.unqualified_yield_call = true;
                }
                let arg_types = args
                    .iter()
                    .map(|arg| self.body.expr_ty(*arg))
                    .collect::<Vec<_>>();
                let target = self
                    .body
                    .type_resolver
                    .resolve_imported_static_method(method.as_str(), &arg_types)
                    .map(|reference| {
                        let site = self.body.type_resolver.imported_method_site(method.as_str(), &arg_types, &reference)
                            .unwrap_or(&reference.owner).to_owned();
                        self.body.alloc_expr(Expr::ClassName(Ustr::from(&site)))
                    });
                Ok(self.body.alloc_expr(Expr::MethodCall {
                    target,
                    method,
                    args,
                }))
            }
            Expr::FieldAccess { target, field } => Ok(self.body.alloc_expr(Expr::MethodCall {
                target: Some(target),
                method: field,
                args,
            })),
            Expr::This => Ok(self.body.alloc_expr(Expr::ConstructorCall {
                owner: self.body.type_resolver.current_class_ty(),
                args,
                enclosing_instance: None,
            })),
            Expr::Super => Ok(self.body.alloc_expr(Expr::ConstructorCall {
                owner: self.body.type_resolver.current_super_ty(),
                args,
                enclosing_instance: None,
            })),
            _ => Err(self.unsupported_expression()),
        }
    }

    fn parse_typed_array_initializer(&mut self, element_ty: &Ty) -> LowerResult<ArrayInit> {
        let mut elements = Vec::new();
        if self.eat(JavaSyntaxKind::RBrace) {
            return Ok(ArrayInit { elements });
        }
        if self.eat(JavaSyntaxKind::Comma) && self.eat(JavaSyntaxKind::RBrace) {
            return Ok(ArrayInit { elements });
        }
        loop {
            let element = if self.eat(JavaSyntaxKind::LBrace) {
                let Ty::Array(nested) = element_ty else {
                    return Err(self.unsupported_expression());
                };
                let initializer = self.parse_typed_array_initializer(nested)?;
                self.body.alloc_expr(Expr::NewArray {
                    element_type: (**nested).clone(),
                    dimensions: vec![None],
                    initializer: Some(initializer),
                })
            } else {
                self.parse_expr()?
            };
            elements.push(element);
            if self.eat(JavaSyntaxKind::Comma) {
                if self.eat(JavaSyntaxKind::RBrace) {
                    break;
                }
            } else {
                self.expect(JavaSyntaxKind::RBrace)?;
                break;
            }
        }
        Ok(ArrayInit { elements })
    }

    fn parse_constructor_args(&mut self) -> LowerResult<Vec<ExprId>> {
        let previous = self.body.constructor_arguments;
        self.body.constructor_arguments = true;
        let result = self.parse_args_after_open_paren();
        self.body.constructor_arguments = previous;
        result
    }

    fn parse_args_after_open_paren(&mut self) -> LowerResult<Vec<ExprId>> {
        let mut args = Vec::new();
        if self.eat(JavaSyntaxKind::RParen) {
            return Ok(args);
        }

        loop {
            args.push(self.parse_expr()?);
            if self.eat(JavaSyntaxKind::Comma) {
                continue;
            }
            self.expect(JavaSyntaxKind::RParen)?;
            break;
        }

        Ok(args)
    }

    fn parse_type(&mut self) -> LowerResult<Ty> {
        let mut ty = self.parse_type_base()?;
        loop {
            self.skip_annotations();
            if !self.eat(JavaSyntaxKind::LBrack) {
                break;
            }
            self.expect(JavaSyntaxKind::RBrack)?;
            ty = Ty::Array(Box::new(ty));
        }
        Ok(ty)
    }

    fn parse_type_base(&mut self) -> LowerResult<Ty> {
        self.parse_type_base_with_sites(None)
    }

    fn parse_type_base_with_sites(&mut self, sites: Option<&mut Vec<Ty>>) -> LowerResult<Ty> {
        self.skip_annotations();
        let Some(token) = self.peek().cloned() else {
            return Err(self.unsupported_expression());
        };

        let ty = match token.kind {
            JavaSyntaxKind::VoidKw => Ty::Void,
            JavaSyntaxKind::BooleanKw => Ty::Boolean,
            JavaSyntaxKind::ByteKw => Ty::Byte,
            JavaSyntaxKind::CharKw => Ty::Char,
            JavaSyntaxKind::ShortKw => Ty::Short,
            JavaSyntaxKind::IntKw => Ty::Int,
            JavaSyntaxKind::LongKw => Ty::Long,
            JavaSyntaxKind::FloatKw => Ty::Float,
            JavaSyntaxKind::DoubleKw => Ty::Double,
            JavaSyntaxKind::Ident => return self.parse_type_name(sites),
            _ => return Err(self.unsupported_expression()),
        };
        self.pos += 1;
        Ok(ty)
    }

    fn looks_like_cast(&self) -> bool {
        if self.peek_kind() != Some(JavaSyntaxKind::LParen) {
            return false;
        }

        let Some(close) = self.matching_rparen(self.pos) else {
            return false;
        };
        if close <= self.pos + 1 {
            return false;
        }

        let start = self.skip_annotations_from(self.pos + 1);
        if start >= close {
            return false;
        }
        let first = &self.tokens[start];
        if is_primitive_type_token(first.kind) {
            let mut i = start + 1;
            while i < close {
                i = self.skip_annotations_from(i);
                if i >= close {
                    break;
                }
                if !matches!(
                    self.tokens[i].kind,
                    JavaSyntaxKind::LBrack | JavaSyntaxKind::RBrack
                ) {
                    return false;
                }
                i += 1;
            }
            return true;
        }

        if first.kind != JavaSyntaxKind::Ident {
            return false;
        }
        let primitive_literal_operand = self.tokens.get(close + 1).is_some_and(|token|
            is_primitive_type_token(token.kind) || token.kind == JavaSyntaxKind::VoidKw)
            && self.class_literal_at(close + 1);
        if !primitive_literal_operand && self.tokens.get(close + 1).is_none_or(|t| {
            !matches!(
                t.kind,
                JavaSyntaxKind::Ident
                    | JavaSyntaxKind::ThisKw
                    | JavaSyntaxKind::SuperKw
                    | JavaSyntaxKind::NewKw
                    | JavaSyntaxKind::LParen
                    | JavaSyntaxKind::Bang
                    | JavaSyntaxKind::Tilde
                    | JavaSyntaxKind::At
                    | JavaSyntaxKind::IntLiteral
                    | JavaSyntaxKind::LongLiteral
                    | JavaSyntaxKind::FloatLiteral
                    | JavaSyntaxKind::DoubleLiteral
                    | JavaSyntaxKind::CharLiteral
                    | JavaSyntaxKind::StringLiteral
                    | JavaSyntaxKind::TextBlockLiteral
                    | JavaSyntaxKind::TrueKw
                    | JavaSyntaxKind::FalseKw
                    | JavaSyntaxKind::NullKw
                    | JavaSyntaxKind::SwitchKw
            )
        }) {
            return false;
        }
        let mut i = self.pos + 1;
        let mut angle_depth = 0usize;
        let mut prev_was_ident = false;
        while i < close {
            let before = i;
            i = self.skip_annotations_from(i);
            if i != before {
                prev_was_ident = false;
            }
            if i >= close {
                break;
            }
            match self.tokens[i].kind {
                kind if angle_depth > 0 && is_primitive_type_token(kind) => {
                    // A primitive is a reference type argument only as an
                    // array, possibly with annotations on the dimension.
                    let dim = self.skip_annotations_from(i + 1);
                    if prev_was_ident || dim + 1 >= close
                        || self.tokens[dim].kind != JavaSyntaxKind::LBrack
                        || self.tokens[dim + 1].kind != JavaSyntaxKind::RBrack
                    {
                        return false;
                    }
                    prev_was_ident = false;
                }
                JavaSyntaxKind::Ident => {
                    if prev_was_ident {
                        return false;
                    }
                    prev_was_ident = true;
                }
                JavaSyntaxKind::Comma => {
                    if angle_depth == 0 {
                        return false;
                    }
                    prev_was_ident = false;
                }
                JavaSyntaxKind::Lt => {
                    angle_depth += 1;
                    prev_was_ident = false;
                }
                JavaSyntaxKind::Gt => {
                    angle_depth = angle_depth.saturating_sub(1);
                    prev_was_ident = false;
                }
                JavaSyntaxKind::GtGt => {
                    angle_depth = angle_depth.saturating_sub(2);
                    prev_was_ident = false;
                }
                JavaSyntaxKind::Dot
                | JavaSyntaxKind::LBrack
                | JavaSyntaxKind::RBrack
                | JavaSyntaxKind::Question
                | JavaSyntaxKind::ExtendsKw
                | JavaSyntaxKind::SuperKw
                | JavaSyntaxKind::Amp => {
                    prev_was_ident = false;
                }
                _ => return false,
            }
            i += 1;
        }
        true
    }

    fn skip_annotations(&mut self) {
        self.pos = self.skip_annotations_from(self.pos);
    }

    fn skip_annotations_from(&self, mut i: usize) -> usize {
        while self
            .tokens
            .get(i)
            .is_some_and(|t| t.kind == JavaSyntaxKind::At)
        {
            i += 1;
            while self
                .tokens
                .get(i)
                .is_some_and(|t| t.kind == JavaSyntaxKind::Ident)
            {
                i += 1;
                if self
                    .tokens
                    .get(i)
                    .is_some_and(|t| t.kind == JavaSyntaxKind::Dot)
                    && self
                        .tokens
                        .get(i + 1)
                        .is_some_and(|t| t.kind == JavaSyntaxKind::Ident)
                {
                    i += 1;
                } else {
                    break;
                }
            }
            if self
                .tokens
                .get(i)
                .is_some_and(|t| t.kind == JavaSyntaxKind::LParen)
            {
                if let Some(close) = self.matching_rparen(i) {
                    i = close + 1;
                } else {
                    break;
                }
            }
        }
        i
    }

    fn matching_rangle(&self, open: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (index, token) in self.tokens.iter().enumerate().skip(open) {
            match token.kind {
                JavaSyntaxKind::Lt => depth += 1,
                JavaSyntaxKind::Gt => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(index);
                    }
                }
                JavaSyntaxKind::Semi | JavaSyntaxKind::LBrace | JavaSyntaxKind::RBrace => {
                    return None;
                }
                _ => {}
            }
        }
        None
    }

    fn matching_rparen(&self, open: usize) -> Option<usize> {
        let mut depth = 0usize;
        for (index, token) in self.tokens.iter().enumerate().skip(open) {
            match token.kind {
                JavaSyntaxKind::LParen => depth += 1,
                JavaSyntaxKind::RParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(index);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn is_lambda_paren(&self) -> bool {
        let mut depth = 1i32;
        let mut i = self.pos + 1;
        loop {
            if i >= self.tokens.len() {
                return false;
            }
            match self.tokens[i].kind {
                JavaSyntaxKind::LParen => depth += 1,
                JavaSyntaxKind::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        while i < self.tokens.len()
                            && matches!(
                                self.tokens[i].kind,
                                JavaSyntaxKind::Whitespace | JavaSyntaxKind::Comment
                            )
                        {
                            i += 1;
                        }
                        return i < self.tokens.len()
                            && self.tokens[i].kind == JavaSyntaxKind::Arrow;
                    }
                }
                JavaSyntaxKind::Arrow => return false,
                _ => {}
            }
            i += 1;
        }
    }

    fn peek(&self) -> Option<&ExprToken> {
        self.tokens.get(self.pos)
    }

    fn peek_kind(&self) -> Option<JavaSyntaxKind> {
        self.peek().map(|token| token.kind)
    }

    fn at_ident_lambda(&self) -> bool {
        self.tokens
            .get(self.pos + 1)
            .is_some_and(|token| token.kind == JavaSyntaxKind::Arrow)
    }

    fn at_lambda_block(&self) -> bool {
        self.peek_kind() == Some(JavaSyntaxKind::LBrace)
    }

    fn at_anonymous_body_member(&self) -> bool {
        matches!(
            self.peek_kind(),
            Some(
                JavaSyntaxKind::At
                    | JavaSyntaxKind::PublicKw
                    | JavaSyntaxKind::ProtectedKw
                    | JavaSyntaxKind::PrivateKw
                    | JavaSyntaxKind::StaticKw
                    | JavaSyntaxKind::FinalKw
                    | JavaSyntaxKind::AbstractKw
                    | JavaSyntaxKind::NativeKw
                    | JavaSyntaxKind::SynchronizedKw
                    | JavaSyntaxKind::TransientKw
                    | JavaSyntaxKind::VolatileKw
                    | JavaSyntaxKind::ClassKw
                    | JavaSyntaxKind::InterfaceKw
                    | JavaSyntaxKind::EnumKw
                    | JavaSyntaxKind::RecordKw
                    | JavaSyntaxKind::Ident
                    | JavaSyntaxKind::VoidKw
                    | JavaSyntaxKind::BooleanKw
                    | JavaSyntaxKind::ByteKw
                    | JavaSyntaxKind::CharKw
                    | JavaSyntaxKind::ShortKw
                    | JavaSyntaxKind::IntKw
                    | JavaSyntaxKind::LongKw
                    | JavaSyntaxKind::FloatKw
                    | JavaSyntaxKind::DoubleKw
            )
        )
    }

    fn peek_binary_op(&self) -> Option<(BinaryOp, u8)> {
        let token = self.peek()?;
        let op = match token.kind {
            JavaSyntaxKind::PipePipe => (BinaryOp::OrOr, 1),
            JavaSyntaxKind::AmpAmp => (BinaryOp::AndAnd, 2),
            JavaSyntaxKind::Pipe => (BinaryOp::Or, 3),
            JavaSyntaxKind::Caret => (BinaryOp::Xor, 4),
            JavaSyntaxKind::Amp => (BinaryOp::And, 5),
            JavaSyntaxKind::EqEq => (BinaryOp::Eq, 6),
            JavaSyntaxKind::Neq => (BinaryOp::Ne, 6),
            JavaSyntaxKind::Lt => (BinaryOp::Lt, 7),
            JavaSyntaxKind::Gt => (BinaryOp::Gt, 7),
            JavaSyntaxKind::Le => (BinaryOp::Le, 7),
            JavaSyntaxKind::Ge => (BinaryOp::Ge, 7),
            JavaSyntaxKind::LtLt => (BinaryOp::Shl, 8),
            JavaSyntaxKind::GtGt => (BinaryOp::Shr, 8),
            JavaSyntaxKind::GtGtGt => (BinaryOp::Ushr, 8),
            JavaSyntaxKind::Plus => (BinaryOp::Add, 9),
            JavaSyntaxKind::Minus => (BinaryOp::Sub, 9),
            JavaSyntaxKind::Star => (BinaryOp::Mul, 10),
            JavaSyntaxKind::Slash => (BinaryOp::Div, 10),
            JavaSyntaxKind::Percent => (BinaryOp::Rem, 10),
            _ => return None,
        };
        Some(op)
    }

    fn peek_assign_op(&self) -> Option<AssignOp> {
        let token = self.peek()?;
        let op = match token.kind {
            JavaSyntaxKind::Eq => AssignOp::Plain,
            JavaSyntaxKind::PlusEq => AssignOp::Add,
            JavaSyntaxKind::MinusEq => AssignOp::Sub,
            JavaSyntaxKind::StarEq => AssignOp::Mul,
            JavaSyntaxKind::SlashEq => AssignOp::Div,
            JavaSyntaxKind::PercentEq => AssignOp::Rem,
            JavaSyntaxKind::LtLtEq => AssignOp::Shl,
            JavaSyntaxKind::GtGtEq => AssignOp::Shr,
            JavaSyntaxKind::GtGtGtEq => AssignOp::Ushr,
            JavaSyntaxKind::AmpEq => AssignOp::And,
            JavaSyntaxKind::PipeEq => AssignOp::Or,
            JavaSyntaxKind::CaretEq => AssignOp::Xor,
            _ => return None,
        };
        Some(op)
    }

    fn parse_type_name(&mut self, mut sites: Option<&mut Vec<Ty>>) -> LowerResult<Ty> {
        self.skip_annotations();
        let line = self.peek().map(|t| t.line).unwrap_or(1);
        let mut segments = vec![self.expect_ident()?];
        let mut explicit_args = self.peek_kind() == Some(JavaSyntaxKind::Lt);
        let mut args = self.parse_type_arguments()?;
        let mut parts = vec![(segments.join("."), args.clone())];
        self.record_type_site(&segments, &args, &mut sites);
        let mut had_type_args = !args.is_empty();
        while self.peek_kind() == Some(JavaSyntaxKind::Dot) {
            let after_dot = self.skip_annotations_from(self.pos + 1);
            if !self
                .tokens
                .get(after_dot)
                .is_some_and(|token| token.kind == JavaSyntaxKind::Ident)
            {
                break;
            }
            self.pos = after_dot;
            let qualifier_name = segments.join(".");
            let qualifier_applied = explicit_args;
            segments.push(self.expect_ident()?);
            if had_type_args {
                let prefix_ty = self.body.resolve_type_name(&segments.join("."))?;
                if self
                    .body
                    .type_resolver
                    .catalog
                    .class_access_flags(&prefix_ty.internal_name())
                    & crate::classfile::ACC_STATIC
                    != 0
                {
                    return Err(LowerError::Semantic {
                        message: "cannot select a static class from a parameterized type"
                            .to_owned(),
                        line,
                        range: None,
                    });
                }
            }
            explicit_args = self.peek_kind() == Some(JavaSyntaxKind::Lt);
            let seg_args = self.parse_type_arguments()?;
            self.record_type_site(&segments, &seg_args, &mut sites);
            if let Ok(qualifier) = self.body.resolve_type_name(&qualifier_name) {
                let member = self.body.resolve_type_name(&segments.join("."))?;
                self.body.type_resolver.check_rare_member_type(&qualifier, qualifier_applied, &member, explicit_args, line)?;
            }
            had_type_args |= !seg_args.is_empty();
            parts.push((segments.join("."), seg_args.clone()));
            args = seg_args;
        }
        let base = self.body.resolve_type_name(&segments.join("."))?;
        if explicit_args {
            let count = self
                .body
                .type_resolver
                .catalog
                .class_type_parameters(&base.internal_name())
                .len();
            if count == 0 || (!args.is_empty() && args.len() != count) {
                return Err(LowerError::Semantic {
                    message: format!(
                        "wrong number of type arguments for {base}: expected {count}, found {}",
                        args.len()
                    ),
                    line,
                    range: None,
                });
            }
        }
        let mut resolved = None;
        for (name, arguments) in parts {
            // Leading segments can name packages. Once lookup reaches a
            // type, keep each nonstatic enclosing argument section intact.
            let Ok(base) = self.body.resolve_type_name(&name) else { continue; };
            let member = if arguments.is_empty() { base } else {
                Ty::Applied(Ustr::from(&base.internal_name()), arguments)
            };
            resolved = Some(if self.body.type_resolver.member_type_flags(&member)
                & crate::classfile::ACC_STATIC != 0 { member }
            else if let Some(outer) = resolved { Ty::enclosed(outer, member) }
            else { self.body.type_resolver.with_lexical_enclosing(member) });
        }
        resolved.ok_or(LowerError::MissingType)
    }

    fn record_type_site(&self, segments: &[String], arguments: &[Ty], sites: &mut Option<&mut Vec<Ty>>) {
        if let Some(sites) = sites.as_deref_mut()
            && let Ok(owner) = self.body.resolve_type_name(&segments.join("."))
        {
            sites.push(if arguments.is_empty() { owner }
                else { Ty::Applied(Ustr::from(&owner.internal_name()), arguments.to_vec()) });
        }
    }

    fn check_array_enclosing_types(&self, element: &Ty, sites: &[Ty], line: u16) -> LowerResult<()> {
        // Keep each segment's own type arguments separate: adding the owner's
        // arguments to the leaf would change its arity and descriptor model.
        if !element.is_reifiable() { return Ok(()); }
        let catalog = &self.body.type_resolver.catalog;
        let mut site = element.clone();
        let mut visited = HashSet::new();
        while visited.insert(site.internal_name()) {
            // A raw generic member erases its enclosing parameterization too.
            if matches!(&site, Ty::Class(owner) if !catalog.class_type_parameters(owner.as_str()).is_empty()) { break; }
            let Some(info) = catalog.inner_class(&site.internal_name()) else { break; };
            if info.access_flags & crate::classfile::ACC_STATIC != 0 { break; }
            let Some(outer) = info.outer_name else { break; };
            let view = |ty: &Ty| -> Option<Ty> {
                if ty.internal_name() == outer { return Some(ty.clone()); }
                match ty {
                    Ty::Applied(owner, arguments) => catalog.resolve_supertype_application(owner.as_str(), arguments, &outer),
                    Ty::Class(owner) => catalog.resolve_supertype_application(owner.as_str(), &[], &outer),
                    _ => None,
                }
            };
            let end = sites.iter().rposition(|candidate| candidate.internal_name() == site.internal_name()).unwrap_or(sites.len());
            let mut enclosing = sites[..end].iter().rev().find_map(view);
            if enclosing.is_none() {
                let mut lexical = self.body.type_resolver.current_class_name();
                while let Some(owner) = lexical {
                    enclosing = view(&catalog.symbolic_type(owner));
                    if enclosing.is_some() { break; }
                    lexical = owner.rsplit_once('$').map(|(outer, _)| outer);
                }
            }
            site = enclosing.unwrap_or_else(|| Ty::class(outer));
            if !site.is_reifiable() {
                return Err(LowerError::Semantic {message: "generic array creation".to_owned(),line,range: None});
            }
        }
        Ok(())
    }

    fn parse_type_arguments(&mut self) -> LowerResult<Vec<Ty>> {
        use JavaSyntaxKind::*;
        let mut args = Vec::new();
        if !self.eat(Lt) {
            return Ok(args);
        }
        while !self.eat(Gt) {
            self.skip_annotations();
            let ty = if self.eat(Question) {
                if self.eat(ExtendsKw) {
                    Ty::Wildcard(Some(Box::new(self.parse_type()?)))
                } else if self.eat(SuperKw) {
                    Ty::WildcardSuper(Box::new(self.parse_type()?))
                } else {
                    Ty::Wildcard(None)
                }
            } else {
                self.parse_type()?
            };
            args.push(ty);
            if !self.eat(Comma) {
                self.expect(Gt)?;
                break;
            }
        }
        Ok(args)
    }

    fn eat(&mut self, kind: JavaSyntaxKind) -> bool {
        if self.peek().is_some_and(|token| token.kind == kind) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: JavaSyntaxKind) -> LowerResult<()> {
        if self.eat(kind) {
            Ok(())
        } else {
            Err(self.unsupported_expression())
        }
    }

    fn expect_ident(&mut self) -> LowerResult<String> {
        let Some(token) = self.peek().cloned() else {
            return Err(self.unsupported_expression());
        };
        if token.kind != JavaSyntaxKind::Ident {
            return Err(self.unsupported_expression());
        }
        self.pos += 1;
        Ok(token.text)
    }
}

fn is_primitive_type_token(kind: JavaSyntaxKind) -> bool {
    matches!(
        kind,
        JavaSyntaxKind::BooleanKw
            | JavaSyntaxKind::ByteKw
            | JavaSyntaxKind::CharKw
            | JavaSyntaxKind::ShortKw
            | JavaSyntaxKind::IntKw
            | JavaSyntaxKind::LongKw
            | JavaSyntaxKind::FloatKw
            | JavaSyntaxKind::DoubleKw
    )
}

fn lambda_param(name: Ustr) -> LambdaParam {
    LambdaParam {
        is_final: false,
        name,
        ty: None,
        explicit_ty: false,
    }
}

fn unresolved_type_arguments(ty: &Ty, catalog: &crate::call_resolver::ClassCatalog, proper: &HashSet<crate::ty::TypeVariableId>) -> usize {
    match ty {
        Ty::DeferredInvocation(call) => call.pertinent_result.as_ref()
            .map(|result| unresolved_type_arguments(result, catalog, proper)).unwrap_or(1),
        // A caller declaration is already a proper type, even with an Object
        // upper bound; count only variables still open in this body.
        Ty::TypeVar(id, _) if ty.is_capture() || proper.contains(id) => 0,
        Ty::Class(owner) => catalog.class_type_parameters(owner.as_str()).len(),
        Ty::TypeVar(_, bounds) => {
            let bounds = bounds.iter().filter(|bound| **bound != Ty::object()).collect::<Vec<_>>();
            if bounds.is_empty() { 1 } else { bounds.into_iter().map(|bound| unresolved_type_arguments(bound, catalog, proper)).sum() }
        }
        Ty::Enclosed(outer, member) => unresolved_type_arguments(outer, catalog, proper) + unresolved_type_arguments(member, catalog, proper),
        Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().map(|argument| unresolved_type_arguments(argument, catalog, proper)).sum(),
        Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => unresolved_type_arguments(element, catalog, proper),
        _ => 0,
    }
}

impl BodyBuilder {
    pub(super) fn collect_lambda_captures(
        &self,
        lambda_body: &LambdaBody,
        params: &[LambdaParam],
        enclosing_locals: &HashMap<Ustr, Ty>,
    ) -> (Vec<CapturedField>, bool) {
        let _query = infer::InvocationArgumentQuery::enter();
        let mut bound_names: HashSet<Ustr> = params.iter().map(|p| p.name).collect();
        let mut captured_map: HashMap<Ustr, Ty> = HashMap::new();
        let mut captures_this = false;
        self.visit_lambda_body_captures(
            lambda_body,
            enclosing_locals,
            &mut bound_names,
            &mut captured_map,
            &mut captures_this,
        );
        let mut captured: Vec<CapturedField> = captured_map
            .into_iter()
            .map(|(name, ty)| CapturedField {
                source_name: None,
                name,
                ty,
                access_flags: 0,
            })
            .collect();
        captured.sort_by_key(|field| field.name.to_string());
        (captured, self.can_capture_this && captures_this)
    }

    fn visit_lambda_body_captures(
        &self,
        lambda_body: &LambdaBody,
        enclosing_locals: &HashMap<Ustr, Ty>,
        bound_names: &mut HashSet<Ustr>,
        captured: &mut HashMap<Ustr, Ty>,
        captures_this: &mut bool,
    ) {
        match lambda_body {
            LambdaBody::Expr(expr) => self.visit_expr_captures(
                *expr,
                enclosing_locals,
                bound_names,
                captured,
                captures_this,
            ),
            LambdaBody::Block(block) => {
                for stmt in &block.stmts {
                    self.visit_stmt_captures(
                        *stmt,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
            }
        }
    }

    fn visit_stmt_captures(
        &self,
        stmt_id: StmtId,
        enclosing_locals: &HashMap<Ustr, Ty>,
        bound_names: &mut HashSet<Ustr>,
        captured: &mut HashMap<Ustr, Ty>,
        captures_this: &mut bool,
    ) {
        match &self.body.stmts[stmt_id] {
            Stmt::LocalClass { captures, .. } => {
                for cap in captures {
                    let name = cap.source_name.unwrap_or(cap.name);
                    if !bound_names.contains(&name) {
                        if let Some(ty) = enclosing_locals.get(&name) {
                            captured.insert(name, ty.clone());
                        } else if self.is_instance_field_ident(name) {
                            *captures_this = true;
                        }
                    }
                }
            }
            Stmt::Expr(e) | Stmt::Throw(e) | Stmt::Yield(e) | Stmt::Return(Some(e)) => {
                self.visit_expr_captures(
                    *e,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Stmt::LocalVar(var) => {
                if let Some(init) = var.initializer {
                    self.visit_expr_captures(
                        init,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
                bound_names.insert(var.name);
            }
            Stmt::Block(block) => {
                for s in &block.stmts {
                    self.visit_stmt_captures(
                        *s,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.visit_expr_captures(
                    *condition,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                self.visit_stmt_captures(
                    *then_branch,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                if let Some(els) = else_branch {
                    self.visit_stmt_captures(
                        *els,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
            }
            Stmt::While { condition, body } | Stmt::Do { body, condition } => {
                self.visit_expr_captures(
                    *condition,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                self.visit_stmt_captures(
                    *body,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Stmt::For {
                init,
                condition,
                update,
                body,
            } => {
                if let Some(init) = init {
                    self.visit_stmt_captures(
                        *init,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
                if let Some(cond) = condition {
                    self.visit_expr_captures(
                        *cond,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
                for upd in update {
                    self.visit_expr_captures(
                        *upd,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
                self.visit_stmt_captures(
                    *body,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Stmt::ForEach {
                var_name,
                iterable,
                body,
                ..
            } => {
                self.visit_expr_captures(
                    *iterable,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                bound_names.insert(*var_name);
                self.visit_stmt_captures(
                    *body,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Stmt::Labeled { body, .. } => {
                self.visit_stmt_captures(
                    *body,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Stmt::Switch { selector, cases } => {
                self.visit_expr_captures(
                    *selector,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                for case in cases {
                    let stmts = match case {
                        SwitchCase::Case { pattern, body, .. } => {
                            self.visit_expr_captures(
                                *pattern,
                                enclosing_locals,
                                bound_names,
                                captured,
                                captures_this,
                            );
                            body
                        }
                        SwitchCase::Default { body, .. } => body,
                    };
                    for s in stmts {
                        self.visit_stmt_captures(
                            *s,
                            enclosing_locals,
                            bound_names,
                            captured,
                            captures_this,
                        );
                    }
                }
            }
            Stmt::Try(try_stmt) => {
                for res in &try_stmt.resources {
                    if let Some(init) = res.initializer {
                        self.visit_expr_captures(
                            init,
                            enclosing_locals,
                            bound_names,
                            captured,
                            captures_this,
                        );
                    }
                    bound_names.insert(res.name);
                }
                for s in &try_stmt.body.stmts {
                    self.visit_stmt_captures(
                        *s,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
                for catch in &try_stmt.catches {
                    bound_names.insert(catch.var_name);
                    for s in &catch.body.stmts {
                        self.visit_stmt_captures(
                            *s,
                            enclosing_locals,
                            bound_names,
                            captured,
                            captures_this,
                        );
                    }
                }
                if let Some(finally) = &try_stmt.finally {
                    for s in &finally.stmts {
                        self.visit_stmt_captures(
                            *s,
                            enclosing_locals,
                            bound_names,
                            captured,
                            captures_this,
                        );
                    }
                }
            }
            Stmt::Synchronized(expr, block) => {
                self.visit_expr_captures(
                    *expr,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                for s in &block.stmts {
                    self.visit_stmt_captures(
                        *s,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
            }
            Stmt::Assert { condition, message } => {
                self.visit_expr_captures(
                    *condition,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                if let Some(msg) = message {
                    self.visit_expr_captures(
                        *msg,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
            }
            Stmt::Return(None) | Stmt::Empty | Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }

    fn visit_expr_captures(
        &self,
        expr_id: ExprId,
        enclosing_locals: &HashMap<Ustr, Ty>,
        bound_names: &mut HashSet<Ustr>,
        captured: &mut HashMap<Ustr, Ty>,
        captures_this: &mut bool,
    ) {
        match &self.body.exprs[expr_id] {
            Expr::Ident(name) => {
                if !bound_names.contains(name) {
                    if let Some(ty) = enclosing_locals.get(name) {
                        captured.insert(*name, ty.clone());
                    } else if self.is_instance_field_ident(*name) {
                        let outer = self
                            .type_resolver
                            .current_class_name()
                            .filter(|owner| {
                                self.type_resolver
                                    .catalog
                                    .resolve_field(&Ty::class(owner), name.as_str())
                                    .is_none()
                            })
                            .and_then(|owner| {
                                self.type_resolver
                                    .catalog
                                    .enclosing_field(owner, name.as_str())
                            });
                        if let Some(field) = outer {
                            self.capture_enclosing_instance(
                                &Ty::class(&field.owner),
                                enclosing_locals,
                                captured,
                                captures_this,
                            );
                        } else {
                            *captures_this = true;
                        }
                    }
                }
            }
            Expr::EnclosingThis(ty) | Expr::QualifiedThis(ty) | Expr::QualifiedSuper { owner: ty, .. } => {
                self.capture_enclosing_instance(ty, enclosing_locals, captured, captures_this)
            }
            Expr::This | Expr::Super => {
                *captures_this = true;
            }
            Expr::FieldAccess { target, .. } => {
                self.visit_expr_captures(
                    *target,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Expr::MethodCall {
                target,
                method,
                args,
            } => {
                if let Some(target) = target {
                    self.visit_expr_captures(
                        *target,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                } else if !self.is_static_method_ident(*method, args) {
                    let check_enclosing = self.type_resolver.current_class_name().is_some_and(|owner| {
                        !self.type_resolver.catalog.has_method_named(owner, method.as_str())
                            && (self.type_resolver.catalog.enclosing_instance(owner).is_some()
                                || owner.contains('$'))
                    });
                    if check_enclosing {
                        let types = args.iter().map(|id| self.expr_ty(*id)).collect::<Vec<_>>();
                        let outer = self
                            .type_resolver
                            .current_class_name()
                            .and_then(|owner| {
                                self.type_resolver.catalog.enclosing_method(
                                    owner,
                                    method.as_str(),
                                    &types,
                                )
                            });
                        if let Some(method) = outer {
                            self.capture_enclosing_instance(
                                &Ty::class(&method.owner),
                                enclosing_locals,
                                captured,
                                captures_this,
                            );
                        } else {
                            *captures_this = true;
                        }
                    } else {
                        *captures_this = true;
                    }
                }
                for arg in args {
                    self.visit_expr_captures(
                        *arg,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
            }
            Expr::ConstructorCall {
                args,
                enclosing_instance,
                ..
            } => {
                *captures_this = true;
                for arg in enclosing_instance.iter().chain(args) {
                    self.visit_expr_captures(
                        *arg,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
            }
            Expr::NewObject {
                args, anonymous, ..
            } => {
                for arg in args {
                    self.visit_expr_captures(
                        *arg,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
                if let Some(info) = anonymous {
                    if let Some(expr) = info.super_enclosing_instance {
                        self.visit_expr_captures(expr, enclosing_locals, bound_names, captured, captures_this);
                    }
                    if let Some(expr) = info.enclosing_instance {
                        self.visit_expr_captures(
                            expr,
                            enclosing_locals,
                            bound_names,
                            captured,
                            captures_this,
                        );
                    } else if info.captures_enclosing_this {
                        *captures_this = true;
                    }
                    for cap in &info.captured_locals {
                        let name = cap.source_name.unwrap_or(cap.name);
                        if !bound_names.contains(&name)
                            && let Some(ty) = enclosing_locals.get(&name)
                        {
                            captured.insert(name, ty.clone());
                        } else if !bound_names.contains(&name) && self.is_instance_field_ident(name)
                        {
                            *captures_this = true;
                        }
                    }
                }
            }
            Expr::NewArray {
                dimensions,
                initializer,
                ..
            } => {
                for dim in dimensions.iter().flatten() {
                    self.visit_expr_captures(
                        *dim,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
                if let Some(init) = initializer {
                    for elem in &init.elements {
                        self.visit_expr_captures(
                            *elem,
                            enclosing_locals,
                            bound_names,
                            captured,
                            captures_this,
                        );
                    }
                }
            }
            Expr::ArrayAccess { array, index } => {
                self.visit_expr_captures(
                    *array,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                self.visit_expr_captures(
                    *index,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Expr::Unary { operand, .. }
            | Expr::PostInc(operand)
            | Expr::PostDec(operand)
            | Expr::Parens(operand)
            | Expr::Cast { expr: operand, .. } => {
                self.visit_expr_captures(
                    *operand,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Expr::Instanceof { expr, binding, record, .. } => {
                self.visit_expr_captures(
                    *expr,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                if let Some(name) = binding { bound_names.insert(*name); }
                if let Some(record) = record {
                    for component in &record.components { self.visit_expr_captures(component.pattern, enclosing_locals, bound_names, captured, captures_this); }
                }
            }
            Expr::Binary { left, right, .. }
            | Expr::Assign {
                target: left,
                value: right,
                ..
            } => {
                self.visit_expr_captures(
                    *left,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                self.visit_expr_captures(
                    *right,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Expr::Ternary {
                condition,
                then_expr,
                else_expr,
            } => {
                self.visit_expr_captures(
                    *condition,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                self.visit_expr_captures(
                    *then_expr,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                self.visit_expr_captures(
                    *else_expr,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            Expr::Switch {
                selector, cases, ..
            } => {
                self.visit_expr_captures(
                    *selector,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
                for case in cases {
                    let stmts = match case {
                        SwitchCase::Case { pattern, body, .. } => {
                            self.visit_expr_captures(
                                *pattern,
                                enclosing_locals,
                                bound_names,
                                captured,
                                captures_this,
                            );
                            body
                        }
                        SwitchCase::Default { body, .. } => body,
                    };
                    for s in stmts {
                        self.visit_stmt_captures(
                            *s,
                            enclosing_locals,
                            bound_names,
                            captured,
                            captures_this,
                        );
                    }
                }
            }
            Expr::Lambda {
                params,
                body: inner_body,
                reference,
                ..
            } => {
                if let Some(LambdaReference::BoundMethod { receiver, .. }) = reference {
                    self.visit_expr_captures(
                        *receiver,
                        enclosing_locals,
                        bound_names,
                        captured,
                        captures_this,
                    );
                }
                let mut inner_bound = bound_names.clone();
                inner_bound.extend(params.iter().map(|p| p.name));
                self.visit_lambda_body_captures(
                    inner_body,
                    enclosing_locals,
                    &mut inner_bound,
                    captured,
                    captures_this,
                );
            }
            Expr::MethodRef { target, .. } => {
                self.visit_expr_captures(
                    *target,
                    enclosing_locals,
                    bound_names,
                    captured,
                    captures_this,
                );
            }
            _ => {}
        }
    }

    fn capture_enclosing_instance(
        &self,
        ty: &Ty,
        locals: &HashMap<Ustr, Ty>,
        captured: &mut HashMap<Ustr, Ty>,
        captures_this: &mut bool,
    ) {
        let name = Ustr::from("this$0");
        if ty.erasure() != self.type_resolver.current_class_ty().erasure()
            && let Some(outer) = locals.get(&name).cloned().or_else(|| self.local_ty(name))
        {
            captured.insert(name, outer);
        } else {
            *captures_this = true;
        }
    }

    fn is_instance_field_ident(&self, name: Ustr) -> bool {
        if let Some(owner) = self.type_resolver.current_class_name()
            && self
                .type_resolver
                .resolve_static_field(owner, name.as_str())
                .is_some()
        {
            return false;
        }
        if self.enclosing_static_owner.is_some_and(|owner| {
            self.type_resolver
                .catalog
                .resolve_lexical_static_field(owner.as_str(), name.as_str())
                .is_some()
        }) {
            return false;
        }
        self.field_ty(name).is_some()
            || self
                .type_resolver
                .catalog
                .resolve_field(&self.type_resolver.current_class_ty(), name.as_str())
                .is_some_and(|field| field.access_flags & crate::classfile::ACC_STATIC == 0)
    }

    fn is_static_method_ident(&self, name: Ustr, args: &[ExprId]) -> bool {
        let owner = self.type_resolver.current_class_ty();
        let declarations = self
            .type_resolver
            .catalog
            .lookup_method_declarations(&owner.internal_name(), name.as_str());
        if !declarations.is_empty()
            && declarations
                .iter()
                .all(|method| method.access_flags & crate::classfile::ACC_STATIC == 0)
        {
            return false;
        }
        let arg_types = args.iter().map(|arg| self.invocation_arg_ty(*arg)).collect::<Vec<_>>();
        match self.type_resolver.catalog.lookup_unqualified_method(&owner, name.as_str(), &arg_types) {
            Ok(Some(method)) => return method.access_flags & crate::classfile::ACC_STATIC != 0,
            Err(()) => {
                return !declarations.is_empty()
                    && declarations.iter().all(|method| method.access_flags & crate::classfile::ACC_STATIC != 0);
            }
            Ok(None) => {}
        }
        self.type_resolver.current_class_name().and_then(|owner| {
            self.type_resolver.catalog.enclosing_method(owner, name.as_str(), &arg_types)
        }).is_some_and(|method| method.access_flags & crate::classfile::ACC_STATIC != 0)
    }

}

fn dedup_lambda_targets(targets: Vec<(ExprId, Ty)>) -> Vec<(ExprId, Ty)> {
    let mut seen = HashSet::new();
    let mut result = Vec::with_capacity(targets.len());
    for pair in targets {
        if seen.insert(pair.clone()) {
            result.push(pair);
        }
    }
    result
}
