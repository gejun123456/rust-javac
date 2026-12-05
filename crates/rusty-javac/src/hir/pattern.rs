//! Flow scopes of binding patterns, shared by lowering and validation.
use super::*;
use crate::ty::Ty;
use std::collections::HashMap;
use ustr::Ustr;

pub(crate) type Bindings = HashMap<Ustr, Ty>;

/// Enum declarations later in the same source are registered only after every
/// method is lowered. Determine enhanced-switch coverage from that complete catalog.
pub(crate) fn finalize_switches(
    unit: &mut CompilationUnit,
    catalog: &crate::call_resolver::ClassCatalog,
) {
    fn visit_body(body: &mut Body, catalog: &crate::call_resolver::ClassCatalog, current_class: &str) {
        let mut completed = Vec::new();
        let switches = body
            .exprs
            .iter()
            .filter_map(|(_, expr)| match expr {
                Expr::Switch {
                    selector, cases, ..
                } => Some((*selector, cases, true)),
                _ => None,
            })
            .chain(body.stmts.iter().filter_map(|(_, stmt)| match stmt {
                Stmt::Switch { selector, cases } => Some((*selector, cases, false)),
                _ => None,
            }));
        for (selector, cases, is_expression) in switches {
            // Object is a conservative upper bound while target-typed lambda
            // parameters and uncached reference expressions are being resolved.
            let ty = body.expr_types.get(&selector).cloned().unwrap_or_else(Ty::object);
            let classic = matches!(ty.erasure(), Ty::Byte | Ty::Short | Ty::Char | Ty::Int) || ty.is_string()
                || catalog.class_access_flags(&ty.internal_name()) & crate::classfile::ACC_ENUM != 0;
            if !is_expression && classic && !cases.iter().any(|case| matches!(case, SwitchCase::Case { pattern, .. } if matches!(body.exprs[*pattern], Expr::NullLiteral)) || matches!(case, SwitchCase::Case { is_pattern: true, .. })) { continue; }
            fn covered(body: &Body, cases: &[SwitchCase], owner: &str, catalog: &crate::call_resolver::ClassCatalog, active: &mut std::collections::HashSet<String>, current_class: &str) -> bool {
                if cases.iter().any(|case| switch_pattern(body, case).is_some_and(|(test, ty, _, guard)| {
                    if matches!(body.exprs[test], Expr::Instanceof { record: Some(_), .. }) && !record_total(body, test, catalog) { return false; }
                    let unguarded = guard.is_none_or(|guard| matches!(crate::hir::constant::evaluate(body, guard, &mut |owner, name| {
                        owner.map_or_else(|| catalog.constant_in_scope(current_class, name), |owner| catalog.constant_value(owner, name))
                    }), Some(crate::hir::constant::ConstantValue::Boolean(true))));
                    unguarded && catalog.is_reference_assignable(&Ty::class(owner), &ty.erasure())
                })) { return true; }
                if !active.insert(owner.to_owned()) { return false; }
                let result = if catalog.class_access_flags(owner) & crate::classfile::ACC_ENUM != 0 {
                    catalog.enum_constant_names(owner).iter().all(|constant| cases.iter().any(|case| {
                        let SwitchCase::Case { pattern, .. } = case else { return false; };
                        match &body.exprs[*pattern] {
                            Expr::FieldAccess { target, field } => {
                                let Expr::ClassName(label_owner) = &body.exprs[*target] else { return false; };
                                field.as_str() == constant && catalog.resolve_static_field(label_owner.as_str(), field.as_str()).is_some_and(|field| field.owner == owner)
                            }
                            Expr::Ident(field) => field.as_str() == constant && owner == body.expr_types.get(pattern).map(Ty::internal_name).as_deref().unwrap_or(""),
                            _ => false,
                        }
                    }))
                } else if let Some(permitted) = catalog.permitted_subclasses(owner) {
                    !permitted.is_empty() && permitted.iter().all(|child| covered(body, cases, child, catalog, active, current_class))
                } else { false };
                active.remove(owner);
                result
            }
            if covered(body, cases, &ty.internal_name(), catalog, &mut std::collections::HashSet::new(), current_class)
                || record_cases_cover(body, cases, &ty, catalog, current_class) {
                completed.push(selector);
            }
        }
        body.exhaustive_switch_selectors.extend(completed);
    }
    fn visit_type(decl: &mut TypeDecl, catalog: &crate::call_resolver::ClassCatalog) {
        for field in &mut decl.fields {
            visit_body(&mut field.body, catalog, decl.name.as_str());
        }
        for method in &mut decl.methods {
            visit_body(&mut method.body, catalog, decl.name.as_str());
        }
        for initializer in &mut decl.initializers {
            visit_body(&mut initializer.body, catalog, decl.name.as_str());
        }
        for inner in &mut decl.inner_types {
            visit_type(std::sync::Arc::make_mut(inner), catalog);
        }
    }
    for decl in &mut unit.type_decls {
        visit_type(decl, catalog);
    }
}

