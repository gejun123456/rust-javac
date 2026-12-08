use crate::hir::{BinaryOp, Body, Expr, ExprId, UnaryOp};
use crate::ty::Ty;
use crate::ty::check::numeric_promotion;
use ustr::Ustr;

#[derive(Default)]
struct InvocationArgumentMemo {
    depth: usize,
    views: std::collections::HashMap<(usize, usize, ExprId), Ty>,
    expr_types: std::collections::HashMap<(usize, usize, ExprId), Ty>,
}
thread_local! {
    static INVOCATION_ARGUMENTS: std::cell::RefCell<InvocationArgumentMemo> = Default::default();
}
pub(crate) struct InvocationArgumentQuery;
impl InvocationArgumentQuery {
    pub(crate) fn enter() -> Self {
        INVOCATION_ARGUMENTS.with(|memo| {
            let mut memo = memo.borrow_mut();
            if memo.depth == 0 {
                memo.views.clear();
                memo.expr_types.clear();
            }
            memo.depth += 1;
        });
        Self
    }
}
impl Drop for InvocationArgumentQuery {
    fn drop(&mut self) {
        INVOCATION_ARGUMENTS.with(|memo| {
            let mut memo = memo.borrow_mut();
            memo.depth -= 1;
            if memo.depth == 0 {
                memo.views.clear();
                memo.expr_types.clear();
            }
        });
    }
}

pub trait TypeEnvironment {
    fn class_catalog(&self) -> Option<&crate::call_resolver::ClassCatalog> { None }
    fn capture_type(&self, ty: Ty, _scope: usize, _expression: ExprId) -> Ty { ty }
    fn refine_call(&self, _receiver: Option<&Ty>, _static_call: bool, _name: &str,
        _arguments: &[Ty], _originals: &[Ty], result: Ty) -> Ty { result }
    fn least_upper_bound(&self, left: &Ty, right: &Ty) -> Ty {
        if left == right {
            left.clone()
        } else {
            Ty::object()
        }
    }

    fn reference_arity(&self, _reference: &crate::hir::LambdaReference) -> Option<usize> {
        None
    }
    fn reference_exact(&self, _reference: &crate::hir::LambdaReference) -> bool {
        false
    }
    fn reference_returns_primitive(&self, _reference: &crate::hir::LambdaReference) -> Option<bool> { None }
    fn reference_returns_void(&self, _reference: &crate::hir::LambdaReference) -> Option<bool> {
        None
    }
    fn cached_expr_ty(&self, _expr: ExprId) -> Option<Ty> {
        None
    }
    fn cache_expr_ty(&self, _expr: ExprId, _ty: &Ty) {}
    fn memoize_query_expr_ty(&self) -> bool {
        false
    }
    fn local_ty(&self, name: Ustr) -> Option<Ty>;

    fn field_ty(&self, name: Ustr) -> Option<Ty>;

    fn resolve_static_field(&self, owner: &str, name: &str) -> Option<Ty>;
    fn resolve_instance_field(&self, _receiver: &Ty, _name: &str) -> Option<Ty> {
        None
    }

    fn resolve_instance_method(&self, receiver: &Ty, name: &str, args: &[Ty]) -> Option<Ty>;

    fn resolve_static_method(&self, _owner: &str, _name: &str, _args: &[Ty]) -> Option<Ty> {
        None
    }

    fn resolve_current_method(&self, _name: Ustr, _args: &[Ty]) -> Option<Ty> {
        None
    }

    fn this_ty(&self) -> Ty {
        Ty::object()
    }

    fn super_ty(&self) -> Ty {
        Ty::object()
    }
}

pub fn expr_ty(env: &impl TypeEnvironment, body: &Body, expr_id: ExprId) -> Ty {
    let _query = InvocationArgumentQuery::enter();
    let ty = uncaptured_expr_ty(env, body, expr_id);
    let ty = if ty.contains_deferred_invocation() { ty.standalone_type() } else { ty };
    env.capture_type(ty, std::sync::Arc::as_ptr(&body.capture_scope) as usize, expr_id)
}

pub(crate) fn invocation_argument_ty(env: &impl TypeEnvironment, body: &Body, mut expression: ExprId) -> Ty {
    let _query = InvocationArgumentQuery::enter();
    while let Expr::Parens(inner) = body.exprs[expression] { expression = inner; }
    if needs_deferred_invocation(body, expression)
        || matches!(body.exprs[expression], Expr::MethodCall { .. })
    {
        return cached_invocation_argument_ty(env, body, expression);
    }
    uncached_invocation_argument_ty(env, body, expression)
}

/// Preserve nested poly invocations while adapting an already selected call
/// to its assignment target. Overload applicability keeps its existing view.
pub(crate) fn target_argument_ty(env: &impl TypeEnvironment, body: &Body, mut expression: ExprId) -> Ty {
    while let Expr::Parens(inner) = body.exprs[expression] { expression = inner; }
    let standalone = expr_ty(env, body, expression);
    // This is final adaptation, so retain attributed implicit-lambda bodies.
    // Their applicability-only view deliberately discards result constraints.
    if needs_deferred_invocation(body, expression) { return standalone; }
    deferred_invocation_argument(env, body, expression, &standalone, true, false).unwrap_or(standalone)
}

fn cached_invocation_argument_ty(env: &impl TypeEnvironment, body: &Body, expression: ExprId) -> Ty {
    // A standalone type and its applicability view visit the same inner calls.
    // Share those views only within this read-only query and lexical scope.
    let _query = InvocationArgumentQuery::enter();
    let key = (body as *const Body as usize, env as *const _ as usize, expression);
    if let Some(view) = INVOCATION_ARGUMENTS.with(|memo| memo.borrow().views.get(&key).cloned()) { return view; }
    let view = uncached_invocation_argument_ty(env, body, expression);
    INVOCATION_ARGUMENTS.with(|memo| memo.borrow_mut().views.insert(key, view.clone()));
    view
}

