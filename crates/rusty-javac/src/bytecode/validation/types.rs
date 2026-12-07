//! Assignment and operator checks before bytecode coercion (JLS 5, 15).
//! Generic argument compatibility and definite assignment are separate checks.
use super::{MethodScope, ValidateResult, Validator};
use crate::bytecode::error::BytecodeError;
use crate::classfile::{ACC_FINAL, ACC_INTERFACE};
use crate::hir::{
    constant::{self, ConstantValue},
    *,
};
use crate::ty::{
    Ty,
    check::{boxing_type, is_assignable, numeric_promotion, unboxing_type},
};

fn invalid(scope: &MethodScope, message: impl Into<String>) -> BytecodeError {
    BytecodeError::at_line(message, scope.line).with_code("B0106")
}

fn primitive(ty: &Ty) -> Ty {
    unboxing_type(&ty.erasure()).unwrap_or_else(|| ty.erasure())
}

fn is_poly_method_call(body: &Body, mut expr: ExprId) -> bool {
    loop {
        match &body.exprs[expr] {
            Expr::MethodCall { .. } | Expr::Lambda { .. } => return true,
            Expr::Parens(inner) => expr = *inner,
            Expr::Ternary {
                then_expr,
                else_expr,
                ..
            } => {
                return is_poly_method_call(body, *then_expr)
                    || is_poly_method_call(body, *else_expr);
            }
            _ => return false,
        }
    }
}

impl Validator {
    pub(super) fn check_call_argument(
        &self,
        body: &Body,
        scope: &MethodScope,
        value: ExprId,
        expected: &Ty,
    ) -> ValidateResult<()> {
        let actual = self.expr_ty(body, scope, value);
        if self.catalog.impossible_intersection(expected) {
            return Err(invalid(
                scope,
                format!("incompatible inferred intersection type: {expected}"),
            ));
        }
        if actual == Ty::Null {
            return self.check_assignment(body, scope, value, expected);
        }
        if actual != *expected && actual.is_capture()
            && matches!(expected.member_type(), Ty::Applied(..)) {
            let argument = crate::hir::infer::invocation_argument_ty(
                &super::ValidationTypeEnv { validator: self, scope }, body, value);
            if let Some(view) = self.catalog.invocation_capture_view(&argument) {
                // Resolve.MethodResultInfo checks this captured upper view,
                // with fresh variables per argument, instead of re-inferring
                // a proper caller variable in the original assignment type.
                return if self.assignment_allowed(&view, expected)
                    && self.catalog.generic_arguments_assignable(&view, expected, false) {
                    Ok(())
                } else { Err(invalid(scope, format!("incompatible types: cannot assign {actual} to {expected}"))) };
            }
        }
        match expected {
            Ty::Wildcard(_) => Err(invalid(
                scope,
                format!("incompatible types: cannot assign {actual} to captured {expected}"),
            )),
            Ty::WildcardSuper(lower) => self.check_assignment(body, scope, value, lower),
            Ty::Intersection(parts) => {
                for part in parts {
                    self.check_call_argument(body, scope, value, part)?;
                }
                Ok(())
            }
            _ => self.check_assignment(body, scope, value, expected),
        }
    }

    pub(super) fn constant(
        &self,
        body: &Body,
        scope: &MethodScope,
        expr: ExprId,
    ) -> Option<ConstantValue> {
        constant::evaluate(body, expr, &mut |owner, name| {
            if owner.is_none() && scope.locals.contains_key(&ustr::Ustr::from(name)) {
                return scope.constants.get(&ustr::Ustr::from(name)).cloned();
            }
            match owner {
                Some(owner) => self.catalog.constant_value(owner, name),
                None => self
                    .catalog
                    .constant_in_scope(self.class_name.as_str(), name),
            }
        })
    }

