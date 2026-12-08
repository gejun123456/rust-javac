//! A diamond constructor is a synthetic invocation whose variables include
//! both the class parameters and the constructor's own parameters (JLS 15.9).
//! Poly argument invocations contribute their input constraints to that same
//! context; their standalone parameterizations are not invariant equalities.
use super::*;
use crate::ty::{TypeParam, TypeVariableId};

pub(crate) struct ConstructorPolyArgument {
    pub receiver: Ty,
    pub method: MethodRef,
    pub arguments: Vec<Ty>,
    pub invocation: u64,
}

pub(crate) struct ConstructorSolution {
    pub site: Ty,
    pub arguments: Vec<Ty>,
    pub invocations: Vec<Option<MethodRef>>,
}

#[derive(Debug, Clone, Copy)]
enum InferenceFailure {
    Incompatible,
    Unknown,
}

pub(crate) enum ConstructorInference {
    Solved(ConstructorSolution),
    Rejected,
}

#[derive(Default, Clone)]
struct Bounds {
    lower: Vec<Ty>,
    upper: Vec<Ty>,
    equal: Vec<Ty>,
}

struct Constraints<'a> {
    catalog: &'a ClassCatalog,
    parents: HashMap<TypeVariableId, TypeVariableId>,
    bounds: HashMap<TypeVariableId, Bounds>,
    pending: Vec<(Ty, Ty, bool)>,
    seen: HashSet<(Ty, Ty, bool)>,
}

impl<'a> Constraints<'a> {
    fn new(catalog: &'a ClassCatalog, parameters: &[TypeParam]) -> Self {
        let mut this = Self {
            catalog,
            parents: parameters.iter().map(|p| (p.id, p.id)).collect(),
            bounds: HashMap::new(),
            pending: vec![],
            seen: HashSet::new(),
        };
        for parameter in parameters {
            for bound in &parameter.bounds {
                this.add(parameter.ty(), bound.clone(), false);
            }
        }
        this
    }

    fn root(&self, mut id: TypeVariableId) -> TypeVariableId {
        while let Some(parent) = self.parents.get(&id) {
            if *parent == id {
                break;
            }
            id = *parent;
        }
        id
    }

    fn variable(&self, ty: &Ty) -> Option<TypeVariableId> {
        if let Ty::TypeVar(id, _) = ty
            && self.parents.contains_key(id)
        {
            Some(self.root(*id))
        } else {
            None
        }
    }

    fn add(&mut self, sub: Ty, sup: Ty, equal: bool) {
        if self.seen.insert((sub.clone(), sup.clone(), equal)) {
            self.pending.push((sub, sup, equal));
        }
    }