fn poly_lambda_ty(env: &impl TypeEnvironment, body: &Body, expr: &Expr) -> Option<Ty> {
    let Expr::Lambda { params, body: lambda_body, reference, .. } = expr else {
        return None;
    };
    Some(if let Some(reference) = reference {
        Ty::MethodReference(
            env.reference_exact(reference),
            env.reference_returns_void(reference),
            env.reference_arity(reference),
            env.reference_returns_primitive(reference),
            compute_reference_candidates(env, body, reference),
        )
    } else {
        Ty::Functional(Box::new({
            let mut shape = lambda_shape(
                env,
                body,
                params.len(),
                params.iter().all(|param| param.explicit_ty),
                lambda_body,
            );
            if !params.is_empty() && params.iter().all(|param| param.explicit_ty) {
                shape.param_types = params
                    .iter()
                    .map(|param| param.ty.clone())
                    .collect::<Option<Vec<_>>>()
                    .map(Vec::into_boxed_slice);
            }
            shape
        }))
    })
}

fn uncached_invocation_argument_ty(env: &impl TypeEnvironment, body: &Body, mut expression: ExprId) -> Ty {
    while let Expr::Parens(inner) = body.exprs[expression] { expression = inner; }
    let mut standalone = expr_ty(env, body, expression);
    if matches!(&standalone, Ty::TypeVar(id, bounds)
        if !standalone.is_capture()
            && matches!(id.key(), crate::ty::TypeVariableKey::Method { .. })
            && bounds.iter().all(|b| *b == Ty::object()))
        && let Some(poly) = poly_lambda_ty(env, body, &body.exprs[expression])
    {
        return poly;
    }
    if standalone.is_capture() && let Some(catalog) = env.class_catalog() {
        standalone = catalog.capture_invocation_argument(standalone,
            std::sync::Arc::as_ptr(&body.capture_scope) as usize, expression);
    }
    let open_method_result = matches!(&body.exprs[expression], Expr::MethodCall { .. })
        && !body.explicit_type_arguments.contains_key(&expression)
        && matches!(&standalone, Ty::TypeVar(id, _)
            if !standalone.is_capture()
                && matches!(id.key(), crate::ty::TypeVariableKey::Method { .. })
                && !body.declared_type_variables.contains(id));
    if (needs_deferred_invocation(body, expression) || open_method_result)
        && let Some(deferred) = deferred_invocation_argument(env, body, expression, &standalone, false, open_method_result)
    { return deferred; }
    if let Expr::Ternary { then_expr, else_expr, .. } = body.exprs[expression]
        && !(boolean_or_numeric(env, body, then_expr) && boolean_or_numeric(env, body, else_expr))
    {
        // Poly branches share their target constraints; do not turn their
        // standalone LUB wildcard into one rigid capture before solving them.
        return Ty::Conditional(Box::new(uncaptured_expr_ty(env, body, expression)), vec![
            conditional_argument_ty(env, body, then_expr), conditional_argument_ty(env, body, else_expr)]);
    }
    standalone
}

fn needs_deferred_invocation(body: &Body, expression: ExprId) -> bool {
    if body.explicit_type_arguments.contains_key(&expression) { return false; }
    match &body.exprs[expression] {
        Expr::Lambda { params, reference: None, .. } => !params.is_empty() && params.iter().any(|parameter| !parameter.explicit_ty),
        Expr::MethodCall { args, .. } => args.iter().any(|argument| needs_deferred_invocation(body, *argument)),
        Expr::Ternary { then_expr, else_expr, .. } => needs_deferred_invocation(body, *then_expr)
            || needs_deferred_invocation(body, *else_expr),
        Expr::Parens(inner) => needs_deferred_invocation(body, *inner),
        _ => false,
    }
}

