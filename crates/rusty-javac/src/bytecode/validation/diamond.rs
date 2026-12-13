//! Check constructor and target constraints together (JLS 15.9.3). Anonymous
//! diamond additionally requires a denotable, accessible instantiation.
use super::*;
use crate::ty::{TypeParam, generic::substitute};

impl Validator {
    pub(super) fn remember_diamond_target(
        &self,
        body: &Body,
        scope: &MethodScope,
        value: ExprId,
        expected: &Ty,
    ) {
        match &body.exprs[value] {
            Expr::NewObject { anonymous, .. }
                if body.diamond_creations.contains(&value)
                    || anonymous
                        .as_ref()
                        .is_some_and(|info| info.uses_diamond && !info.is_local) =>
            {
                let mut sites = scope.diamond_targets.borrow_mut();
                let targets = sites.entry(value).or_default();
                if !targets.contains(expected) {
                    targets.push(expected.clone());
                }
            }
            Expr::Parens(inner) => self.remember_diamond_target(body, scope, *inner, expected),
            Expr::Ternary {
                then_expr,
                else_expr,
                ..
            } => {
                self.remember_diamond_target(body, scope, *then_expr, expected);
                self.remember_diamond_target(body, scope, *else_expr, expected);
            }
            Expr::MethodCall {
                target,
                method,
                args,
            } => {
                if let Ok(reference) =
                    self.validate_method_call(body, scope, *target, *method, args)
                {
                    let names = self
                        .catalog
                        .method_type_param_names(&reference)
                        .into_iter()
                        .collect::<HashSet<_>>();
                    if !names.is_empty()
                        && let Some(raw) = self
                            .catalog
                            .declared_methods(&reference.owner)
                            .into_iter()
                            .find(|m| {
                                m.name == reference.name && m.descriptor == reference.descriptor
                            })
                    {
                        let mut bindings = HashMap::new();
                        for (formal, actual) in raw.params.iter().zip(&reference.params) {
                            self.diamond_constraints(
                                formal,
                                actual,
                                &names,
                                &mut bindings,
                                false,
                                scope,
                            );
                        }
                        // An unconstrained method result T may widen to Object.
                        // Treating that upper bound as T = Object would force
                        // nested arguments such as Extractor<List<E>> to
                        // implement Extractor<Object> during the first pass.
                        if !matches!(&raw.return_ty, Ty::TypeVar(id, _) if names.contains(id)
                            && *expected == Ty::object())
                        {
                            self.diamond_constraints(
                                &raw.return_ty,
                                expected,
                                &names,
                                &mut bindings,
                                true,
                                scope,
                            );
                        }
                        let actual_arg_types = args
                            .iter()
                            .map(|arg| self.expr_ty(body, scope, *arg))
                            .collect::<Vec<_>>();
                        for (argument, formal) in args.iter().zip(raw.argument_types(&self.catalog, &actual_arg_types)) {
                            self.remember_diamond_target(
                                body,
                                scope,
                                *argument,
                                &substitute(&formal, &bindings),
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn check_diamonds(
        &self,
        body: &Body,
        scope: &MethodScope,
    ) -> ValidateResult<()> {
        for (id, expression) in body.exprs.iter() {
            let Expr::NewObject {
                class,
                args,
                anonymous,
            } = expression
            else {
                continue;
            };
            let is_anonymous = anonymous
                .as_ref()
                .is_some_and(|info| info.uses_diamond && !info.is_local);
            if !is_anonymous && !body.diamond_creations.contains(&id) {
                continue;
            }
            let parameters = self.catalog.class_type_parameters(&class.internal_name());
            if parameters.is_empty() {
                continue;
            }
            let names = parameters.iter().map(|p| p.id).collect::<HashSet<_>>();
            let capture_scope = std::sync::Arc::as_ptr(&body.capture_scope) as usize;
            let actual = args
                .iter()
                .map(|arg| {
                    self.catalog
                        .capture_type(self.expr_ty(body, scope, *arg), capture_scope, *arg)
                })
                .collect::<Vec<_>>();
            let mut bindings = HashMap::new();
            let constructor = self.catalog.resolve_constructor_for_type(class, &actual);
            if let Some(ctor) = &constructor {
                let shadows = self.catalog.method_type_param_names(&ctor);
                let variables = names
                    .iter()
                    .copied()
                    .filter(|n| !shadows.contains(n))
                    .collect();
                for (formal, actual) in ctor
                    .argument_types(&self.catalog, &actual)
                    .iter()
                    .zip(&actual)
                {
                    self.diamond_constraints(
                        formal,
                        actual,
                        &variables,
                        &mut bindings,
                        false,
                        scope,
                    );
                }
            }
            let constructor_variables = bindings.keys().copied().collect::<HashSet<_>>();
            let symbolic = Ty::Applied(
                Ustr::from(&class.internal_name()),
                parameters
                    .iter()
                    .map(|p| Ty::TypeVar(p.id, Vec::new()))
                    .collect(),
            );
            let mut target_bounds = HashMap::new();
            for target in scope
                .diamond_targets
                .borrow()
                .get(&id)
                .into_iter()
                .flatten()
            {
                let projected = self.diamond_project(&symbolic, &target.internal_name());
                if let Some(projected) = projected {
                    bind_target_bounds(&projected, target, &names, &mut target_bounds, scope);
                    self.diamond_constraints(
                        &projected,
                        target,
                        &names,
                        &mut bindings,
                        true,
                        scope,
                    );
                }
            }
            // Propagate constraints from declared class parameter bounds using
            // already-bound diamond parameters (e.g., `ELEMENT_ASSERT extends AbstractAssert<ELEMENT_ASSERT, ELEMENT>`).
            for _ in 0..parameters.len() {
                let before = bindings.len();
                for parameter in &parameters {
                    let Some(actual) = bindings.get(&parameter.id).cloned() else {
                        continue;
                    };
                    for bound in &parameter.bounds {
                        if *bound == Ty::object() {
                            continue;
                        }
                        if let Ty::TypeVar(var_id, var_bounds) = &actual
                            && !actual.is_capture()
                        {
                            let effective = if var_bounds.is_empty() {
                                self.catalog
                                    .declared_variable_bounds(*var_id)
                                    .unwrap_or_default()
                            } else {
                                var_bounds.clone()
                            };
                            for ub in &effective {
                                self.diamond_constraints(
                                    bound,
                                    ub,
                                    &names,
                                    &mut bindings,
                                    false,
                                    scope,
                                );
                            }
                        } else {
                            self.diamond_constraints(
                                bound,
                                &actual,
                                &names,
                                &mut bindings,
                                false,
                                scope,
                            );
                        }
                    }
                }
                if bindings.len() == before {
                    break;
                }
            }
            let mut inferred_arguments = Vec::new();
            let mut constructor_arguments = Vec::new();
            for parameter in &parameters {
                let mut inferred =
                    diamond_default(parameter.id, &parameters, &bindings, &mut HashSet::new());
                if !constructor_variables.contains(&parameter.id)
                    && matches!(
                        target_bounds.get(&parameter.id),
                        Some(Ty::Wildcard(Some(_)))
                    )
                {
                    let mut upper = vec![inferred];
                    for bound in &parameter.bounds {
                        let bound = substitute(bound, &bindings);
                        if upper
                            .iter()
                            .any(|part| self.catalog.is_reference_assignable(part, &bound))
                        {
                            continue;
                        }
                        upper.retain(|part| !self.catalog.is_reference_assignable(&bound, part));
                        upper.push(bound);
                    }
                    inferred = if upper.len() == 1 {
                        upper.pop().unwrap()
                    } else {
                        Ty::Intersection(upper)
                    };
                }
                constructor_arguments.push(match target_bounds.get(&parameter.id) {
                    Some(target) if !matches!(target, Ty::Wildcard(_) | Ty::WildcardSuper(_)) => target.clone(),
                    _ => inferred.clone(),
                });
                let denotable = denotable(&inferred);
                if is_anonymous && !denotable {
                    return Err(BytecodeError::at_line(
                        "inferred type arguments are not denotable in an anonymous class signature",
                        body.expr_lines.get(&id).copied(),
                    )
                    .with_code("B0106"));
                }
                if is_anonymous && !self.diamond_accessible(&inferred) {
                    return Err(BytecodeError::at_line(
                        "inferred type argument is not accessible in an anonymous class signature",
                        body.expr_lines.get(&id).copied(),
                    )
                    .with_code("B0106"));
                }
                // Unresolved inference variables already satisfy their own
                // declared bounds. Check the concrete target/constructor
                // solutions without inventing a nominal instantiation for them.
                inferred_arguments.push(
                    target_bounds
                        .get(&parameter.id)
                        .cloned()
                        .unwrap_or_else(|| {
                            if denotable {
                                inferred
                            } else {
                                Ty::Wildcard(None)
                            }
                        }),
                );
            }
            let instantiated = Ty::Applied(Ustr::from(&class.internal_name()), inferred_arguments);
            if let Some(error) = self.catalog.type_argument_error(&instantiated) {
                return Err(
                    BytecodeError::at_line(error, body.expr_lines.get(&id).copied())
                        .with_code("B0106"),
                );
            }
            let witness = Ty::Applied(Ustr::from(&class.internal_name()), constructor_arguments);
            let witness = if let Ty::Enclosed(outer, _) = class {
                Ty::enclosed((**outer).clone(), witness)
            } else { witness };
            for target in scope.diamond_targets.borrow().get(&id).into_iter().flatten() {
                // `var` exposes the anonymous class itself, rather than an
                // additional constraint on its inferred generic superclass.
                if is_anonymous && anonymous.as_ref().is_some_and(|info|
                    target.internal_name() == info.class_name.as_str()) { continue; }
                if proper(target, scope) && (!self.catalog.is_reference_assignable(&witness, target)
                    || !self.catalog.generic_arguments_assignable(&witness, target, false)) {
                    return Err(BytecodeError::at_line(format!(
                        "incompatible inferred constructor result: {witness} cannot be assigned to {target}"),
                        body.expr_lines.get(&id).copied()).with_code("B0106"));
                }
            }
            if let Some(constructor) = constructor {
                // Recheck the selected declaration using the class witness
                // constrained by the result target. The target cannot select
                // a different constructor or turn a fixed caller T into a
                // new inference variable in its argument expressions.
                let constructor = self.catalog.instantiate(constructor, Some(&witness), &actual);
                for (argument, expected) in args.iter().zip(constructor.argument_types(&self.catalog, &actual)) {
                    self.check_call_argument(body, scope, *argument, &expected)?;
                }
            }
        }
        Ok(())
    }

    fn diamond_constraints(
        &self,
        formal: &Ty,
        actual: &Ty,
        names: &HashSet<crate::ty::TypeVariableId>,
        bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>,
        target: bool,
        scope: &MethodScope,
    ) {
        match (formal, actual) {
            (Ty::TypeVar(name, _), _) if names.contains(name) => {
                let is_wildcard_super = matches!(actual, Ty::WildcardSuper(_));
                let is_wildcard_extends = matches!(actual, Ty::Wildcard(Some(_)));
                let (actual, strong) = match actual {
                    Ty::Wildcard(None) => return,
                    Ty::Wildcard(Some(bound)) if **bound == Ty::object() => return,
                    Ty::Wildcard(Some(bound)) => ((**bound).clone(), false),
                    Ty::WildcardSuper(bound) => ((**bound).clone(), false),
                    Ty::TypeVar(name, bounds)
                        if target
                            && !actual.is_capture()
                            && !scope.declared_type_variables.contains(name) =>
                    {
                        let bounds = bounds
                            .iter()
                            .filter(|b| **b != Ty::object())
                            .map(|b| pending_bound(b, scope))
                            .collect::<Vec<_>>();
                        (
                            match bounds.len() {
                                0 => Ty::object(),
                                1 => bounds.into_iter().next().unwrap(),
                                _ => Ty::Intersection(bounds),
                            },
                            false,
                        )
                    }
                    _ => (boxed(actual), target),
                };
                if actual == Ty::Null {
                    return;
                }
                match bindings.get(name) {
                    // A method argument can first be checked against ? extends K
                    // and later against ? extends String after the result target
                    // fixes K. Keep caller variables and constructor evidence.
                    Some(previous) if strong || (target && is_wildcard_extends && !proper(previous, scope)
                        && proper(&actual, scope)) => {
                        bindings.insert(*name, actual);
                    }
                    Some(previous) if !target || is_wildcard_super => {
                        let merged = self.catalog.least_upper_bound(previous, &actual);
                        bindings.insert(*name, merged);
                    }
                    None => {
                        bindings.insert(*name, actual);
                    }
                    _ => {}
                }
            }
            (Ty::Enclosed(outer, member), Ty::Enclosed(actual_outer, actual_member)) => {
                self.diamond_constraints(outer, actual_outer, names, bindings, target, scope);
                self.diamond_constraints(member, actual_member, names, bindings, target, scope);
            }
            (Ty::Enclosed(_, member), _) => self.diamond_constraints(member, actual, names, bindings, target, scope),
            (Ty::Applied(owner, formals), _) => {
                if let Some(projected) = self.diamond_project(actual, owner.as_str())
                    && let Ty::Applied(_, actuals) = projected.member_type() {
                    for (formal, actual) in formals.iter().zip(actuals) {
                        self.diamond_constraints(formal, actual, names, bindings, target, scope);
                    }
                }
            }
            (Ty::Array(formal), Ty::Array(actual)) => {
                self.diamond_constraints(formal, actual, names, bindings, target, scope)
            }
            (Ty::Wildcard(Some(formal)) | Ty::WildcardSuper(formal), _) => {
                self.diamond_constraints(formal, actual, names, bindings, target, scope)
            }
            _ => {}
        }
    }

    fn diamond_accessible(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Class(_) => self
                .catalog
                .type_accessible_from(ty, self.class_name.as_str()),
            Ty::Enclosed(outer, member) => self.diamond_accessible(outer) && self.diamond_accessible(member),
            Ty::Applied(_, arguments) => {
                self.catalog
                    .type_accessible_from(ty, self.class_name.as_str())
                    && arguments.iter().all(|arg| self.diamond_accessible(arg))
            }
            Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => {
                self.diamond_accessible(element)
            }
            // A source type variable is named in the enclosing scope; its bounds
            // do not become type arguments of the anonymous class signature.
            _ => true,
        }
    }

    fn diamond_project(&self, ty: &Ty, owner: &str) -> Option<Ty> {
        if !matches!(ty.member_type(), Ty::Class(_) | Ty::Applied(..)) { return None; }
        self.catalog.resolve_supertype_application_from(ty, owner)
    }

}

fn boxed(ty: &Ty) -> Ty {
    let name = match ty {
        Ty::Boolean => "Boolean",
        Ty::Byte => "Byte",
        Ty::Char => "Character",
        Ty::Short => "Short",
        Ty::Int => "Integer",
        Ty::Long => "Long",
        Ty::Float => "Float",
        Ty::Double => "Double",
        _ => return ty.clone(),
    };
    Ty::class(&format!("java/lang/{name}"))
}

fn proper(ty: &Ty, scope: &MethodScope) -> bool {
    match ty {
        Ty::TypeVar(id, _) => id.is_capture() || scope.declared_type_variables.contains(id),
        Ty::Enclosed(outer, member) => proper(outer, scope) && proper(member, scope),
        Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(|ty| proper(ty, scope)),
        Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => proper(ty, scope),
        Ty::DeferredInvocation(_) | Ty::Functional(_) | Ty::MethodReference(..) | Ty::Conditional(..) => false,
        _ => true,
    }
}

// Retain wildcard constraints for bound checking: an upper constraint Number
// can overlap Number & Runnable without requiring Number itself to be Runnable.
fn bind_target_bounds(
    formal: &Ty,
    actual: &Ty,
    names: &HashSet<crate::ty::TypeVariableId>,
    bindings: &mut HashMap<crate::ty::TypeVariableId, Ty>,
    scope: &MethodScope,
) {
    match (formal, actual) {
        (Ty::TypeVar(name, _), _) if names.contains(name) => {
            if proper(actual, scope)
                && (!matches!(actual, Ty::Wildcard(None)) || !bindings.contains_key(name))
            {
                bindings.insert(*name, actual.clone());
            }
        }
        (Ty::Enclosed(outer, member), Ty::Enclosed(actual_outer, actual_member)) => {
            bind_target_bounds(outer, actual_outer, names, bindings, scope);bind_target_bounds(member, actual_member, names, bindings, scope);
        }
        (Ty::Enclosed(_, member), _) => bind_target_bounds(member, actual, names, bindings, scope),
        (Ty::Applied(..), Ty::Enclosed(_, member)) => bind_target_bounds(formal, member, names, bindings, scope),
        (Ty::Applied(_, formals), Ty::Applied(_, actuals)) => {
            for (formal, actual) in formals.iter().zip(actuals) {
                bind_target_bounds(formal, actual, names, bindings, scope);
            }
        }
        (Ty::Array(formal), Ty::Array(actual)) => {
            bind_target_bounds(formal, actual, names, bindings, scope)
        }
        _ => {}
    }
}

fn pending_bound(ty: &Ty, scope: &MethodScope) -> Ty {
    match ty {
        Ty::TypeVar(name, _)
            if !scope.declared_type_variables.contains(name) && !ty.is_capture() =>
        {
            Ty::TypeVar(Ustr::from("<diamond-fresh>").into(), Vec::new())
        }
        Ty::Enclosed(outer, member) => Ty::enclosed(pending_bound(outer, scope), pending_bound(member, scope)),
        Ty::Applied(owner, args) => Ty::Applied(
            *owner,
            args.iter().map(|a| pending_bound(a, scope)).collect(),
        ),
        Ty::Intersection(args) => {
            Ty::Intersection(args.iter().map(|a| pending_bound(a, scope)).collect())
        }
        Ty::Array(ty) => Ty::Array(Box::new(pending_bound(ty, scope))),
        Ty::Wildcard(Some(ty)) => Ty::Wildcard(Some(Box::new(pending_bound(ty, scope)))),
        Ty::WildcardSuper(ty) => Ty::WildcardSuper(Box::new(pending_bound(ty, scope))),
        _ => ty.clone(),
    }
}

fn diamond_default(
    name: crate::ty::TypeVariableId,
    parameters: &[TypeParam],
    bindings: &HashMap<crate::ty::TypeVariableId, Ty>,
    active: &mut HashSet<crate::ty::TypeVariableId>,
) -> Ty {
    if let Some(bound) = bindings.get(&name) {
        return bound.clone();
    }
    if !active.insert(name) {
        return Ty::TypeVar(Ustr::from("<diamond-fresh>").into(), Vec::new());
    }
    let Some(parameter) = parameters.iter().find(|p| p.id == name) else {
        return Ty::object();
    };
    fn variables(ty: &Ty, result: &mut HashSet<crate::ty::TypeVariableId>) {
        match ty {
            Ty::TypeVar(name, _) => {
                result.insert(*name);
            }
            Ty::Enclosed(outer, member) => { variables(outer, result);variables(member, result); }
            Ty::Applied(_, args) | Ty::Intersection(args) => {
                for arg in args {
                    variables(arg, result);
                }
            }
            Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => variables(ty, result),
            _ => {}
        }
    }
    let mut referenced = HashSet::new();
    for bound in &parameter.bounds {
        variables(bound, &mut referenced);
    }
    let dependencies = parameters
        .iter()
        .filter(|p| p.id != name && referenced.contains(&p.id))
        .map(|p| {
            (
                p.id,
                diamond_default(p.id, parameters, bindings, active),
            )
        })
        .collect::<HashMap<_, _>>();
    let mut dependencies = dependencies;
    dependencies.insert(name, Ty::TypeVar(Ustr::from("<diamond-fresh>").into(), Vec::new()));
    let bounds = parameter
        .bounds
        .iter()
        .map(|b| substitute(b, &dependencies))
        .filter(|b| *b != Ty::object())
        .collect::<Vec<_>>();
    active.remove(&name);
    match bounds.len() {
        0 => Ty::object(),
        1 => bounds.into_iter().next().unwrap(),
        _ => Ty::Intersection(bounds),
    }
}

fn denotable(ty: &Ty) -> bool {
    match ty {
        Ty::Intersection(_) => false,
        Ty::TypeVar(name, _) => !ty.is_capture() && !name.as_str().starts_with("<diamond-fresh"),
        Ty::Enclosed(outer, member) => denotable(outer) && denotable(member),
        Ty::Applied(_, args) => args.iter().all(denotable),
        Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => {
            denotable(element)
        }
        _ => true,
    }
}