pub(crate) fn duplicate_binding(body: &Body, expr: ExprId) -> Option<Ustr> {
    let clash = |left: &Bindings, right: &Bindings| {
        left.keys().find(|name| right.contains_key(name)).copied()
    };
    match &body.exprs[expr] {
        Expr::Instanceof { record: Some(record), .. } => {
            let mut names = std::collections::HashSet::new();
            for component in &record.components {
                if let Some(duplicate) = duplicate_binding(body, component.pattern) { return Some(duplicate); }
                for name in condition(body, component.pattern).0.keys() { if !names.insert(*name) { return Some(*name); } }
            }
            None
        }
        Expr::Unary {
            op: UnaryOp::Not,
            operand,
        }
        | Expr::Parens(operand) => duplicate_binding(body, *operand),
        Expr::Binary {
            op: BinaryOp::AndAnd | BinaryOp::OrOr,
            left,
            right,
        } => {
            if let Some(name) =
                duplicate_binding(body, *left).or_else(|| duplicate_binding(body, *right))
            {
                return Some(name);
            }
            let (a, b) = condition(body, *left);
            let (c, d) = condition(body, *right);
            clash(&a, &c).or_else(|| clash(&b, &d))
        }
        Expr::Ternary {
            condition: test,
            then_expr,
            else_expr,
        } => {
            if let Some(name) = duplicate_binding(body, *test)
                .or_else(|| duplicate_binding(body, *then_expr))
                .or_else(|| duplicate_binding(body, *else_expr))
            {
                return Some(name);
            }
            let (a, b) = condition(body, *test);
            let (c, d) = condition(body, *then_expr);
            let (e, f) = condition(body, *else_expr);
            clash(&a, &e)
                .or_else(|| clash(&b, &c))
                .or_else(|| clash(&c, &e))
                .or_else(|| clash(&a, &f))
                .or_else(|| clash(&b, &d))
                .or_else(|| clash(&d, &f))
        }
        _ => None,
    }
}

pub(crate) fn finals(body: &Body, expr: ExprId) -> std::collections::HashSet<Ustr> {
    let mut result = std::collections::HashSet::new();
    let mut pending = vec![expr];
    while let Some(expr) = pending.pop() {
        match &body.exprs[expr] {
            Expr::Instanceof { record: Some(record), .. } => pending.extend(record.components.iter().map(|component| component.pattern)),
            Expr::Instanceof {
                binding: Some(name),
                ..
            } if body.final_pattern_bindings.contains(&expr) => {
                result.insert(*name);
            }
            Expr::Unary { operand, .. } | Expr::Parens(operand) => pending.push(*operand),
            Expr::Binary { left, right, .. } => pending.extend([*left, *right]),
            Expr::Ternary {
                condition,
                then_expr,
                else_expr,
            } => pending.extend([*condition, *then_expr, *else_expr]),
            _ => {}
        }
    }
    result
}

fn union(mut left: Bindings, right: Bindings) -> Bindings {
    left.extend(right);
    left
}
fn common(mut left: Bindings, right: Bindings) -> Bindings {
    left.retain(|name, ty| right.get(name) == Some(ty));
    left
}