fn deferred_invocation_argument(env: &impl TypeEnvironment, body: &Body, expression: ExprId, standalone: &Ty, contextual: bool, open_result: bool) -> Option<Ty> {
    if body.explicit_type_arguments.contains_key(&expression) { return None; }
    let Expr::MethodCall { target, method, args } = &body.exprs[expression] else { return None; };
    let catalog = env.class_catalog()?;
    let mut deferred = contextual || open_result;
    let arguments = args.iter().map(|argument| {
        let mut argument = *argument;
        while let Expr::Parens(inner) = body.exprs[argument] { argument = inner; }
        if let Expr::Lambda { params, body: lambda_body, reference: None, .. } = &body.exprs[argument]
            && !params.is_empty() && params.iter().any(|parameter| !parameter.explicit_ty)
        {
            deferred = true;
            let mut shape = lambda_shape_inner(env, body, params.len(), false, lambda_body, false);
            shape.structural = false;
            shape.primitive_result = None;
            shape.result_types = None;
            shape.result_constant_ints = None;
            Ty::Functional(Box::new(shape))
        } else {
            let ty = if contextual { target_argument_ty(env, body, argument) }
                else { invocation_argument_ty(env, body, argument) };
            deferred |= ty.contains_deferred_invocation();
            ty
        }
    }).collect::<Vec<_>>();
    if !deferred { return None; }
    let receiver = target.map(|target| expr_ty(env, body, target)).unwrap_or_else(|| env.this_ty());
    // A final target checks the original selected declaration; contextual
    // argument views must not choose a different nested overload.
    let original_arguments = contextual.then(|| args.iter()
        .map(|argument| invocation_argument_ty(env, body, *argument)).collect::<Vec<_>>());
    let lookup_arguments = original_arguments.as_deref().unwrap_or(&arguments);
    let reference = if let Some(owner) = target.and_then(|target| static_class_name(body, target)) {
        catalog.resolve_static_method(owner, method.as_str(), lookup_arguments)
    } else if target.is_none() {
        match catalog.lookup_unqualified_method(&receiver, method.as_str(), lookup_arguments) {
            Ok(Some(method)) => Some(method),
            Err(()) => return None,
            Ok(None) => catalog.enclosing_method(&receiver.internal_name(), method.as_str(), lookup_arguments),
        }
    } else {
        catalog.resolve_instance_method(&receiver, method.as_str(), lookup_arguments)
            .or_else(|| catalog.resolve_static_method(&receiver.internal_name(), method.as_str(), lookup_arguments))
            .or_else(|| catalog.enclosing_method(&receiver.internal_name(), method.as_str(), lookup_arguments))
    }?;
    let variables = catalog.method_type_param_names(&reference);
    if variables.is_empty() { return None; }
    let raw = catalog.methods_on_owner(&reference.owner, &reference.name)?.into_iter()
        .find(|raw| raw.descriptor == reference.descriptor)?;
    let raw = catalog.instantiate(raw, Some(&receiver), &[]);
    let mut bindings = std::collections::HashMap::new();
    for (formal, actual) in raw.argument_types(catalog, &arguments).iter().zip(&arguments) {
        if actual.contains_deferred_invocation() && !proper(body, actual) { continue; }
        crate::ty::generic::bind(formal, actual, &mut bindings);
        if let Ty::TypeVar(name, _) = formal && variables.contains(name) && formal == actual
            && body.declared_type_variables.contains(name)
        { bindings.insert(*name, actual.clone()); }
    }
    fn proper(body: &Body, ty: &Ty) -> bool {
        match ty {
            Ty::TypeVar(name, _) => ty.is_capture() || body.declared_type_variables.contains(name),
            Ty::DeferredInvocation(call) => call.pertinent_result.is_some(),
            Ty::Conditional(_, branches) => branches.iter().all(|branch| proper(body, branch)),
            Ty::Enclosed(outer, member) => proper(body, outer) && proper(body, member),
            Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(|arg| proper(body, arg)),
            Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => proper(body, ty),
            Ty::Functional(_) | Ty::MethodReference(..) => false,
            _ => true,
        }
    }
    fn fixed(body: &Body, ty: &Ty, variables: &[crate::ty::TypeVariableId], bindings: &std::collections::HashMap<crate::ty::TypeVariableId, Ty>) -> bool {
        match ty {
            Ty::TypeVar(name, _) if variables.contains(name) => bindings.get(name).is_some_and(|ty| proper(body, ty)),
            Ty::Enclosed(outer, member) => fixed(body, outer, variables, bindings) && fixed(body, member, variables, bindings),
            Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(|arg| fixed(body, arg, variables, bindings)),
            Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => fixed(body, ty, variables, bindings),
            _ => proper(body, ty),
        }
    }
    fn pertinent(ty: &Ty) -> Ty {
        match ty {
            Ty::DeferredInvocation(call) => call.pertinent_result.as_ref().map(|ty| pertinent(ty)).unwrap_or_else(|| ty.clone()),
            Ty::Conditional(standalone, _) => pertinent(standalone),
            Ty::Enclosed(outer, member) => Ty::enclosed(pertinent(outer), pertinent(member)),
            Ty::Applied(owner, args) => Ty::Applied(*owner, args.iter().map(pertinent).collect()),
            Ty::Array(ty) => Ty::Array(Box::new(pertinent(ty))),
            other => other.clone(),
        }
    }
    let pertinent_result = fixed(body, &raw.return_ty, &variables, &bindings)
        .then(|| Box::new(pertinent(&reference.return_ty)));
    let pertinent_parameters = reference.params.iter().map(pertinent).collect();
    Some(Ty::DeferredInvocation(Box::new(crate::ty::types::DeferredInvocation {
        assignment_context: contextual,
        standalone: Box::new(standalone.clone()), receiver: Box::new(receiver),
        owner: Ustr::from(&reference.owner), name: Ustr::from(&reference.name),
        descriptor: Ustr::from(&reference.descriptor), arguments, pertinent_result, pertinent_parameters,
    })))
}

fn conditional_argument_ty(env: &impl TypeEnvironment, body: &Body, mut expression: ExprId) -> Ty {
    while let Expr::Parens(inner) = body.exprs[expression] { expression = inner; }
    if let Expr::Lambda { reference: Some(reference), .. } = &body.exprs[expression]
        && let Some((parameters, result)) = reference_signature(env, body, reference, None)
    {
        fn proper(ty: &Ty) -> bool {
            match ty {
                Ty::TypeVar(..) | Ty::Functional(_) | Ty::MethodReference(..) | Ty::Conditional(..) | Ty::DeferredInvocation(_) => false,
                Ty::Enclosed(outer, member) => proper(outer) && proper(member),
                Ty::Applied(_, args) | Ty::Intersection(args) => args.iter().all(proper),
                Ty::Array(ty) | Ty::Wildcard(Some(ty)) | Ty::WildcardSuper(ty) => proper(ty),
                _ => true,
            }
        }
        if proper(&result) {
            return Ty::Functional(Box::new(crate::ty::types::FunctionalShape {
                arity: parameters.len(), void_compatible: true, value_compatible: result != Ty::Void,
                structural: true, primitive_result: Some(result.is_primitive()),
                param_types: None,
                result_types: (result != Ty::Void).then(|| vec![result].into_boxed_slice()),
                result_constant_ints: None,
            }));
        }
    }
    invocation_argument_ty(env, body, expression)
}