    fn reduce(&mut self, sub: Ty, sup: Ty, equal: bool) -> Result<(), InferenceFailure> {
        let sub = if !equal && !sup.is_primitive() {
            boxing_type(&sub).unwrap_or(sub)
        } else {
            sub
        };
        let left = self.variable(&sub);
        let right = self.variable(&sup);
        match (left, right) {
            (Some(left), Some(right)) if left == right => return Ok(()),
            (Some(left), Some(right)) if equal => {
                self.parents.insert(right, left);
                if let Some(other) = self.bounds.remove(&right) {
                    let bounds = self.bounds.entry(left).or_default();
                    bounds.lower.extend(other.lower);
                    bounds.upper.extend(other.upper);
                    bounds.equal.extend(other.equal);
                }
                return Ok(());
            }
            (_, Some(right)) => {
                if sub != Ty::Null {
                    let bounds = self.bounds.entry(right).or_default();
                    let values = if equal {
                        &mut bounds.equal
                    } else {
                        &mut bounds.lower
                    };
                    if !values.contains(&sub) {
                        values.push(sub);
                    }
                }
                return Ok(());
            }
            (Some(left), _) => {
                let bounds = self.bounds.entry(left).or_default();
                let values = if equal {
                    &mut bounds.equal
                } else {
                    &mut bounds.upper
                };
                if !values.contains(&sup) {
                    values.push(sup);
                }
                return Ok(());
            }
            _ => {}
        }
        if same_type(&sub, &sup) || sub == Ty::Null && !sup.is_primitive() {
            return Ok(());
        }
        if let Ty::Enclosed(outer, member) = &sup {
            if let Ty::Enclosed(actual_outer, actual_member) = &sub {
                self.add((**actual_outer).clone(), (**outer).clone(), true);
                self.add((**actual_member).clone(), (**member).clone(), equal);
                return Ok(());
            }
        }
        match (&sub, &sup) {
            (Ty::Class(_) | Ty::Applied(..) | Ty::Array(_) | Ty::Enclosed(..), Ty::Class(_))
                if !equal =>
            {
                return self
                    .catalog
                    .is_reference_assignable(&sub, &sup)
                    .then_some(())
                    .ok_or(InferenceFailure::Incompatible);
            }
            (Ty::Array(actual), Ty::Array(formal)) => {
                self.add(
                    (**actual).clone(),
                    (**formal).clone(),
                    equal || actual.is_primitive() || formal.is_primitive(),
                );
                return Ok(());
            }
            (Ty::Wildcard(Some(actual)), Ty::Wildcard(Some(formal))) => {
                self.add((**actual).clone(), (**formal).clone(), equal);
                return Ok(());
            }
            (Ty::WildcardSuper(actual), Ty::WildcardSuper(formal)) => {
                self.add((**formal).clone(), (**actual).clone(), equal);
                return Ok(());
            }
            (_, Ty::Applied(owner, formals)) => {
                let view = match &sub {
                    Ty::Applied(sub_owner, _) if sub_owner == owner => Some(sub.clone()),
                    Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) if !equal => {
                        bounds.iter().find_map(|bound| {
                            if matches!(bound, Ty::WildcardSuper(_)) {
                                return None;
                            }
                            if let Ty::Applied(b_owner, _) = bound
                                && b_owner == owner
                            {
                                Some(bound.clone())
                            } else {
                                self.catalog.resolve_supertype_application_from(bound, owner)
                            }
                        })
                    }
                    _ if !equal => self.catalog.resolve_supertype_application_from(&sub, owner),
                    _ => None,
                };
                if let Some(Ty::Applied(_, actuals)) = view
                    && actuals.len() == formals.len()
                {
                    for (actual, formal) in actuals.iter().zip(formals) {
                        match (actual, formal) {
                            (_, Ty::Wildcard(None)) if !equal => {}
                            (Ty::Wildcard(Some(act_upper)), Ty::Wildcard(Some(upper)))
                                if !equal =>
                            {
                                self.add((**act_upper).clone(), (**upper).clone(), false)
                            }
                            (Ty::TypeVar(_, bounds), Ty::Wildcard(Some(upper)))
                                if !equal && actual.is_capture() =>
                            {
                                let mut uppers = bounds
                                    .iter()
                                    .filter(|b| !matches!(b, Ty::WildcardSuper(_)))
                                    .cloned()
                                    .collect::<Vec<_>>();
                                if uppers.len() > 1 {
                                    uppers.retain(|b| *b != Ty::object());
                                }
                                let act = match uppers.len() {
                                    0 => Ty::object(),
                                    1 => uppers.into_iter().next().unwrap(),
                                    _ => Ty::Intersection(uppers),
                                };
                                self.add(act, (**upper).clone(), false)
                            }
                            (actual, Ty::Wildcard(Some(upper)))
                                if !equal
                                    && !matches!(
                                        actual,
                                        Ty::Wildcard(_) | Ty::WildcardSuper(_)
                                    ) =>
                            {
                                self.add(actual.clone(), (**upper).clone(), false)
                            }
                            (Ty::WildcardSuper(act_lower), Ty::WildcardSuper(lower))
                                if !equal =>
                            {
                                self.add((**lower).clone(), (**act_lower).clone(), false)
                            }
                            (Ty::TypeVar(_, bounds), Ty::WildcardSuper(lower))
                                if !equal && actual.is_capture() =>
                            {
                                if let Some(act_lower) = bounds.iter().find_map(|b| match b {
                                    Ty::WildcardSuper(inner) => Some(inner.as_ref()),
                                    _ => None,
                                }) {
                                    self.add((**lower).clone(), act_lower.clone(), false)
                                } else {
                                    self.add((**lower).clone(), actual.clone(), false)
                                }
                            }
                            (actual, Ty::WildcardSuper(lower))
                                if !equal
                                    && !matches!(
                                        actual,
                                        Ty::Wildcard(_) | Ty::WildcardSuper(_)
                                    ) =>
                            {
                                self.add((**lower).clone(), actual.clone(), false)
                            }
                            _ => self.add(actual.clone(), formal.clone(), true),
                        }
                    }
                    return Ok(());
                }
            }
            _ => {}
        }
        if self.mentions(&sub) || self.mentions(&sup) {
            return Err(InferenceFailure::Unknown);
        }
        let compatible = if equal {
            same_type(&sub, &sup)
        } else {
            conversion_score(self.catalog, &sup, &sub).is_some()
                && self.catalog.is_rigid_reference_assignable(&sub, &sup)
                && self
                    .catalog
                    .generic_arguments_assignable_without_unchecked(&sub, &sup, false)
        };
        compatible
            .then_some(())
            .ok_or(InferenceFailure::Incompatible)
    }

    fn mentions(&self, ty: &Ty) -> bool {
        match ty {
            Ty::TypeVar(id, _) => self.parents.contains_key(id),
            Ty::Enclosed(outer, member) => self.mentions(outer) || self.mentions(member),
            Ty::Applied(_, args) | Ty::Intersection(args) => {
                args.iter().any(|ty| self.mentions(ty))
            }
            Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => self.mentions(ty),
            _ => false,
        }
    }

    fn close(&mut self) -> Result<(), InferenceFailure> {
        loop {
            while let Some((sub, sup, equal)) = self.pending.pop() {
                self.reduce(sub, sup, equal)?;
            }
            let bounds = self.bounds.clone();
            for bound in bounds.values() {
                for lower in bound.lower.iter().chain(&bound.equal) {
                    for upper in bound.upper.iter().chain(&bound.equal) {
                        self.add(lower.clone(), upper.clone(), false);
                    }
                }
                for left in &bound.equal {
                    for right in &bound.equal {
                        self.add(left.clone(), right.clone(), true);
                    }
                }
            }
            if self.pending.is_empty() {
                return Ok(());
            }
        }
    }

    fn substitute(&self, ty: &Ty, active: &mut HashSet<TypeVariableId>) -> Option<Ty> {
        if let Some(id) = self.variable(ty) {
            return self.value(id, active);
        }
        Some(match ty {
            Ty::Enclosed(outer, member) => Ty::enclosed(
                self.substitute(outer, active)?,
                self.substitute(member, active)?,
            ),
            Ty::Applied(owner, args) => Ty::Applied(
                *owner,
                args.iter()
                    .map(|ty| self.substitute(ty, active))
                    .collect::<Option<_>>()?,
            ),
            Ty::Array(ty) => Ty::Array(Box::new(self.substitute(ty, active)?)),
            Ty::Wildcard(Some(ty)) => Ty::Wildcard(Some(Box::new(self.substitute(ty, active)?))),
            Ty::WildcardSuper(ty) => Ty::WildcardSuper(Box::new(self.substitute(ty, active)?)),
            Ty::Intersection(args) => Ty::Intersection(
                args.iter()
                    .map(|ty| self.substitute(ty, active))
                    .collect::<Option<_>>()?,
            ),
            _ => ty.clone(),
        })
    }

    fn value(&self, id: TypeVariableId, active: &mut HashSet<TypeVariableId>) -> Option<Ty> {
        let id = self.root(id);
        if !active.insert(id) {
            return None;
        }
        let bounds = self.bounds.get(&id).cloned().unwrap_or_default();
        let exact = bounds
            .equal
            .iter()
            .map(|ty| self.substitute(ty, active))
            .collect::<Option<Vec<_>>>();
        let result = if let Some(exact) = exact
            && !exact.is_empty()
        {
            exact
                .iter()
                .all(|ty| *ty == exact[0])
                .then(|| exact[0].clone())
        } else {
            let lowers = bounds
                .lower
                .iter()
                .filter_map(|ty| self.substitute(ty, active))
                .collect::<Vec<_>>();
            if !lowers.is_empty() {
                Some(
                    lowers
                        .into_iter()
                        .reduce(|a, b| self.catalog.least_upper_bound(&a, &b))
                        .unwrap(),
                )
            } else {
                let mut uppers = bounds
                    .upper
                    .iter()
                    .map(|ty| self.substitute(ty, active))
                    .collect::<Option<Vec<_>>>()?;
                let mut deduped = Vec::with_capacity(uppers.len());
                for ty in uppers {
                    if !deduped.contains(&ty) {
                        deduped.push(ty);
                    }
                }
                uppers = deduped;
                if uppers.len() > 1 {
                    uppers.retain(|ty| *ty != Ty::object());
                }
                if uppers.len() > 1 {
                    let snapshot = uppers.clone();
                    uppers.retain(|ty| {
                        !snapshot.iter().any(|other| {
                            other != ty
                                && self.catalog.is_rigid_reference_assignable(other, ty)
                                && self.catalog.generic_arguments_assignable(other, ty, false)
                        })
                    });
                }
                match uppers.len() {
                    0 => Some(Ty::object()),
                    1 => uppers.pop(),
                    _ => Some(Ty::Intersection(uppers)),
                }
            }
        };
        active.remove(&id);
        result
    }

    fn solution(&mut self) -> Result<HashMap<TypeVariableId, Ty>, InferenceFailure> {
        self.close()?;
        let solution = self
            .parents
            .keys()
            .map(|id| Some((*id, self.value(*id, &mut HashSet::new())?)))
            .collect::<Option<HashMap<_, _>>>()
            .ok_or(InferenceFailure::Unknown)?;
        for (sub, sup, equal) in self.seen.clone() {
            let sub = crate::ty::generic::substitute(&sub, &solution);
            let sup = crate::ty::generic::substitute(&sup, &solution);
            let sub = if !equal && !sup.is_primitive() {
                boxing_type(&sub).unwrap_or(sub)
            } else {
                sub
            };
            // Every bound is checked again after solving. Cyclic or still-open
            // constraints do not become an unchecked acceptance certificate.
            let valid = if equal {
                same_type(&sub, &sup)
            } else {
                conversion_score(self.catalog, &sup, &sub).is_some()
                    && self.catalog.is_rigid_reference_assignable(&sub, &sup)
                    && self
                        .catalog
                        .generic_arguments_assignable_without_unchecked(&sub, &sup, false)
            };
            if !valid {
                return Err(InferenceFailure::Incompatible);
            }
        }
        Ok(solution)
    }
}