pub(crate) fn condition(body: &Body, expr: ExprId) -> (Bindings, Bindings) {
    match &body.exprs[expr] {
        Expr::Instanceof { record: Some(record), .. } => {
            let mut matched = Bindings::new();
            for component in &record.components { matched.extend(condition(body, component.pattern).0); }
            (matched, Bindings::new())
        }
        Expr::Instanceof {
            ty,
            binding: Some(name),
            ..
        } => (HashMap::from([(*name, ty.clone())]), Bindings::new()),
        Expr::Parens(inner) => condition(body, *inner),
        Expr::Unary {
            op: UnaryOp::Not,
            operand,
        } => {
            let (yes, no) = condition(body, *operand);
            (no, yes)
        }
        Expr::Binary {
            op: BinaryOp::AndAnd,
            left,
            right,
        } => {
            let (a, b) = condition(body, *left);
            let (c, d) = condition(body, *right);
            (union(a.clone(), c), common(b, union(a, d)))
        }
        Expr::Binary {
            op: BinaryOp::OrOr,
            left,
            right,
        } => {
            let (a, b) = condition(body, *left);
            let (c, d) = condition(body, *right);
            (common(a, union(b.clone(), c)), union(b, d))
        }
        Expr::Ternary {
            condition: test,
            then_expr,
            else_expr,
        } => {
            let (a, b) = condition(body, *test);
            let (c, d) = condition(body, *then_expr);
            let (e, f) = condition(body, *else_expr);
            (
                common(union(a.clone(), c), union(b.clone(), e)),
                common(union(a, d), union(b, f)),
            )
        }
        _ => (Bindings::new(), Bindings::new()),
    }
}

pub(crate) fn after_statement(body: &Body, statement: StmtId) -> Bindings {
    after_labeled(body, statement, None)
}

pub(crate) fn final_after_statement(
    body: &Body,
    statement: StmtId,
) -> std::collections::HashSet<Ustr> {
    let test = match &body.stmts[statement] {
        Stmt::If { condition, .. } | Stmt::While { condition, .. } | Stmt::Do { condition, .. } => {
            Some(*condition)
        }
        Stmt::For { condition, .. } => *condition,
        Stmt::Labeled { body: inner, .. } => return final_after_statement(body, *inner),
        _ => None,
    };
    let bindings = after_statement(body, statement);
    let mut result = test.map(|test| finals(body, test)).unwrap_or_default();
    result.retain(|name| bindings.contains_key(name));
    result
}

fn after_labeled(body: &Body, statement: StmtId, label: Option<Ustr>) -> Bindings {
    // A break to the immediately enclosing label reaches the following
    // statement without establishing either outcome of its condition.
    if label.is_some() && loop_break(body, statement, label, 1) {
        return Bindings::new();
    }
    match &body.stmts[statement] {
        Stmt::If {
            condition: test,
            then_branch,
            else_branch,
        } => {
            let (yes, no) = condition(body, *test);
            let then_abrupt = abrupt(body, *then_branch);
            let else_abrupt = else_branch.is_some_and(|other| abrupt(body, other));
            match (then_abrupt, else_abrupt) {
                (true, false) => no,
                (false, true) => yes,
                _ => Bindings::new(),
            }
        }
        Stmt::While {
            condition: test,
            body: inner,
        }
        | Stmt::Do {
            condition: test,
            body: inner,
        } => {
            if loop_break(body, *inner, label, 0) {
                Bindings::new()
            } else {
                condition(body, *test).1
            }
        }
        Stmt::For {
            condition: Some(test),
            body: inner,
            ..
        } => {
            if loop_break(body, *inner, label, 0) {
                Bindings::new()
            } else {
                condition(body, *test).1
            }
        }
        Stmt::Labeled { label, body: inner } => after_labeled(body, *inner, Some(*label)),
        _ => Bindings::new(),
    }
}