/// Candidate signatures for a method/constructor reference used during overload
/// applicability checks (arity and non-type-variable parameter/return checks).
pub(crate) fn compute_reference_candidates(
    env: &impl TypeEnvironment,
    body: &Body,
    reference: &crate::hir::LambdaReference,
) -> Option<Box<[crate::ty::types::MethodReferenceCandidate]>> {
    use crate::classfile::{ACC_BRIDGE, ACC_STATIC, ACC_SYNTHETIC};
    use crate::hir::LambdaReference;
    use crate::ty::types::MethodReferenceCandidate;
    let catalog = env.class_catalog()?;
    let (receiver, methods, unbound, constructor) = match reference {
        LambdaReference::BoundMethod { receiver, method, .. } => {
            let receiver = expr_ty(env, body, *receiver);
            if matches!(receiver, Ty::Array(_)) && method == "clone" {
                return Some(Box::new([MethodReferenceCandidate {
                    params: Box::new([]),
                    return_ty: receiver,
                    is_varargs: false,
                }]));
            }
            let methods = catalog.methods_in_hierarchy(&receiver.internal_name(), method.as_str());
            (receiver, methods, false, false)
        }
        LambdaReference::TypeMethod { owner, method } => {
            if matches!(owner, Ty::Array(_)) && method == "clone" {
                return Some(Box::new([MethodReferenceCandidate {
                    params: Box::new([owner.clone()]),
                    return_ty: owner.clone(),
                    is_varargs: false,
                }]));
            }
            let methods = catalog.methods_in_hierarchy(&owner.internal_name(), method.as_str());
            (owner.clone(), methods, true, false)
        }
        LambdaReference::Constructor(owner) => {
            let methods = catalog.declared_methods(&owner.internal_name()).into_iter()
                .filter(|m| m.name == "<init>" && m.access_flags & ACC_SYNTHETIC == 0)
                .collect::<Vec<_>>();
            if methods.is_empty() {
                return Some(Box::new([MethodReferenceCandidate {
                    params: Box::new([]),
                    return_ty: owner.clone(),
                    is_varargs: false,
                }]));
            }
            (owner.clone(), methods, false, true)
        }
        LambdaReference::ArrayConstructor(owner) => {
            return Some(Box::new([MethodReferenceCandidate {
                params: Box::new([Ty::Int]),
                return_ty: owner.clone(),
                is_varargs: false,
            }]));
        }
    };
    let mut candidates = Vec::new();
    for m in methods {
        if m.access_flags & (ACC_BRIDGE | ACC_SYNTHETIC) != 0 {
            continue;
        }
        let is_static = m.access_flags & ACC_STATIC != 0;
        if !unbound && !constructor && is_static {
            continue;
        }
        let hidden = if constructor { catalog.local_class(&m.owner) } else { None };
        let receiver_bindings = if !is_static || constructor {
            catalog.type_bindings_for_member(&receiver, &m.owner)
        } else {
            Default::default()
        };
        let method_params = catalog.method_type_param_names(&m);
        let bindings = receiver_bindings.into_iter()
            .filter(|(id, _)| !method_params.contains(id))
            .collect();
        let mut params = m.params.iter()
            .map(|p| crate::ty::generic::substitute(p, &bindings))
            .collect::<Vec<_>>();
        if let Some(hidden) = hidden {
            let prefix = usize::from(hidden.captures_enclosing_this);
            let suffix = hidden.captured_locals.len();
            if params.len() < prefix + suffix {
                continue;
            }
            params = params[prefix..params.len() - suffix].to_vec();
        }
        if unbound && !is_static {
            params.insert(0, receiver.clone());
        }
        let return_ty = if constructor {
            receiver.clone()
        } else {
            crate::ty::generic::substitute(&m.return_ty, &bindings)
        };
        candidates.push(MethodReferenceCandidate {
            params: params.into_boxed_slice(),
            return_ty,
            is_varargs: m.is_varargs,
        });
    }
    (!candidates.is_empty()).then(|| candidates.into_boxed_slice())
}

/// An exact reference's declaration signature, independent of any provisional
/// lambda target. Raw generic receivers, generic methods and varargs need their
/// target's input constraints first and cannot supply this hint.
pub(crate) fn reference_signature(
    env: &impl TypeEnvironment,
    body: &Body,
    reference: &crate::hir::LambdaReference,
    arity: Option<usize>,
) -> Option<(Vec<Ty>, Ty)> {
    use crate::classfile::{ACC_BRIDGE, ACC_STATIC};
    use crate::hir::LambdaReference;
    let catalog = env.class_catalog()?;
    let (receiver, methods, unbound, constructor) = match reference {
        LambdaReference::BoundMethod { receiver, method, .. } => {
            let receiver = expr_ty(env, body, *receiver);
            if matches!(receiver, Ty::Array(_)) && method == "clone" {
                return arity.is_none_or(|arity| arity == 0).then(|| (vec![], receiver));
            }
            let methods = catalog.methods_in_hierarchy(&receiver.internal_name(), method.as_str());
            if method == "getClass" && methods.iter().all(|method| method.owner == "java/lang/Object")
                && let Some(method) = catalog.resolve_instance_method(&receiver, "getClass", &[])
            {
                return arity.is_none_or(|arity| arity == 0).then(|| (vec![], method.return_ty));
            }
            (receiver, methods, false, false)
        }
        LambdaReference::TypeMethod { owner, method } => {
            if matches!(owner, Ty::Array(_)) && method == "clone" {
                return arity.is_none_or(|arity| arity == 1).then(|| (vec![owner.clone()], owner.clone()));
            }
            if matches!(owner, Ty::Class(_)) && !catalog.class_type_parameters(&owner.internal_name()).is_empty() { return None; }
            let methods = catalog.methods_in_hierarchy(&owner.internal_name(), method.as_str());
            if method == "getClass" && methods.iter().all(|method| method.owner == "java/lang/Object")
                && let Some(method) = catalog.resolve_instance_method(owner, "getClass", &[])
            {
                return arity.is_none_or(|arity| arity == 1).then(|| (vec![owner.clone()], method.return_ty));
            }
            (owner.clone(), methods, true, false)
        }
        LambdaReference::Constructor(owner) => {
            if matches!(owner, Ty::Class(_)) && !catalog.class_type_parameters(&owner.internal_name()).is_empty() { return None; }
            let methods = catalog.declared_methods(&owner.internal_name()).into_iter()
                .filter(|method| method.name == "<init>").collect::<Vec<_>>();
            if methods.is_empty() && arity.is_none_or(|arity| arity == 0) { return Some((vec![], owner.clone())); }
            (owner.clone(), methods, false, true)
        }
        LambdaReference::ArrayConstructor(owner) => {
            return arity.is_none_or(|arity| arity == 1).then(|| (vec![Ty::Int], owner.clone()));
        }
    };
    let mut descriptors = std::collections::HashSet::new();
    for method in methods.iter().filter(|method| method.access_flags & ACC_BRIDGE == 0) {
        if method.is_varargs { return None; }
        descriptors.insert(method.descriptor.split(')').next().unwrap_or(&method.descriptor));
    }
    if descriptors.len() != 1 { return None; }
    let mut signatures = Vec::new();
    for method in methods {
        if method.access_flags & ACC_BRIDGE != 0 || method.is_varargs
            || !catalog.method_type_param_names(&method).is_empty() { continue; }
        let is_static = method.access_flags & ACC_STATIC != 0;
        if !unbound && !constructor && is_static { continue; }
        let hidden = if constructor { catalog.local_class(&method.owner) } else { None };
        let method = catalog.instantiate(method, Some(&receiver), &[]);
        let mut parameters = method.params;
        if let Some(hidden) = hidden {
            let prefix = usize::from(hidden.captures_enclosing_this);
            let suffix = hidden.captured_locals.len();
            if parameters.len() < prefix + suffix { continue; }
            parameters = parameters[prefix..parameters.len() - suffix].to_vec();
        }
        if unbound && !is_static { parameters.insert(0, receiver.clone()); }
        if arity.is_some_and(|arity| parameters.len() != arity) { continue; }
        let result = if constructor { receiver.clone() } else { method.return_ty };
        let signature = (parameters, result);
        if !signatures.contains(&signature) { signatures.push(signature); }
    }
    (signatures.len() == 1).then(|| signatures.pop().unwrap())
}