fn same_type(left: &Ty, right: &Ty) -> bool {
    match (left, right) {
        (Ty::TypeVar(left, _), Ty::TypeVar(right, _)) => left == right,
        (Ty::Applied(left, args), Ty::Applied(right, others)) => {
            left == right
                && args.len() == others.len()
                && args.iter().zip(others).all(|(a, b)| same_type(a, b))
        }
        (Ty::Array(left), Ty::Array(right))
        | (Ty::Wildcard(Some(left)), Ty::Wildcard(Some(right)))
        | (Ty::WildcardSuper(left), Ty::WildcardSuper(right)) => same_type(left, right),
        (Ty::Enclosed(left, member), Ty::Enclosed(right, other)) => {
            same_type(left, right) && same_type(member, other)
        }
        (Ty::Intersection(left), Ty::Intersection(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| same_type(a, b))
        }
        _ => left == right,
    }
}

fn freshen(parameters: &mut [TypeParam], invocation: u64) -> Option<HashMap<TypeVariableId, Ty>> {
    let aliases = parameters
        .iter()
        .map(|p| {
            Some((
                p.id,
                Ty::TypeVar(
                    TypeVariableId::inference(invocation, p.id.declaration_origin()?, p.name),
                    vec![],
                ),
            ))
        })
        .collect::<Option<HashMap<_, _>>>()?;
    for parameter in parameters {
        let Ty::TypeVar(id, _) = aliases[&parameter.id] else {
            unreachable!()
        };
        parameter.id = id;
        parameter.bounds = parameter
            .bounds
            .iter()
            .map(|ty| crate::ty::generic::substitute(ty, &aliases))
            .collect();
    }
    Some(aliases)
}