fn loop_break(body: &Body, statement: StmtId, label: Option<Ustr>, depth: usize) -> bool {
    match &body.stmts[statement] {
        Stmt::Break(target) => match target {
            Some(target) => label == Some(*target),
            None => depth == 0,
        },
        Stmt::Block(block) | Stmt::Synchronized(_, block) => block
            .stmts
            .iter()
            .any(|stmt| loop_break(body, *stmt, label, depth)),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            loop_break(body, *then_branch, label, depth)
                || else_branch.is_some_and(|stmt| loop_break(body, stmt, label, depth))
        }
        Stmt::Labeled { body: inner, .. } => loop_break(body, *inner, label, depth),
        Stmt::While { body: inner, .. }
        | Stmt::Do { body: inner, .. }
        | Stmt::For { body: inner, .. }
        | Stmt::ForEach { body: inner, .. } => loop_break(body, *inner, label, depth + 1),
        Stmt::Switch { cases, .. } => cases.iter().any(|case| {
            let (SwitchCase::Case {
                body: statements, ..
            }
            | SwitchCase::Default {
                body: statements, ..
            }) = case;
            statements
                .iter()
                .any(|stmt| loop_break(body, *stmt, label, depth + 1))
        }),
        Stmt::Try(t) => {
            let visits = |block: &Block| {
                block
                    .stmts
                    .iter()
                    .any(|stmt| loop_break(body, *stmt, label, depth))
            };
            if t.finally
                .as_ref()
                .is_some_and(|block| block.stmts.iter().any(|stmt| abrupt(body, *stmt)))
            {
                t.finally.as_ref().is_some_and(visits)
            } else {
                visits(&t.body)
                    || t.catches.iter().any(|catch| visits(&catch.body))
                    || t.finally.as_ref().is_some_and(visits)
            }
        }
        _ => false,
    }
}

fn abrupt(body: &Body, statement: StmtId) -> bool {
    match &body.stmts[statement] {
        Stmt::Return(_) | Stmt::Throw(_) | Stmt::Break(_) | Stmt::Continue(_) | Stmt::Yield(_) => {
            true
        }
        Stmt::Block(block) | Stmt::Synchronized(_, block) => {
            block.stmts.iter().any(|stmt| abrupt(body, *stmt))
        }
        Stmt::If {
            then_branch,
            else_branch: Some(other),
            ..
        } => abrupt(body, *then_branch) && abrupt(body, *other),
        Stmt::Labeled { label, body: inner } => {
            !super::flow::label_can_break(body, *inner, *label) && abrupt(body, *inner)
        }
        Stmt::Try(t) => {
            let block = |block: &Block| block.stmts.iter().any(|stmt| abrupt(body, *stmt));
            t.finally.as_ref().is_some_and(block)
                || (block(&t.body) && t.catches.iter().all(|c| block(&c.body)))
        }
        Stmt::While { .. } | Stmt::Do { .. } | Stmt::For { .. } => {
            super::flow::is_endless_loop(body, statement)
        }
        _ => false,
    }
}

/// A pattern case stores its test and optional guard as a boolean condition.
/// The test operand is synthetic; switch codegen supplies the saved selector.
pub(crate) fn switch_pattern<'a>(body: &'a Body, case: &SwitchCase) -> Option<(ExprId, &'a Ty, Option<Ustr>, Option<ExprId>)> {
    let SwitchCase::Case { pattern, is_pattern: true, .. } = case else { return None; };
    let (test, guard) = match &body.exprs[*pattern] {
        Expr::Binary { op: BinaryOp::AndAnd, left, right } => (*left, Some(*right)),
        _ => (*pattern, None),
    };
    match &body.exprs[test] {
        Expr::Instanceof { ty, binding, .. } => Some((test, ty, *binding, guard)),
        _ => None,
    }
}

pub(crate) fn statement_abrupt(body: &Body, statement: StmtId) -> bool { abrupt(body, statement) }

pub(crate) fn is_reifiable(ty: &Ty) -> bool {
    ty.is_reifiable()
}