fn boolean_or_numeric(env: &impl TypeEnvironment, body: &Body, expression: ExprId) -> bool {
    match &body.exprs[expression] {
        Expr::Parens(inner) => return boolean_or_numeric(env, body, *inner),
        Expr::Ternary { then_expr, else_expr, .. } => return boolean_or_numeric(env, body, *then_expr)
            && boolean_or_numeric(env, body, *else_expr),
        Expr::NullLiteral => return true,
        _ => {},
    }
    let mut ty = expr_ty(env, body, expression);
    if let Expr::MethodCall { target, method, args } = &body.exprs[expression]
        && let Some(catalog) = env.class_catalog()
    {
        let arguments = args.iter().map(|argument| expr_ty(env, body, *argument)).collect::<Vec<_>>();
        let receiver = target.map(|target| expr_ty(env, body, target)).unwrap_or_else(|| env.this_ty());
        let reference = if let Some(owner) = target.and_then(|target| static_class_name(body, target)) {
            catalog.resolve_static_method(owner, method.as_str(), &arguments)
        } else {
            catalog.resolve_instance_method(&receiver, method.as_str(), &arguments)
                .or_else(|| catalog.resolve_static_method(&receiver.internal_name(), method.as_str(), &arguments))
        };
        if let Some(reference) = reference
            && let Some(raw) = catalog.methods_on_owner(&reference.owner, &reference.name).unwrap_or_default()
                .into_iter().find(|raw| raw.descriptor == reference.descriptor)
        {
            // Member substitution keeps receiver arguments, while an empty
            // inference input leaves the method's declared result variables.
            ty = catalog.instantiate(raw, Some(&receiver), &[]).return_ty;
        }
    }
    !matches!(ty, Ty::TypeVar(..)) && (ty.is_primitive() || crate::ty::check::unboxing_type(&ty).is_some())
}

pub(crate) fn variable_ty(env: &impl TypeEnvironment, body: &Body, mut expr_id: ExprId) -> Ty {
    while let Expr::Parens(inner) = body.exprs[expr_id] { expr_id = inner; }
    uncaptured_expr_ty(env, body, expr_id)
}

pub(crate) fn argument_view(env: &impl TypeEnvironment, body: &Body, expression: ExprId, captured: &Ty) -> Ty {
    if matches!(captured, Ty::Applied(_, arguments) if arguments.iter().any(Ty::is_capture)) {
        variable_ty(env, body, expression)
    } else { captured.clone() }
}

fn uncaptured_expr_ty(env: &impl TypeEnvironment, body: &Body, expr_id: ExprId) -> Ty {
    if let Some(result) = body.signature_polymorphic_results.get(&expr_id) { return result.clone(); }
    if let Some(ty) = env.cached_expr_ty(expr_id) {
        return ty;
    }
    if let Some(ty) = body.expr_types.get(&expr_id) {
        return ty.clone();
    }
    let query_key = env
        .memoize_query_expr_ty()
        .then_some((body as *const Body as usize, env as *const _ as usize, expr_id));
    if let Some(key) = query_key
        && let Some(ty) = INVOCATION_ARGUMENTS.with(|memo| {
            let memo = memo.borrow();
            (memo.depth > 0).then(|| memo.expr_types.get(&key).cloned()).flatten()
        })
    {
        return ty;
    }
    // Binary chains can contain hundreds of nodes. Do not reserve the large
    // general-expression match frame at each recursive operand.
    let ty = match &body.exprs[expr_id] {
        Expr::Binary { op, left, right } => binary_expr_ty(env, body, op, *left, *right),
        _ => uncached_expr_ty(env, body, expr_id),
    };
    if let Some(key) = query_key {
        INVOCATION_ARGUMENTS.with(|memo| {
            let mut memo = memo.borrow_mut();
            if memo.depth > 0 {
                memo.expr_types.insert(key, ty.clone());
            }
        });
    }
    env.cache_expr_ty(expr_id, &ty);
    ty
}