impl ClassCatalog {
    pub(crate) fn infer_joint_constructor(
        &self,
        site: &Ty,
        arguments: &[Ty],
        poly: &[Option<ConstructorPolyArgument>],
        target: Option<&Ty>,
        invocation: u64,
        proper: &HashSet<TypeVariableId>,
    ) -> Option<ConstructorInference> {
        let owner = site.internal_name();
        let class_parameters = self.class_type_parameters(&owner);
        if class_parameters.is_empty()
            || poly.len() != arguments.len()
            || matches!(site, Ty::Enclosed(..))
        {
            return None;
        }
        let declarations = self
            .declared_methods(&owner)
            .into_iter()
            .filter(|method| method.name == "<init>")
            .collect::<Vec<_>>();
        // Hidden enclosing/captured arguments need their source-parameter view;
        // leave those constructors to the existing resolver for now.
        fn has_wildcard_super(ty: &Ty) -> bool {
            match ty {
                Ty::WildcardSuper(_) => true,
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().any(has_wildcard_super),
                Ty::Enclosed(outer, member) => has_wildcard_super(outer) || has_wildcard_super(member),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) => has_wildcard_super(ty),
                _ => false,
            }
        }
        let has_own_params = declarations
            .iter()
            .any(|m| !self.declared_function_type_parameters(m).is_empty());
        let has_poly_arg = poly.iter().any(Option::is_some);
        let has_contravariant_ctor = target.is_some()
            && declarations
                .iter()
                .any(|m| m.params.iter().any(has_wildcard_super));
        if self.local_class(&owner).is_some()
            || (!has_own_params && !has_poly_arg && !has_contravariant_ctor)
        {
            return None;
        }
        let mut selected_descriptor: Option<String> = None;
        let mut final_solution = None;
        // Applicability and most-specific selection precede target-type
        // constraints. A failed result constraint must not cause fallback to
        // an Object overload that javac did not select (JLS 18.5.1/18.5.2).
        for context in std::iter::once(None).chain(target.map(Some)) {
            let mut candidates = Vec::new();
            let mut solutions = HashMap::new();
            for declaration in &declarations {
                if selected_descriptor
                    .as_ref()
                    .is_some_and(|descriptor| *descriptor != declaration.descriptor)
                {
                    continue;
                }
                let mut parameters = class_parameters.clone();
                parameters.extend(self.declared_function_type_parameters(&declaration));
                let Some(aliases) = freshen(&mut parameters, invocation) else {
                    continue;
                };
                let receiver = self.type_bindings_for_member(site, &owner);
                let receiver = receiver
                    .into_iter()
                    .filter(|(id, _)| !class_parameters.iter().any(|p| p.id == *id))
                    .collect::<HashMap<_, _>>();
                let substitute = |ty: &Ty| {
                    crate::ty::generic::substitute(
                        &crate::ty::generic::substitute(ty, &receiver),
                        &aliases,
                    )
                };
                for parameter in &mut parameters {
                    parameter.bounds = parameter
                        .bounds
                        .iter()
                        .map(|ty| crate::ty::generic::substitute(ty, &receiver))
                        .collect();
                }
                let mut method = declaration.clone();
                method.params = method.params.iter().map(substitute).collect();
                let result = Ty::Applied(
                    Ustr::from(&owner),
                    class_parameters
                        .iter()
                        .map(|p| aliases[&p.id].clone())
                        .collect(),
                );
                let mut inputs = arguments.to_vec();
                let mut inner_parameters = Vec::new();
                let mut inner_constraints = Vec::new();
                let mut invocations = vec![None; arguments.len()];
                let mut eligible = true;
                for (index, call) in poly.iter().enumerate() {
                    let Some(call) = call else {
                        continue;
                    };
                    let mut own = self.function_type_parameters(&call.receiver, &call.method);
                    let Some(renaming) = freshen(&mut own, call.invocation) else {
                        eligible = false;
                        break;
                    };
                    let Some(mut raw) =
                        self.declared_methods(&call.method.owner)
                            .into_iter()
                            .find(|m| {
                                m.name == call.method.name && m.descriptor == call.method.descriptor
                            })
                    else {
                        eligible = false;
                        break;
                    };
                    let context = self.type_bindings_for_member(&call.receiver, &raw.owner);
                    let substitute = |ty: &Ty| {
                        crate::ty::generic::substitute(
                            &crate::ty::generic::substitute(ty, &context),
                            &renaming,
                        )
                    };
                    raw.params = raw.params.iter().map(substitute).collect();
                    raw.return_ty = substitute(&raw.return_ty);
                    inputs[index] = raw.return_ty.clone();
                    for (formal, actual) in raw
                        .argument_types(self, &call.arguments)
                        .into_iter()
                        .zip(&call.arguments)
                    {
                        inner_constraints.push((actual.clone(), formal));
                    }
                    invocations[index] = Some(raw);
                    inner_parameters.extend(own);
                }
                if !eligible {
                    continue;
                }
                parameters.extend(inner_parameters);
                let mut constraints = Constraints::new(self, &parameters);
                for (actual, formal) in inner_constraints {
                    constraints.add(actual, formal, false);
                }
                if method.params.len() != arguments.len() && !method.is_varargs {
                    continue;
                }
                for (formal, actual) in method
                    .argument_types(self, &inputs)
                    .into_iter()
                    .zip(&inputs)
                {
                    constraints.add(actual.clone(), formal, false);
                }
                if let Some(target) = context {
                    constraints.add(result.clone(), target.clone(), false);
                }
                let bindings = match constraints.solution() {
                    Ok(bindings) => bindings,
                    Err(InferenceFailure::Incompatible) if selected_descriptor.is_some() => {
                        return Some(ConstructorInference::Rejected);
                    }
                    // An unsupported candidate can still be more specific.
                    // It cannot be discarded in favor of a known fallback.
                    Err(InferenceFailure::Unknown) => return None,
                    Err(InferenceFailure::Incompatible) => continue,
                };
                let result = crate::ty::generic::substitute(&result, &bindings);
                if !closed_in_context(&result, proper)
                    || self.type_argument_error(&result).is_some()
                {
                    continue;
                }
                let inferred = inputs
                    .iter()
                    .map(|ty| crate::ty::generic::substitute(ty, &bindings))
                    .collect::<Vec<_>>();
                if !inferred.iter().all(|ty| closed_in_context(ty, proper)) {
                    continue;
                }
                method.params = method
                    .params
                    .iter()
                    .map(|ty| crate::ty::generic::substitute(ty, &bindings))
                    .collect();
                for invocation in invocations.iter_mut().flatten() {
                    invocation.params = invocation
                        .params
                        .iter()
                        .map(|ty| crate::ty::generic::substitute(ty, &bindings))
                        .collect();
                    invocation.return_ty =
                        crate::ty::generic::substitute(&invocation.return_ty, &bindings);
                }
                let Some(score) = method_match_score(self, &method, &inferred) else {
                    continue;
                };
                let descriptor = method.descriptor.clone();
                candidates.push(MethodCandidate {
                    method,
                    score,
                    reference_args: inferred.iter().map(functional_argument).collect(),
                });
                solutions.insert(
                    descriptor,
                    ConstructorSolution {
                        site: result,
                        arguments: inferred,
                        invocations,
                    },
                );
            }
            let selected = select_best_method_candidate(self, candidates)?.method;
            let solution = solutions.remove(&selected.descriptor)?;
            selected_descriptor = Some(selected.descriptor.clone());
            final_solution = Some(solution);
        }
        let solution = final_solution?;
        let selected_descriptor = selected_descriptor?;
        // The normal attribution and emission paths must select this same JVM
        // declaration. Never use inference to install a different descriptor.
        let resolved = self.resolve_constructor_for_type(&solution.site, &solution.arguments)?;
        if resolved.descriptor != selected_descriptor
            || self
                .inferred_type_argument_error(&resolved, &solution.site, &solution.arguments)
                .is_some()
        {
            return None;
        }
        for (index, call) in poly.iter().enumerate() {
            if let Some(call) = call {
                let result = self.method_return_for_target_with_scope(
                    &call.method,
                    &call.receiver,
                    &call.arguments,
                    &solution.arguments[index],
                    None,
                    proper,
                )?;
                if !same_type(&result, &solution.arguments[index]) {
                    return None;
                }
            }
        }
        Some(ConstructorInference::Solved(solution))
    }
}

fn closed_in_context(ty: &Ty, proper: &HashSet<TypeVariableId>) -> bool {
    match ty {
        Ty::TypeVar(id, _) => proper.contains(id) || id.is_capture(),
        Ty::Enclosed(outer, member) => {
            closed_in_context(outer, proper) && closed_in_context(member, proper)
        }
        Ty::Applied(_, args) | Ty::Intersection(args) => {
            args.iter().all(|ty| closed_in_context(ty, proper))
        }
        Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => {
            closed_in_context(ty, proper)
        }
        Ty::DeferredInvocation(_) | Ty::Functional(_) | Ty::MethodReference(..) => false,
        _ => true,
    }
}