    fn assignment_uses_inference(&self, body: &Body, scope: &MethodScope, value: ExprId) -> bool {
        fn mentions(ty: &Ty, variables: &[crate::ty::TypeVariableId]) -> bool {
            match ty {
                Ty::TypeVar(name, _) => variables.contains(name),
                Ty::Applied(_, arguments) | Ty::Intersection(arguments) => {
                    arguments.iter().any(|ty| mentions(ty, variables))
                }
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => {
                    mentions(ty, variables)
                }
                _ => false,
            }
        }
        match &body.exprs[value] {
            Expr::Parens(inner) => self.assignment_uses_inference(body, scope, *inner),
            Expr::Ternary {
                then_expr,
                else_expr,
                ..
            } => {
                self.assignment_uses_inference(body, scope, *then_expr)
                    || self.assignment_uses_inference(body, scope, *else_expr)
            }
            Expr::MethodCall {
                target,
                method,
                args,
            } if !body.explicit_type_arguments.contains_key(&value) => {
                let Ok(reference) = self.validate_method_call(body, scope, *target, *method, args)
                else {
                    return false;
                };
                let receiver = target.map(|target| self.expr_ty(body, scope, target))
                    .unwrap_or_else(|| self.catalog.symbolic_type(self.class_name.as_str()));
                if self.catalog.raw_instance_invocation(&receiver, &reference) { return false; }
                let Some(raw) = self
                    .catalog
                    .methods_on_owner(&reference.owner, &reference.name)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|method| method.descriptor == reference.descriptor)
                else {
                    return false;
                };
                let variables = self.catalog.method_type_param_names(&raw);
                if mentions(&raw.return_ty, &variables) {
                    return true;
                }
                // A generic receiver can leave a getter's result pending, as
                // in glb(first, second).get(). Preserve that inference path.
                let variables = self
                    .catalog
                    .class_type_parameters(&reference.owner)
                    .into_iter()
                    .map(|parameter| parameter.id)
                    .collect::<Vec<_>>();
                mentions(&raw.return_ty, &variables)
                    && target
                        .is_some_and(|target| self.assignment_uses_inference(body, scope, target))
            }
            _ => false,
        }
    }

    fn ternary_numeric_narrowing_ty(&self, body: &Body, scope: &MethodScope, expr: ExprId) -> Option<Ty> {
        let mut cur = expr;
        while let Expr::Parens(inner) = body.exprs[cur] {
            cur = inner;
        }
        let Expr::Ternary { then_expr, else_expr, .. } = body.exprs[cur] else {
            return None;
        };
        let branch_narrow_ty = |branch: ExprId| -> Ty {
            if let Some(narrow) = self.ternary_numeric_narrowing_ty(body, scope, branch) {
                narrow
            } else {
                let ty = self.expr_ty(body, scope, branch);
                unboxing_type(&ty).unwrap_or(ty)
            }
        };
        let const_int_fits = |branch: ExprId, target: &Ty| -> bool {
            if self.expr_ty(body, scope, branch) != Ty::Int {
                return false;
            }
            matches!(self.constant(body, scope, branch), Some(ConstantValue::Int(v)) if match target {
                Ty::Byte => i8::try_from(v).is_ok(),
                Ty::Short => i16::try_from(v).is_ok(),
                Ty::Char => u16::try_from(v).is_ok(),
                _ => false,
            })
        };
        let then_ty = branch_narrow_ty(then_expr);
        let else_ty = branch_narrow_ty(else_expr);
        if matches!(then_ty, Ty::Byte | Ty::Short | Ty::Char) && const_int_fits(else_expr, &then_ty) {
            Some(then_ty)
        } else if matches!(else_ty, Ty::Byte | Ty::Short | Ty::Char) && const_int_fits(then_expr, &else_ty) {
            Some(else_ty)
        } else {
            None
        }
    }

    pub(super) fn check_assignment(
        &self,
        body: &Body,
        scope: &MethodScope,
        value: ExprId,
        expected: &Ty,
    ) -> ValidateResult<()> {
        let mut operand = value;
        while let Expr::Parens(inner) = body.exprs[operand] { operand = inner; }
        if let Expr::Ternary { condition, then_expr, else_expr } = body.exprs[operand]
            && matches!(crate::hir::infer::invocation_argument_ty(
                &super::ValidationTypeEnv { validator: self, scope }, body, operand), Ty::Conditional(..))
        {
            // A reference conditional in assignment context supplies its target
            // independently to both operands. Its standalone LUB can contain
            // captures that are not the result of either contextual invocation.
            let mut then_scope = scope.clone();
            super::introduce_pattern_bindings(body, condition, true, &mut then_scope);
            self.check_assignment(body, &then_scope, then_expr, expected)?;
            let mut else_scope = scope.clone();
            super::introduce_pattern_bindings(body, condition, false, &mut else_scope);
            self.check_assignment(body, &else_scope, else_expr, expected)?;
            scope.expr_types.borrow_mut().insert(operand, expected.clone());
            scope.expr_types.borrow_mut().insert(value, expected.clone());
            return Ok(());
        }
        if matches!(unboxing_type(&expected.erasure()).as_ref().unwrap_or(expected), Ty::Byte | Ty::Short | Ty::Char)
            && let Some(narrow) = self.ternary_numeric_narrowing_ty(body, scope, operand)
            && self.assignment_allowed(&narrow, expected)
        {
            return Ok(());
        }
        self.remember_diamond_target(body, scope, value, expected);
        self.check_implicit_result_cast_access(body, scope, value, expected)?;
        let actual = self.expr_ty(body, scope, value);
        let rigid_context = matches!(expected, Ty::TypeVar(name, _) if scope.declared_type_variables.contains(name))
            && !expected.is_capture() && !self.catalog.is_rigid_reference_assignable(&actual, expected);
        if rigid_context && !self.assignment_uses_inference(body, scope, value) {
            return Err(invalid(scope,
                format!("incompatible types: cannot assign {actual} to {expected}")));
        }
        // Matching erasures cannot settle a pending invocation's source variable.
        let pending_rigid_result = rigid_context;
        // Boxing precedes widening to a parameterized reference. Preserve the
        // wrapper's generic supertypes (e.g. Integer -> Comparable<Integer>)
        // instead of treating the primitive as an unchecked raw reference.
        let boxed_actual = if expected.erasure().is_primitive() { None } else { boxing_type(&actual) };
        fn contains_proper(ty: &Ty, proper: &std::collections::HashSet<crate::ty::TypeVariableId>) -> bool {
            match ty {
                Ty::DeferredInvocation(call) => call.pertinent_result.as_ref().is_some_and(|result| contains_proper(result, proper)),
                Ty::TypeVar(id, bounds) => proper.contains(id) || bounds.iter().any(|bound| contains_proper(bound, proper)),
                Ty::Enclosed(outer, member) => contains_proper(outer, proper) || contains_proper(member, proper),
                Ty::Applied(_, arguments) | Ty::Intersection(arguments) => arguments.iter().any(|argument| contains_proper(argument, proper)),
                Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => contains_proper(element, proper),
                Ty::Conditional(standalone, branches) => contains_proper(standalone, proper) || branches.iter().any(|branch| contains_proper(branch, proper)),
                _ => false,
            }
        }
        // A poly expression can already have a fixed caller variable in its
        // result. Re-inferencing that identity would accept Set<X> as Set<String>.
        let proper_result = !scope.declared_type_variables.is_empty()
            && contains_proper(&actual, &scope.declared_type_variables);
        let proper_target = !scope.declared_type_variables.is_empty()
            && contains_proper(expected, &scope.declared_type_variables);
        if !pending_rigid_result && self.assignment_allowed(&actual, expected)
            && self.catalog.generic_arguments_assignable(
                boxed_actual.as_ref().unwrap_or(&actual),
                expected,
                is_poly_method_call(body, value) && !proper_result && !proper_target,
            )
        {
            return Ok(());
        }
        let mut call = value;
        while let Expr::Parens(inner) = body.exprs[call] { call = inner; }
        if !body.explicit_type_arguments.contains_key(&call)
            && let Expr::MethodCall { target, method, args } = &body.exprs[call]
            && let Ok(reference) = self.validate_method_call(body, scope, *target, *method, args) {
            let receiver = target.map(|target| self.expr_ty(body, scope, target))
                .unwrap_or_else(|| self.catalog.symbolic_type(self.class_name.as_str()));
            let arguments = args.iter().map(|argument| crate::hir::infer::target_argument_ty(
                &super::ValidationTypeEnv { validator: self, scope }, body, *argument)).collect::<Vec<_>>();
            let target = boxing_type(expected).unwrap_or_else(|| expected.clone());
            if let Some(result) = self.catalog.method_return_for_target_with_scope(&reference, &receiver, &arguments, &target, Some(&actual), &scope.declared_type_variables) {
                if args.is_empty() && matches!(reference.return_ty, Ty::TypeVar(..)) {
                    let mut contextual = reference.clone();
                    contextual.return_ty = result.clone();
                    self.check_method_throws(scope, &contextual, Some(&receiver), &arguments)?;
                }
                scope.expr_types.borrow_mut().insert(call, result.clone());
                scope.expr_types.borrow_mut().insert(value, result);
                return Ok(());
            }
            // A failed target constraint cannot fall back to the variable's Object bound.
            if matches!(&actual, Ty::TypeVar(name, _) if self.catalog.method_type_param_names(&reference).contains(name)) {
                return Err(invalid(scope,
                    format!("incompatible types: cannot infer {actual} as {expected}")));
            }
        }
        if let Ty::TypeVar(name, bounds) = &actual
            && !actual.is_capture() && !proper_result && !proper_target
            && !scope.declared_type_variables.contains(name)
            && is_poly_method_call(body, value)
            && *expected != Ty::Void
            && (bounds.is_empty()
                || (!expected.is_primitive()
                    && bounds.iter().all(|b| {
                        let erased = b.erasure();
                        erased == Ty::object()
                            || self.catalog.is_reference_assignable(expected, &erased)
                    })))
        {
            return Ok(());
        }
        let target = unboxing_type(&expected.erasure()).unwrap_or_else(|| expected.erasure());
        if matches!(actual, Ty::Byte | Ty::Short | Ty::Char | Ty::Int)
            && matches!(target, Ty::Byte | Ty::Short | Ty::Char)
        {
            let number = match self.constant(body, scope, value) {
                Some(ConstantValue::Int(v)) => Some(v),
                Some(ConstantValue::Char(v)) => Some(v as i32),
                _ => None,
            };
            if number.is_some_and(|v| match target {
                Ty::Byte => i8::try_from(v).is_ok(),
                Ty::Short => i16::try_from(v).is_ok(),
                Ty::Char => u16::try_from(v).is_ok(),
                _ => false,
            }) {
                return Ok(());
            }
        }
        Err(invalid(
            scope,
            format!("incompatible types: cannot assign {actual} to {expected}"),
        ))
    }

    fn check_implicit_result_cast_access(
        &self, body: &Body, scope: &MethodScope, value: ExprId, expected: &Ty,
    ) -> ValidateResult<()> {
        let cast_target = expected.erasure();
        // Array casts resolve the public array symbol; javac permits an
        // implicit cast to P[] even when the component class P is private.
        if !matches!(cast_target, Ty::Class(_))
            || self.catalog.type_accessible_from(&cast_target, self.class_name.as_str()) { return Ok(()); }
        match &body.exprs[value] {
            Expr::Parens(inner) => self.check_implicit_result_cast_access(body, scope, *inner, expected),
            Expr::Ternary {then_expr,else_expr,..} => {
                self.check_implicit_result_cast_access(body, scope, *then_expr, expected)?;
                self.check_implicit_result_cast_access(body, scope, *else_expr, expected)
            }
            Expr::MethodCall {target,method,args} => {
                let reference = self.validate_method_call(body, scope, *target, *method, args)?;
                let Some(raw) = crate::ty::descriptor::method_descriptor_to_sig(&reference.name, &reference.descriptor)
                    else { return Ok(()); };
                let actual = self.expr_ty(body, scope, value);
                let pending = matches!(&actual, Ty::TypeVar(_, bounds) if bounds.iter().all(|bound|
                    *bound == Ty::object() || self.catalog.is_reference_assignable(&cast_target, bound)));
                if !self.assignment_allowed(&actual, expected) && !pending { return Ok(()); }
                // A direct getter returning the private type already has its
                // exact JVM descriptor. Only a required generic narrowing
                // introduces a new access to that type through CHECKCAST.
                if (actual.erasure() != raw.return_type.erasure() || pending)
                    && !self.catalog.is_reference_assignable(&raw.return_type.erasure(), &cast_target)
                {
                    return Err(invalid(scope, format!("type required by an implicit cast is not accessible: {expected}")));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn assignment_allowed(&self, actual: &Ty, expected: &Ty) -> bool {
        if *actual == Ty::Void || *expected == Ty::Void {
            return false;
        }
        if actual == expected {
            return true;
        }
        if let Ty::Functional(shape) = actual {
            return self
                .catalog
                .functional_method_for_type(expected)
                .is_some_and(|method| method.params.len() == shape.arity);
        }
        if matches!(actual, Ty::MethodReference(..)) {
            return self.catalog.functional_method_for_type(expected).is_some();
        }
        if matches!(actual, Ty::Null) {
            return !expected.erasure().is_primitive();
        }
        if let Ty::Wildcard(Some(bound)) = actual {
            return self.assignment_allowed(bound, expected);
        }
        if let Ty::Intersection(parts) = expected {
            return parts
                .iter()
                .all(|part| self.assignment_allowed(actual, part));
        }
        if let Ty::Intersection(parts) = actual {
            return parts
                .iter()
                .any(|part| self.assignment_allowed(part, expected));
        }
        is_assignable(actual, expected)
            || self.catalog.is_reference_assignable(actual, expected)
            || boxing_type(actual)
                .is_some_and(|boxed| self.catalog.is_reference_assignable(&boxed, expected))
            || unboxing_type(&actual.erasure())
                .is_some_and(|unboxed| is_assignable(&unboxed, expected))
    }

    pub(super) fn check_boolean(
        &self,
        body: &Body,
        scope: &MethodScope,
        expr: ExprId,
    ) -> ValidateResult<()> {
        let ty = self.expr_ty(body, scope, expr);
        if primitive(&ty) == Ty::Boolean {
            return Ok(());
        }
        Err(invalid(
            scope,
            format!("boolean expression required, found {ty}"),
        ))
    }

    pub(super) fn check_index(
        &self,
        body: &Body,
        scope: &MethodScope,
        expr: ExprId,
    ) -> ValidateResult<()> {
        let ty = self.expr_ty(body, scope, expr);
        if matches!(primitive(&ty), Ty::Byte | Ty::Short | Ty::Char | Ty::Int) {
            return Ok(());
        }
        Err(invalid(
            scope,
            format!("array index or dimension must be convertible to int, found {ty}"),
        ))
    }

    pub(super) fn check_variable(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        expr: ExprId,
        allow_final_init: bool,
    ) -> ValidateResult<()> {
        if let Some(name) = body.constant_read_sources.get(&expr) {
            return Err(invalid(scope, format!("cannot assign a value to final variable {name}")));
        }
        match &body.exprs[expr] {
            Expr::Ident(name) => {
                if scope.final_pattern_locals.contains(name) {
                    return Err(invalid(scope, format!("cannot assign a value to final variable {name}")));
                }
                if !scope.locals.contains_key(name) && self.captured_fields.contains_key(name) {
                    return Err(invalid(
                        scope,
                        format!("cannot assign a value to captured variable {name}"),
                    ));
                }
                if !scope.locals.contains_key(name)
                    && let Some(field) = self.catalog.resolve_field(&Ty::Class(self.class_name), name.as_str())
                    && field.access_flags & ACC_FINAL != 0
                    && !(scope.in_init && field.owner == self.class_name.as_str()
                        && scope.is_static == (field.access_flags & crate::classfile::ACC_STATIC != 0))
                {
                    return Err(invalid(
                        scope,
                        format!("cannot assign a value to final variable {name}"),
                    ));
                }
                if scope.final_locals.contains(name) {
                    scope.initialized_finals.insert(*name);
                }
                if allow_final_init {
                    scope.uninit_switch_vars.remove(name);
                    scope.uninitialized_locals.remove(name);
                }
                Ok(())
            }
            Expr::FieldAccess { target, field } => {
                let owner_ty = self.expr_ty(body, scope, *target);
                if let Some(f) = self.catalog.resolve_field_from(&owner_ty, field.as_str(), self.class_name.as_str())
                    && f.access_flags & ACC_FINAL != 0 {
                    let mut base = *target;
                    while let Expr::Parens(inner) = body.exprs[base] { base = inner; }
                    let allowed = scope.in_init && matches!(body.exprs[base], Expr::This)
                        && f.owner == self.class_name.as_str()
                        && scope.is_static == (f.access_flags & crate::classfile::ACC_STATIC != 0);
                    if !allowed {
                        return Err(invalid(
                            scope,
                            format!("cannot assign a value to final variable {field}"),
                        ));
                    }
                }
                Ok(())
            }
            Expr::ArrayAccess { .. } => Ok(()),
            Expr::Parens(inner) => self.check_variable(body, scope, *inner, allow_final_init),
            _ => Err(invalid(
                scope,
                "assignment or increment requires a variable",
            )),
        }
    }

    pub(super) fn check_unary(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        op: &UnaryOp,
        operand: ExprId,
    ) -> ValidateResult<()> {
        let ty = self.expr_ty(body, scope, operand);
        let unboxed = primitive(&ty);
        let valid = match op {
            UnaryOp::Not => unboxed == Ty::Boolean,
            UnaryOp::Neg => unboxed.is_numeric(),
            UnaryOp::BitNot => unboxed.is_integral(),
            UnaryOp::PreInc | UnaryOp::PreDec => {
                self.check_variable(body, scope, operand, false)?;
                unboxed.is_numeric()
            }
        };
        if valid {
            return Ok(());
        }
        Err(invalid(
            scope,
            format!("invalid operand type {ty} for unary {op:?}"),
        ))
    }

    pub(super) fn check_binary(
        &self,
        body: &Body,
        scope: &MethodScope,
        op: &BinaryOp,
        left: ExprId,
        right: ExprId,
    ) -> ValidateResult<()> {
        let l = self.expr_ty(body, scope, left);
        let r = self.expr_ty(body, scope, right);
        let lp = primitive(&l);
        let rp = primitive(&r);
        let valid = match op {
            BinaryOp::Add if l.is_string() || r.is_string() => l != Ty::Void && r != Ty::Void,
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Rem
            | BinaryOp::Lt
            | BinaryOp::Gt
            | BinaryOp::Le
            | BinaryOp::Ge => numeric_promotion(&l, &r).is_some(),
            BinaryOp::Shl | BinaryOp::Shr | BinaryOp::Ushr => lp.is_integral() && rp.is_integral(),
            BinaryOp::And | BinaryOp::Or | BinaryOp::Xor => {
                (lp.is_integral() && rp.is_integral()) || (lp == Ty::Boolean && rp == Ty::Boolean)
            }
            BinaryOp::AndAnd | BinaryOp::OrOr => lp == Ty::Boolean && rp == Ty::Boolean,
            BinaryOp::Eq | BinaryOp::Ne => {
                if l.is_primitive() || r.is_primitive() {
                    numeric_promotion(&l, &r).is_some() || (lp == Ty::Boolean && rp == Ty::Boolean)
                } else {
                    self.cast_allowed(&l, &r) || self.cast_allowed(&r, &l)
                }
            }
        };
        if valid {
            return Ok(());
        }
        Err(invalid(
            scope,
            format!("invalid operand types {l} and {r} for {op:?}"),
        ))
    }

    pub(super) fn check_compound(
        &self,
        body: &Body,
        scope: &mut MethodScope,
        op: &AssignOp,
        target: ExprId,
        value: ExprId,
    ) -> ValidateResult<()> {
        self.check_variable(body, scope, target, *op == AssignOp::Plain)?;
        let binary = match op {
            AssignOp::Plain => {
                return self.check_assignment(
                    body,
                    scope,
                    value,
                    &self.variable_ty(body, scope, target),
                );
            }
            AssignOp::Add => BinaryOp::Add,
            AssignOp::Sub => BinaryOp::Sub,
            AssignOp::Mul => BinaryOp::Mul,
            AssignOp::Div => BinaryOp::Div,
            AssignOp::Rem => BinaryOp::Rem,
            AssignOp::Shl => BinaryOp::Shl,
            AssignOp::Shr => BinaryOp::Shr,
            AssignOp::Ushr => BinaryOp::Ushr,
            AssignOp::And => BinaryOp::And,
            AssignOp::Or => BinaryOp::Or,
            AssignOp::Xor => BinaryOp::Xor,
        };
        let l = self.expr_ty(body, scope, target);
        let r = self.expr_ty(body, scope, value);
        // Compound assignment casts the binary result back to the left type.
        // String concatenation also allows Object/CharSequence += String.
        if *op == AssignOp::Add && (l.is_string() || r.is_string())
            && !self.cast_allowed(&Ty::string(), &l) {
            return Err(invalid(
                scope,
                format!("incompatible types in compound assignment: {l} and {r}"),
            ));
        }
        self.check_binary(body, scope, &binary, target, value)
    }

    pub(super) fn check_cast(
        &self,
        body: &Body,
        scope: &MethodScope,
        expr: ExprId,
        to: &Ty,
    ) -> ValidateResult<()> {
        let from = self.expr_ty(body, scope, expr);
        if self.cast_allowed(&from, to) {
            return Ok(());
        }
        Err(invalid(
            scope,
            format!("inconvertible types: cannot cast {from} to {to}"),
        ))
    }

    fn cast_allowed(&self, raw_from: &Ty, raw_to: &Ty) -> bool {
        if *raw_from == Ty::Void || *raw_to == Ty::Void {
            return false;
        }
        if matches!(raw_from, Ty::Null) {
            return !raw_to.erasure().is_primitive();
        }
        if self.catalog.generic_types_disjoint(raw_from, raw_to) {
            return false;
        }
        let from = raw_from.erasure();
        let to = raw_to.erasure();
        if from == to {
            return true;
        }
        match (from.is_primitive(), to.is_primitive()) {
            (true, true) => return from.is_numeric() && to.is_numeric(),
            (true, false) => {
                return boxing_type(&from)
                    .is_some_and(|boxed| self.catalog.is_reference_assignable(&boxed, raw_to)
                        && self.catalog.generic_arguments_assignable(&boxed, raw_to, false));
            }
            (false, true) => {
                return unboxing_type(&from).is_some_and(|p| is_assignable(&p, &to))
                    || boxing_type(&to).is_some_and(|boxed| {
                        self.catalog.is_reference_assignable(&boxed, &from)
                            && self.generic_cast_compatible(raw_from, &boxed)
                    });
            }
            _ => {}
        }
        if self.catalog.is_reference_assignable(&from, &to)
            || self.catalog.is_reference_assignable(&to, &from)
        {
            return true;
        }
        match (&from, &to) {
            (Ty::Array(a), Ty::Array(b)) => {
                !a.is_primitive() && !b.is_primitive() && self.cast_allowed(a, b)
            }
            (Ty::Class(a), Ty::Class(b)) => {
                let af = self.catalog.class_access_flags(a.as_str());
                let bf = self.catalog.class_access_flags(b.as_str());
                (af & ACC_INTERFACE != 0 && bf & ACC_FINAL == 0)
                    || (bf & ACC_INTERFACE != 0 && af & ACC_FINAL == 0)
            }
            _ => false,
        }
    }

    fn generic_cast_compatible(&self, raw_from: &Ty, boxed: &Ty) -> bool {
        if let Ty::Applied(name, args) = raw_from
            && name.as_str() == "java/lang/Comparable"
            && let Some(arg) = args.first()
        {
            return match arg {
                Ty::Wildcard(None) => true,
                Ty::Wildcard(Some(bound)) => self.catalog.is_reference_assignable(boxed, bound),
                other => other.erasure() == boxed.erasure(),
            };
        }
        true
    }
}