fn uncached_expr_ty(env: &impl TypeEnvironment, body: &Body, expr_id: ExprId) -> Ty {
    match &body.exprs[expr_id] {
        Expr::Ident(name) => env
            .local_ty(*name)
            .or_else(|| env.field_ty(*name))
            .unwrap_or(Ty::Int),
        Expr::EnclosingThis(ty) | Expr::QualifiedThis(ty) => ty.clone(),
        Expr::QualifiedSuper { super_ty, .. } => super_ty.clone(),
        Expr::This => env.this_ty(),
        Expr::Super => env.super_ty(),
        Expr::ClassName(name) => Ty::Class(*name),
        Expr::ClassLiteral(ty) => Ty::Applied(
            Ustr::from("java/lang/Class"),
            vec![if *ty == Ty::Void {
                Ty::class("java/lang/Void")
            } else {
                crate::ty::check::boxing_type(ty).unwrap_or_else(|| ty.clone())
            }],
        ),
        Expr::ConstructorCall { .. } => Ty::Void,
        Expr::FieldAccess { target, field } => {
            if field.as_str() == "length"
                && matches!(expr_ty(env, body, *target).erasure(), Ty::Array(_))
            {
                return Ty::Int;
            }
            if let Some(owner) = static_class_name(body, *target)
                && let Some(ty) = env.resolve_static_field(owner, field.as_str())
            {
                return ty;
            }
            if is_current_instance(body, *target)
                && let Some(ty) = env.field_ty(*field)
            {
                return ty;
            }
            let receiver = expr_ty(env, body, *target);
            let receiver = if receiver.is_capture() {
                fn upper(ty: &Ty, active: &mut std::collections::HashSet<crate::ty::TypeVariableId>) -> Ty {
                    match ty {
                        Ty::TypeVar(name, bounds) if !bounds.is_empty() && active.insert(*name) => {
                            let bounds = bounds.iter().filter(|bound| !matches!(bound, Ty::WildcardSuper(_)))
                                .map(|bound| upper(bound, active)).collect::<Vec<_>>();
                            active.remove(name);
                            if bounds.len() == 1 { bounds.into_iter().next().unwrap() }
                            else { Ty::Intersection(bounds) }
                        }
                        other => other.clone(),
                    }
                }
                // Selecting a field through CAP uses capture(skipTypeVars(CAP)).
                // Preserve the expression's CAP identity; only its member lookup
                // site gets fresh captures of wildcards in the upper bound.
                env.capture_type(upper(&receiver, &mut std::collections::HashSet::new()),
                    std::sync::Arc::as_ptr(&body.capture_scope) as usize, *target)
            } else { receiver };
            if let Some(ty) = env.resolve_instance_field(&receiver, field.as_str()) {
                return ty;
            }
            intrinsic_expr_ty(env, body, expr_id)
        }
        Expr::MethodCall {
            target,
            method,
            args,
        } => {
            let arg_types = args
                .iter()
                .map(|arg| invocation_argument_ty(env, body, *arg))
                .collect::<Vec<_>>();
            let original_types = args.iter().zip(&arg_types).map(|(argument, ty)| argument_view(env, body, *argument, ty)).collect::<Vec<_>>();
            if let Some(target) = target {
                if let Some(owner) = static_class_name(body, *target)
                    && let Some(return_ty) =
                        env.resolve_static_method(owner, method.as_str(), &arg_types)
                {
                    return env.refine_call(Some(&Ty::class(owner)), true, method.as_str(), &arg_types, &original_types, return_ty);
                }
                let receiver = expr_ty(env, body, *target);
                if let Some(return_ty) =
                    env.resolve_instance_method(&receiver, method.as_str(), &arg_types)
                {
                    return env.refine_call(Some(&receiver), false, method.as_str(), &arg_types, &original_types, return_ty);
                }
            } else if let Some(return_ty) = env.resolve_current_method(*method, &arg_types) {
                return env.refine_call(None, false, method.as_str(), &arg_types, &original_types, return_ty);
            }
            intrinsic_expr_ty(env, body, expr_id)
        }
        Expr::Binary { op, left, right } => binary_expr_ty(env, body, op, *left, *right),
        Expr::Unary { op, operand } => match op {
            UnaryOp::Not => Ty::Boolean,
            UnaryOp::Neg | UnaryOp::BitNot => {
                unary_numeric_promotion(&expr_ty(env, body, *operand))
            }
            UnaryOp::PreInc | UnaryOp::PreDec => expr_ty(env, body, *operand),
        },
        Expr::NewArray {
            element_type,
            dimensions,
            ..
        } => {
            let mut ty = element_type.clone();
            for _ in 0..dimensions.len().max(1) {
                ty = Ty::Array(Box::new(ty));
            }
            ty
        }
        Expr::ArrayAccess { array, .. } => match expr_ty(env, body, *array) {
            Ty::Array(element) => *element,
            _ => Ty::Int,
        },
        Expr::Ternary {
            then_expr,
            else_expr,
            ..
        } => common_conditional_ty(env, body, *then_expr, *else_expr),
        Expr::Assign { target, .. } => variable_ty(env, body, *target),
        Expr::Parens(inner) => expr_ty(env, body, *inner),
        Expr::Cast { ty, .. } => ty.clone(),
        Expr::Instanceof { .. } => Ty::Boolean,
        Expr::Switch { ty, .. } => ty.clone(),
        Expr::Lambda {
            target_ty: Some(ty),
            ..
        } => ty.clone(),
        _ => intrinsic_expr_ty(env, body, expr_id),
    }
}

pub fn lambda_body_ty(
    env: &impl TypeEnvironment,
    body: &Body,
    lambda_body: &crate::hir::LambdaBody,
) -> Ty {
    match lambda_body {
        crate::hir::LambdaBody::Expr(expr) => expr_ty(env, body, *expr),
        crate::hir::LambdaBody::Block(_) => Ty::Void,
    }
}

fn intrinsic_expr_ty(env: &impl TypeEnvironment, body: &Body, expr_id: ExprId) -> Ty {
    match &body.exprs[expr_id] {
        Expr::IntLiteral(_) => Ty::Int,
        Expr::LongLiteral(_) => Ty::Long,
        Expr::FloatLiteral(_) => Ty::Float,
        Expr::DoubleLiteral(_) => Ty::Double,
        Expr::BoolLiteral(_) => Ty::Boolean,
        Expr::CharLiteral(_) => Ty::Char,
        Expr::StringLiteral(_) | Expr::StringLiteralUnits(_) => Ty::string(),
        Expr::NullLiteral => Ty::Null,
        Expr::This => env.this_ty(),
        Expr::Super => env.super_ty(),
        Expr::ClassName(name) => Ty::Class(*name),
        Expr::NewObject {
            class, anonymous, ..
        } => anonymous
            .as_ref()
            // Member/local constructor metadata is also attached to ordinary
            // creations to carry the enclosing instance. Keep their explicit
            // type arguments. Diamond expressions expose the inferred base;
            // explicit anonymous creations retain their anonymous member type.
            .map(|info| if info.uses_diamond || info.class_name.as_str() == class.internal_name() {
                class.clone()
            } else { Ty::Class(info.class_name) })
            .unwrap_or_else(|| class.clone()),
        Expr::PostInc(inner) | Expr::PostDec(inner) | Expr::Parens(inner) => {
            expr_ty(env, body, *inner)
        }
        Expr::Assign { value, .. } => expr_ty(env, body, *value),
        Expr::Lambda {
            target_ty: Some(ty),
            ..
        } => ty.clone(),
        expr @ Expr::Lambda { .. } => poly_lambda_ty(env, body, expr).unwrap(),
        Expr::MethodRef { .. } => Ty::MethodReference(false, None, None, None, None),
        _ => Ty::Int,
    }
}

pub(crate) fn lambda_shape(
    env: &impl TypeEnvironment,
    body: &Body,
    arity: usize,
    explicit_parameters: bool,
    lambda: &crate::hir::LambdaBody,
) -> crate::ty::types::FunctionalShape {
    lambda_shape_inner(env, body, arity, explicit_parameters, lambda, true)
}