/// Whether a reference pattern cast needs no unchecked conversion (JLS 15.20.2).
/// Parameterized ancestors can determine target arguments even for a downcast.
pub(crate) fn checked_cast(catalog: &crate::call_resolver::ClassCatalog, source: &Ty, target: &Ty) -> bool {
    if is_reifiable(target) || *source == Ty::Null || source == target { return true; }
    if let Ty::TypeVar(name, _) = target {
        return match source {
            Ty::TypeVar(source_name, _) if source_name == name => true,
            Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds.iter().any(|bound| checked_cast(catalog, bound, target)),
            _ => false,
        };
    }
    if let Ty::Array(target) = target {
        return match source {
            Ty::Array(source) => checked_cast(catalog, source, target),
            Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => bounds.iter().any(|bound| checked_cast(catalog, bound, &Ty::Array(target.clone()))),
            _ => false,
        };
    }
    let Ty::Applied(owner, arguments) = target else { return false; };
    let parameters = catalog.class_type_parameters(owner.as_str());
    if parameters.len() != arguments.len() { return false; }
    let declared = parameters.iter().map(|parameter| parameter.id).zip(arguments.iter().cloned()).collect::<HashMap<_, _>>();
    let normalized = Ty::Applied(*owner, parameters.iter().zip(arguments).map(|(parameter, argument)| {
        if let Ty::Wildcard(Some(upper)) = argument {
            let bounds = if parameter.bounds.is_empty() { vec![Ty::object()] } else { parameter.bounds.clone() };
            if bounds.iter().any(|bound| catalog.is_reference_assignable(&crate::ty::generic::substitute(bound, &declared), upper)) {
                return Ty::Wildcard(None);
            }
        }
        argument.clone()
    }).collect());
    if is_reifiable(&normalized) { return true; }
    fn ancestors(catalog: &crate::call_resolver::ClassCatalog, ty: &Ty) -> Vec<Ty> {
        let mut work = vec![ty.clone()];
        let mut seen = std::collections::HashSet::new();
        let mut result = Vec::new();
        while let Some(ty) = work.pop() {
            if !seen.insert(ty.clone()) { continue; }
            match &ty {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => work.extend(bounds.iter().cloned()),
                Ty::Class(_) | Ty::Applied(..) => work.extend(catalog.instantiated_parent_types(&ty)),
                _ => {}
            }
            result.push(ty);
        }
        result
    }
    let target_views = ancestors(catalog, &catalog.symbolic_type(owner.as_str()));
    let source_views = ancestors(catalog, source);
    let mut inferred = HashMap::new();
    let mut constraints = Vec::new();
    for target_view in &target_views {
        let Ty::Applied(target_owner, _) = target_view else { continue; };
        for source_view in &source_views {
            if matches!(source_view, Ty::Applied(source_owner, _) if source_owner == target_owner) {
                crate::ty::generic::bind(target_view, source_view, &mut inferred);
                constraints.push((target_view, source_view));
            }
        }
    }
    let recovered = Ty::Applied(*owner, parameters.iter().map(|parameter| inferred.get(&parameter.id).cloned().unwrap_or(Ty::Wildcard(None))).collect());
    if !catalog.generic_arguments_assignable(&recovered, &normalized, false) { return false; }
    fn same_argument(left: &Ty, right: &Ty) -> bool {
        match (left, right) {
            (Ty::TypeVar(left, _), Ty::TypeVar(right, _)) => left == right,
            (Ty::Applied(left, a), Ty::Applied(right, b)) => left == right && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_argument(a, b)),
            (Ty::Array(a), Ty::Array(b)) | (Ty::Wildcard(Some(a)), Ty::Wildcard(Some(b))) | (Ty::WildcardSuper(a), Ty::WildcardSuper(b)) => same_argument(a, b),
            _ => left == right,
        }
    }
    let (Ty::Applied(_, recovered_args), Ty::Applied(_, expected_args)) = (&recovered, &normalized) else { return false; };
    if !recovered_args.iter().zip(expected_args).all(|(actual, expected)| matches!(expected, Ty::Wildcard(_) | Ty::WildcardSuper(_)) || same_argument(actual, expected)) { return false; }
    constraints.into_iter().all(|(target_view, source_view)| {
        let view = crate::ty::generic::substitute(target_view, &inferred);
        catalog.generic_arguments_assignable(&view, source_view, false)
            && catalog.generic_arguments_assignable(source_view, &view, false)
    })
}

