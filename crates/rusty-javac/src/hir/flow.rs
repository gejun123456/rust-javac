use crate::hir::*;

#[derive(Clone, Copy)]
enum BreakTarget {
    Loop(Option<ustr::Ustr>),
}

/// A constant-true loop cannot complete normally unless an unlabeled break can leave it.
pub(crate) fn is_endless_loop(body: &Body, id: StmtId) -> bool {
    is_endless_loop_impl(body, id, true, BreakTarget::Loop(None))
}

pub(crate) fn is_endless_loop_for_reachability(body: &Body, id: StmtId) -> bool {
    is_endless_loop_impl(body, id, false, BreakTarget::Loop(None))
}

pub(crate) fn loop_cannot_complete(body: &Body, id: StmtId, label: Option<ustr::Ustr>) -> bool {
    is_endless_loop_impl(body, id, true, BreakTarget::Loop(label))
}

fn is_endless_loop_impl(body: &Body, id: StmtId, fold_if: bool, target: BreakTarget) -> bool {
    let (condition, inner) = match &body.stmts[id] {
        Stmt::While { condition, body } | Stmt::Do { condition, body } => (Some(*condition), *body),
        Stmt::For {
            condition, body, ..
        } => (*condition, *body),
        _ => return false,
    };
    condition.is_none_or(|id| {
        matches!(
            crate::hir::constant::evaluate(body, id, &mut |_, _| None),
            Some(crate::hir::constant::ConstantValue::Boolean(true))
        )
    }) && !breaks_loop(body, inner, 0, fold_if, target)
}

pub(crate) fn breaks_target(body: &Body, id: StmtId) -> bool {
    breaks_loop(body, id, 0, false, BreakTarget::Loop(None))
}

pub(crate) fn continues_loop(body: &Body, id: StmtId, label: Option<ustr::Ustr>) -> bool {
    continues_loop_impl(body, id, 0, label)
}

fn continues_loop_impl(
    body: &Body,
    id: StmtId,
    nesting: usize,
    target: Option<ustr::Ustr>,
) -> bool {
    match &body.stmts[id] {
        Stmt::Continue(label) => match label {
            None => nesting == 0,
            Some(label) => target == Some(*label),
        },
        Stmt::Block(block) | Stmt::Synchronized(_, block) => block
            .stmts
            .iter()
            .any(|id| continues_loop_impl(body, *id, nesting, target)),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            continues_loop_impl(body, *then_branch, nesting, target)
                || else_branch.is_some_and(|id| continues_loop_impl(body, id, nesting, target))
        }
        Stmt::While { body: inner, .. }
        | Stmt::Do { body: inner, .. }
        | Stmt::For { body: inner, .. }
        | Stmt::ForEach { body: inner, .. } => {
            continues_loop_impl(body, *inner, nesting + 1, target)
        }
        Stmt::Labeled { body: inner, .. } => continues_loop_impl(body, *inner, nesting, target),
        Stmt::Switch { cases, .. } => cases.iter().any(|case| {
            let (SwitchCase::Case { body: stmts, .. } | SwitchCase::Default { body: stmts, .. }) =
                case;
            stmts
                .iter()
                .any(|id| continues_loop_impl(body, *id, nesting, target))
        }),
        Stmt::Try(stmt) => {
            if let Some(finally) = &stmt.finally
                && finally.stmts.iter().any(|id| statement_abrupt(body, *id))
            {
                return finally
                    .stmts
                    .iter()
                    .any(|id| continues_loop_impl(body, *id, nesting, target));
            }
            stmt.body
                .stmts
                .iter()
                .chain(stmt.catches.iter().flat_map(|c| &c.body.stmts))
                .chain(stmt.finally.iter().flat_map(|b| &b.stmts))
                .any(|id| continues_loop_impl(body, *id, nesting, target))
        }
        _ => false,
    }
}

pub(crate) fn label_can_break(body: &Body, id: StmtId, label: ustr::Ustr) -> bool {
    breaks_loop(body, id, 0, false, BreakTarget::Loop(Some(label)))
}

fn breaks_loop(
    body: &Body,
    id: StmtId,
    nesting: usize,
    fold_if: bool,
    target: BreakTarget,
) -> bool {
    match &body.stmts[id] {
        Stmt::Break(label) => match label {
            None => nesting == 0,
            Some(label) => match target {
                BreakTarget::Loop(target) => target == Some(*label),
            },
        },
        Stmt::Block(block) | Stmt::Synchronized(_, block) => block
            .stmts
            .iter()
            .any(|id| breaks_loop(body, *id, nesting, fold_if, target)),
        Stmt::If {
            condition,
            then_branch,
            else_branch,
        } => match fold_if
            .then(|| crate::hir::constant::evaluate(body, *condition, &mut |_, _| None))
            .flatten()
        {
            Some(crate::hir::constant::ConstantValue::Boolean(true)) => {
                breaks_loop(body, *then_branch, nesting, fold_if, target)
            }
            Some(crate::hir::constant::ConstantValue::Boolean(false)) => {
                else_branch.is_some_and(|id| breaks_loop(body, id, nesting, fold_if, target))
            }
            _ => {
                breaks_loop(body, *then_branch, nesting, fold_if, target)
                    || else_branch.is_some_and(|id| breaks_loop(body, id, nesting, fold_if, target))
            }
        },
        Stmt::While { body: inner, .. }
        | Stmt::Do { body: inner, .. }
        | Stmt::For { body: inner, .. }
        | Stmt::ForEach { body: inner, .. } => {
            breaks_loop(body, *inner, nesting + 1, fold_if, target)
        }
        Stmt::Labeled { body: inner, .. } => breaks_loop(body, *inner, nesting, fold_if, target),
        Stmt::Switch { cases, .. } => cases.iter().any(|case| {
            let (SwitchCase::Case { body: stmts, .. } | SwitchCase::Default { body: stmts, .. }) =
                case;
            stmts
                .iter()
                .any(|id| breaks_loop(body, *id, nesting + 1, fold_if, target))
        }),
        Stmt::Try(stmt) => {
            if let Some(finally) = &stmt.finally
                && finally.stmts.iter().any(|id| statement_abrupt(body, *id))
            {
                // A return/throw/jump from finally replaces the pending jump
                // from the try or catch body.
                return finally.stmts.iter().any(|id| breaks_loop(body, *id, nesting, fold_if, target));
            }
            stmt.body.stmts.iter()
                .chain(stmt.catches.iter().flat_map(|c| &c.body.stmts))
                .chain(stmt.finally.iter().flat_map(|b| &b.stmts))
                .any(|id| breaks_loop(body, *id, nesting, fold_if, target))
        }
        _ => false,
    }
}

fn statement_abrupt(body: &Body, id: StmtId) -> bool {
    let block = |block: &Block| block.stmts.iter().any(|id| statement_abrupt(body, *id));
    match &body.stmts[id] {
        Stmt::Return(_) | Stmt::Throw(_) | Stmt::Yield(_) | Stmt::Break(_) | Stmt::Continue(_) => true,
        Stmt::Block(inner) | Stmt::Synchronized(_, inner) => block(inner),
        Stmt::If { then_branch, else_branch: Some(other), .. } => {
            statement_abrupt(body, *then_branch) && statement_abrupt(body, *other)
        }
        Stmt::Try(inner) => inner.finally.as_ref().is_some_and(block)
            || (block(&inner.body) && inner.catches.iter().all(|catch| block(&catch.body))),
        Stmt::While { .. } | Stmt::Do { .. } | Stmt::For { .. } => is_endless_loop(body, id),
        _ => false,
    }
}