fn lambda_shape_inner(
    env: &impl TypeEnvironment,
    body: &Body,
    arity: usize,
    explicit_parameters: bool,
    lambda: &crate::hir::LambdaBody,
    analyze_results: bool,
) -> crate::ty::types::FunctionalShape {
    use crate::hir::{LambdaBody, Stmt, SwitchCase, UnaryOp};
    fn closed_result(env: &impl TypeEnvironment, body: &Body, expression: ExprId) -> bool {
        match &body.exprs[expression] {
            Expr::Ident(name) => body.expr_types.contains_key(&expression)
                || env
                    .local_ty(*name)
                    .or_else(|| env.field_ty(*name))
                    .is_some(),
            Expr::MethodCall { target, args, .. } => {
                target.is_none_or(|target| closed_result(env, body, target))
                    && args
                        .iter()
                        .all(|argument| closed_result(env, body, *argument))
            }
            Expr::FieldAccess { target, .. }
            | Expr::Parens(target)
            | Expr::Cast { expr: target, .. }
            | Expr::Unary {
                operand: target, ..
            } => closed_result(env, body, *target),
            Expr::Binary { left, right, .. } => {
                closed_result(env, body, *left) && closed_result(env, body, *right)
            }
            Expr::Ternary {
                then_expr,
                else_expr,
                ..
            } => closed_result(env, body, *then_expr) && closed_result(env, body, *else_expr),
            _ => true,
        }
    }
    fn known_result(ty: &Ty) -> bool {
        match ty {
            Ty::TypeVar(..) => ty.is_capture(),
            Ty::Functional(_) | Ty::MethodReference(..) | Ty::DeferredInvocation(_) => false,
            Ty::Enclosed(outer, member) => known_result(outer) && known_result(member),
            Ty::Applied(_, arguments) | Ty::Intersection(arguments) => {
                arguments.iter().all(known_result)
            }
            Ty::Array(element) | Ty::Wildcard(Some(element)) | Ty::WildcardSuper(element) => {
                known_result(element)
            }
            _ => true,
        }
    }
    let mut results = Vec::new();
    let mut constant_ints = Vec::new();
    let mut all_results_known = true;
    let constant_int_for = |expr: ExprId, ty: &Ty| -> Option<i32> {
        if !matches!(ty, Ty::Byte | Ty::Short | Ty::Char | Ty::Int) {
            return None;
        }
        match crate::hir::constant::evaluate(body, expr, &mut |_, _| None) {
            Some(crate::hir::constant::ConstantValue::Int(v)) => Some(v),
            Some(crate::hir::constant::ConstantValue::Char(v)) => Some(v as i32),
            _ => None,
        }
    };
    let (void_compatible, value_compatible) = match lambda {
        LambdaBody::Expr(expr) => {
            let result = if analyze_results { expr_ty(env, body, *expr) } else { Ty::object() };
            let value_compatible = result != Ty::Void;
            all_results_known &= analyze_results && closed_result(env, body, *expr) && known_result(&result);
            constant_ints.push(if analyze_results { constant_int_for(*expr, &result) } else { None });
            results.push(result);
            let statement = matches!(
                body.exprs[*expr],
                Expr::MethodCall { .. }
                    | Expr::NewObject { .. }
                    | Expr::Assign { .. }
                    | Expr::PostInc(_)
                    | Expr::PostDec(_)
                    | Expr::Unary {
                        op: UnaryOp::PreInc | UnaryOp::PreDec,
                        ..
                    }
            );
            (statement, value_compatible)
        }
        LambdaBody::Block(block) => {
            let mut value_return = false;
            let mut bare_return = false;
            let mut work = block.stmts.clone();
            while let Some(id) = work.pop() {
                match &body.stmts[id] {
                    Stmt::Return(Some(expr)) => {
                        value_return = true;
                        let result = if analyze_results { expr_ty(env, body, *expr) } else { Ty::object() };
                        all_results_known &= analyze_results && closed_result(env, body, *expr) && known_result(&result);
                        constant_ints.push(if analyze_results { constant_int_for(*expr, &result) } else { None });
                        results.push(result);
                    }
                    Stmt::Return(None) => bare_return = true,
                    Stmt::Block(block) | Stmt::Synchronized(_, block) => work.extend(&block.stmts),
                    Stmt::If {
                        then_branch,
                        else_branch,
                        ..
                    } => {
                        work.push(*then_branch);
                        work.extend(else_branch);
                    }
                    Stmt::For { body, .. }
                    | Stmt::ForEach { body, .. }
                    | Stmt::While { body, .. }
                    | Stmt::Do { body, .. }
                    | Stmt::Labeled { body, .. } => work.push(*body),
                    Stmt::Try(stmt) => {
                        work.extend(&stmt.body.stmts);
                        for catch in &stmt.catches {
                            work.extend(&catch.body.stmts);
                        }
                        if let Some(block) = &stmt.finally {
                            work.extend(&block.stmts);
                        }
                    }
                    Stmt::Switch { cases, .. } => {
                        for case in cases {
                            let (SwitchCase::Case { body, .. } | SwitchCase::Default { body, .. }) =
                                case;
                            work.extend(body);
                        }
                    }
                    _ => {}
                }
            }
            let throws = block
                .stmts
                .last()
                .is_some_and(|id| matches!(body.stmts[*id], Stmt::Throw(_)));
            (
                !value_return,
                !bare_return
                    && (value_return
                        || throws
                        || block
                            .stmts
                            .iter()
                            .any(|id| crate::hir::flow::is_endless_loop(body, *id))),
            )
        }
    };
    let has_results = all_results_known && !results.is_empty();
    let has_const = has_results && constant_ints.iter().any(Option::is_some);
    crate::ty::types::FunctionalShape {
        arity,
        void_compatible,
        value_compatible,
        structural: arity == 0 || explicit_parameters,
        primitive_result: results.first().map(Ty::is_primitive).filter(|kind| results.iter().all(|result| result.is_primitive() == *kind)),
        param_types: None,
        result_types: has_results.then(|| results.into_boxed_slice()),
        result_constant_ints: has_const.then(|| constant_ints.into_boxed_slice()),
    }
}