/// Infer omitted record arguments by equating parameterized source ancestors.
pub(crate) fn infer_pattern_type(catalog: &crate::call_resolver::ClassCatalog, source: &Ty, target: &Ty) -> Option<Ty> {
    let Ty::Class(owner) = target else { return Some(target.clone()); };
    let parameters = catalog.class_type_parameters(owner.as_str());
    if parameters.is_empty() { return Some(target.clone()); }
    fn ancestors(catalog: &crate::call_resolver::ClassCatalog, ty: &Ty) -> Vec<Ty> {
        let mut work = vec![ty.clone()]; let mut seen = std::collections::HashSet::new(); let mut result = Vec::new();
        while let Some(ty) = work.pop() {
            if !seen.insert(ty.clone()) { continue; }
            match &ty {
                Ty::TypeVar(_, bounds) | Ty::Intersection(bounds) => work.extend(bounds.iter().cloned()),
                Ty::Class(_) | Ty::Applied(..) => work.extend(catalog.instantiated_parent_types(&ty)),
                _ => {}
            }
            result.push(ty);
        }
        result
    }
    let sources = ancestors(catalog, source);
    if let Some(exact) = sources.iter().find(|ty| matches!(ty, Ty::Class(name) | Ty::Applied(name, _) if name == owner)) { return Some(exact.clone()); }
    let symbolic = catalog.symbolic_type(owner.as_str());
    let target_views = ancestors(catalog, &symbolic);
    let mut bindings = HashMap::new(); let mut constraints = Vec::new();
    for source in &sources {
        let Ty::Applied(source_owner, _) = source else { continue; };
        let Some(view) = target_views.iter().find(|ty| matches!(ty, Ty::Applied(owner, _) if owner == source_owner)) else {
            // A parameterized source class/interface must be a supertype of
            // the inferred final record, as required by pattern inference.
            if source.internal_name() != "java/lang/Object" { return None; }
            continue;
        };
        crate::ty::generic::bind(view, source, &mut bindings); constraints.push((view, source));
    }
    let inferred = Ty::Applied(*owner, parameters.iter().map(|parameter| bindings.get(&parameter.id).cloned().unwrap_or(Ty::Wildcard(None))).collect());
    if catalog.type_argument_error(&inferred).is_some() { return None; }
    if !constraints.iter().all(|(view, source)| {
        let view = crate::ty::generic::substitute(view, &bindings);
        catalog.generic_arguments_assignable(&view, source, false) && catalog.generic_arguments_assignable(source, &view, false)
    }) { return None; }
    Some(inferred.upward_projection())
}

pub(crate) fn record_dominates(body: &Body, earlier: ExprId, later: ExprId, catalog: &crate::call_resolver::ClassCatalog) -> bool {
    let (Expr::Instanceof { ty: earlier_ty, record: Some(a), .. }, Expr::Instanceof { ty: later_ty, record: Some(b), .. }) = (&body.exprs[earlier], &body.exprs[later]) else { return false; };
    if !catalog.is_reference_assignable(&later_ty.erasure(), &earlier_ty.erasure()) || a.components.len() != b.components.len() { return false; }
    a.components.iter().zip(&b.components).all(|(a,b)| {
        if !a.allow_null && b.allow_null { return false; }
        let (Expr::Instanceof { ty: a_ty, record: a_record, .. }, Expr::Instanceof { ty: b_ty, record: b_record, .. }) = (&body.exprs[a.pattern], &body.exprs[b.pattern]) else { return false; };
        if a_record.is_some() { b_record.is_some() && record_dominates(body, a.pattern, b.pattern, catalog) }
        else { catalog.is_reference_assignable(&b_ty.erasure(), &a_ty.erasure()) }
    })
}

pub(crate) fn record_total(body: &Body, pattern: ExprId, catalog: &crate::call_resolver::ClassCatalog) -> bool {
    fn covers(body: &Body, source: &Ty, pattern: ExprId, catalog: &crate::call_resolver::ClassCatalog, active: &mut std::collections::HashSet<(String, ExprId)>) -> bool {
        let Expr::Instanceof { ty, record, .. } = &body.exprs[pattern] else { return false; };
        if let Some(record) = record {
            if !record.components.iter().all(|component| covers(body, &component.ty, component.pattern, catalog, active)) { return false; }
        }
        if source == ty || catalog.is_reference_assignable(&source.erasure(), &ty.erasure()) { return true; }
        let owner = source.internal_name();
        if !active.insert((owner.clone(), pattern)) { return false; }
        let result = catalog.permitted_subclasses(&owner).is_some_and(|children| !children.is_empty() && children.iter().all(|child| covers(body, &Ty::class(child), pattern, catalog, active)));
        active.remove(&(owner, pattern)); result
    }
    let Expr::Instanceof { ty, .. } = &body.exprs[pattern] else { return false; };
    covers(body, ty, pattern, catalog, &mut std::collections::HashSet::new())
}