fn binary_expr_ty(
    env: &impl TypeEnvironment,
    body: &Body,
    op: &BinaryOp,
    left: ExprId,
    right: ExprId,
) -> Ty {
    let left_ty = expr_ty(env, body, left);
    let right_ty = expr_ty(env, body, right);
    match op {
        BinaryOp::AndAnd
        | BinaryOp::OrOr
        | BinaryOp::Eq
        | BinaryOp::Ne
        | BinaryOp::Lt
        | BinaryOp::Gt
        | BinaryOp::Le
        | BinaryOp::Ge => Ty::Boolean,
        BinaryOp::Add if left_ty.is_string() || right_ty.is_string() => Ty::string(),
        BinaryOp::Shl | BinaryOp::Shr | BinaryOp::Ushr => unary_numeric_promotion(&left_ty),
        _ => numeric_promotion(&left_ty, &right_ty).unwrap_or(left_ty),
    }
}

fn common_conditional_ty(
    env: &impl TypeEnvironment,
    body: &Body,
    then_expr: ExprId,
    else_expr: ExprId,
) -> Ty {
    let then_ty = expr_ty(env, body, then_expr);
    let else_ty = expr_ty(env, body, else_expr);
    if then_ty == else_ty {
        return then_ty;
    }
    fn shape(ty: &Ty) -> Option<crate::ty::types::FunctionalShape> {
        match ty {
            Ty::Functional(shape) => Some((**shape).clone()),
            Ty::MethodReference(exact, is_void, Some(arity), primitive, _) => Some(crate::ty::types::FunctionalShape {
                arity: *arity, void_compatible: true, value_compatible: *is_void != Some(true),
                structural: *exact, primitive_result: *primitive, param_types: None, result_types: None,
                result_constant_ints: None,
            }),
            _ => None,
        }
    }
    if let Some((a, b)) = shape(&then_ty).zip(shape(&else_ty)) && a.arity == b.arity {
        let merged_results = a.result_types.as_ref().zip(b.result_types.as_ref()).map(|(ra, rb)| {
            let consts = if a.result_constant_ints.is_some() || b.result_constant_ints.is_some() {
                let ca = a.result_constant_ints.as_ref().map(|v| v.to_vec()).unwrap_or_else(|| vec![None; ra.len()]);
                let cb = b.result_constant_ints.as_ref().map(|v| v.to_vec()).unwrap_or_else(|| vec![None; rb.len()]);
                Some(ca.into_iter().chain(cb).collect::<Vec<_>>().into_boxed_slice())
            } else {
                None
            };
            let types = ra.iter().cloned().chain(rb.iter().cloned()).collect::<Vec<_>>().into_boxed_slice();
            (types, consts)
        });
        let (result_types, result_constant_ints) = match merged_results {
            Some((types, consts)) => (Some(types), consts),
            None => (None, None),
        };
        return Ty::Functional(Box::new(crate::ty::types::FunctionalShape {
            arity: a.arity, void_compatible: a.void_compatible && b.void_compatible,
            value_compatible: a.value_compatible && b.value_compatible,
            structural: a.structural && b.structural,
            primitive_result: a.primitive_result.filter(|kind| Some(*kind) == b.primitive_result),
            param_types: None,
            result_types,
            result_constant_ints,
        }));
    }

    if then_ty == Ty::Null {
        return crate::ty::check::boxing_type(&else_ty).unwrap_or(else_ty);
    }
    if else_ty == Ty::Null {
        return crate::ty::check::boxing_type(&then_ty).unwrap_or(then_ty);
    }
    if !(boolean_or_numeric(env, body, then_expr) && boolean_or_numeric(env, body, else_expr)) {
        let left = crate::ty::check::boxing_type(&then_ty).unwrap_or(then_ty);
        let right = crate::ty::check::boxing_type(&else_ty).unwrap_or(else_ty);
        return env.least_upper_bound(&left, &right);
    }
    let then_unboxed = crate::ty::check::unboxing_type(&then_ty.erasure());
    let else_unboxed = crate::ty::check::unboxing_type(&else_ty.erasure());
    if let Some(unboxed) = &then_unboxed
        && unboxed == &else_ty
    {
        return else_ty;
    }
    if let Some(unboxed) = &else_unboxed
        && unboxed == &then_ty
    {
        return then_ty;
    }
    if let (Some(l), Some(r)) = (&then_unboxed, &else_unboxed)
        && l == r
    {
        return then_ty;
    }
    let then_prim = then_unboxed.unwrap_or_else(|| then_ty.clone());
    let else_prim = else_unboxed.unwrap_or_else(|| else_ty.clone());
    if matches!(
        (&then_prim, &else_prim),
        (Ty::Byte, Ty::Short) | (Ty::Short, Ty::Byte)
    ) {
        return Ty::Short;
    }
    let fits_narrow_target = |target: &Ty, other_ty: &Ty, other_expr: ExprId| -> bool {
        if !matches!(target, Ty::Byte | Ty::Short | Ty::Char) || *other_ty != Ty::Int {
            return false;
        }
        matches!(
            crate::hir::constant::evaluate(body, other_expr, &mut |_, _| None),
            Some(crate::hir::constant::ConstantValue::Int(value))
                if match target {
                    Ty::Byte => i8::try_from(value).is_ok(),
                    Ty::Short => i16::try_from(value).is_ok(),
                    Ty::Char => u16::try_from(value).is_ok(),
                    _ => false,
                }
        )
    };
    if fits_narrow_target(&then_prim, &else_prim, else_expr) {
        return then_prim;
    }
    if fits_narrow_target(&else_prim, &then_prim, then_expr) {
        return else_prim;
    }
    numeric_promotion(&then_ty, &else_ty).unwrap_or_else(|| {
        let left = crate::ty::check::boxing_type(&then_ty).unwrap_or(then_ty);
        let right = crate::ty::check::boxing_type(&else_ty).unwrap_or(else_ty);
        env.least_upper_bound(&left, &right)
    })
}

pub(crate) fn unary_numeric_promotion(ty: &Ty) -> Ty {
    let unboxed = crate::ty::check::unboxing_type(&ty.erasure()).unwrap_or_else(|| ty.clone());
    match unboxed {
        Ty::Byte | Ty::Short | Ty::Char => Ty::Int,
        _ => unboxed,
    }
}

fn static_class_name(body: &Body, expr_id: ExprId) -> Option<&str> {
    match &body.exprs[expr_id] {
        Expr::ClassName(name) => Some(name.as_str()),
        _ => None,
    }
}

fn is_current_instance(body: &Body, expr_id: ExprId) -> bool {
    matches!(body.exprs[expr_id], Expr::This)
}