/// Each row describes one case, and each column describes one component.
/// Splitting sealed columns preserves correlations between components: merely
/// collecting the types seen in each column would incorrectly accept a switch
/// covering (A,A) and (B,B) while missing (A,B) and (B,A).
fn record_cases_cover(body: &Body, cases: &[SwitchCase], source: &Ty,
    catalog: &crate::call_resolver::ClassCatalog, current_class: &str) -> bool {
    #[derive(Clone)]
    enum Shape { Any, Binding(Ty), Record(Ty, Vec<Shape>) }
    fn shape(body: &Body, id: ExprId) -> Shape {
        let Expr::Instanceof { ty, record, .. } = &body.exprs[id] else { unreachable!() };
        match record {
            Some(record) => Shape::Record(ty.clone(), record.components.iter().map(|c| shape(body, c.pattern)).collect()),
            None => Shape::Binding(ty.clone()),
        }
    }
    fn covered(mut axes: Vec<Ty>, mut rows: Vec<Vec<Shape>>, catalog: &crate::call_resolver::ClassCatalog,
        depth: usize) -> bool {
        if rows.is_empty() { return false; }
        if axes.is_empty() { return true; }
        // The recursive work is bounded by the pattern syntax plus the sealed
        // hierarchy. This guard also handles malformed cyclic classpaths.
        if depth > 256 { return false; }
        for row in &mut rows {
            for (column, source) in row.iter_mut().zip(&axes) {
                if let Shape::Binding(target) = column {
                    if source == target || (!source.is_primitive() && !target.is_primitive()
                        && catalog.is_reference_assignable(&source.erasure(), &target.erasure())) {
                        *column = Shape::Any;
                    }
                }
            }
        }
        if rows.iter().any(|row| row.iter().all(|s| matches!(s, Shape::Any))) { return true; }
        let source = axes.remove(0);
        if rows.iter().all(|row| matches!(row[0], Shape::Any)) {
            for row in &mut rows { row.remove(0); }
            return covered(axes, rows, catalog, depth + 1);
        }
        let owner = source.erasure().internal_name();
        if let Some(components) = catalog.record_components(&source) {
            let mut expanded = Vec::new();
            for mut row in rows {
                let first = row.remove(0);
                let mut prefix = match first {
                    Shape::Any => vec![Shape::Any; components.len()],
                    Shape::Record(ty, children) if catalog.is_reference_assignable(&source.erasure(), &ty.erasure()) && children.len() == components.len() => children,
                    _ => continue,
                };
                prefix.extend(row); expanded.push(prefix);
            }
            let mut component_axes = components.into_iter().map(|c| c.ty.upward_projection()).collect::<Vec<_>>();
            component_axes.extend(axes);
            return covered(component_axes, expanded, catalog, depth + 1);
        }
        if let Some(children) = catalog.permitted_subclasses(&owner) {
            if !children.is_empty() {
                return children.iter().all(|child| {
                    let Some(child) = infer_pattern_type(catalog, &source, &Ty::class(child)) else { return true; };
                    if catalog.generic_types_disjoint(&source, &child) { return true; }
                    let mut child_axes = vec![child]; child_axes.extend(axes.clone());
                    covered(child_axes, rows.clone(), catalog, depth + 1)
                });
            }
        }
        // An open class has values outside every proper subtype pattern.
        // Only rows that cover this entire axis can cover that remainder.
        let remaining = rows.into_iter().filter_map(|mut row| {
            matches!(row.remove(0), Shape::Any).then_some(row)
        }).collect();
        covered(axes, remaining, catalog, depth + 1)
    }
    let mut rows = Vec::new(); let mut has_record = false;
    for case in cases {
        let Some((test, _, _, guard)) = switch_pattern(body, case) else { continue; };
        if !guard.is_none_or(|guard| matches!(crate::hir::constant::evaluate(body, guard, &mut |owner,name| {
            owner.map_or_else(|| catalog.constant_in_scope(current_class, name), |owner| catalog.constant_value(owner, name))
        }), Some(crate::hir::constant::ConstantValue::Boolean(true)))) { continue; }
        has_record |= matches!(body.exprs[test], Expr::Instanceof { record: Some(_), .. });
        rows.push(vec![shape(body, test)]);
    }
    has_record && covered(vec![source.clone()], rows, catalog, 0)
}
