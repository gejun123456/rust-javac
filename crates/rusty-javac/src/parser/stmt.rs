use crate::parser::{JavaSyntaxKind, Parser};
use crate::parser::{expr, top_level, ty, type_decl};

pub(crate) fn block(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(LBrace);
    while !p.at(RBrace) && p.kind() != Error {
        if Parser::starts_member_only(p.kind()) {
            // A member-only modifier anchors recovery for missing block
            // braces. Leave it for the enclosing class body, unwinding each
            // open statement block without consuming the next declaration.
            p.err_illegal_expression();
            m.complete(p, Block);
            return;
        }
        let before = p.pos;
        stmt(p);
        p.ensure_progress(before);
    }
    p.expect(RBrace);
    m.complete(p, Block);
}

pub(crate) fn stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    match p.kind() {
        Ident | VarKw | YieldKw | RecordKw | SealedKw | PermitsKw if p.look(1) == Colon => {
            labeled_stmt(p)
        }
        LBrace => block(p),
        IfKw => if_stmt(p),
        ForKw => for_stmt(p),
        WhileKw => while_stmt(p),
        DoKw => do_stmt(p),
        SwitchKw => switch_expr(p),
        TryKw => try_stmt(p),
        CatchKw | ElseKw | FinallyKw => {
            let kind = p.kind();
            let offset = p.tokens[p.pos].offset;
            let key = match kind {
                CatchKw => "compiler.err.catch.without.try",
                ElseKw => "compiler.err.else.without.if",
                _ => "compiler.err.finally.without.try",
            };
            if kind == CatchKw { catch_clause(p); }
            else { p.bump(); stmt(p); }
            // javac's doRecover parses the complete recovered subtree before
            // reporting the keyword, so nested errors precede this one.
            p.err_statement_keyword(offset, key);
        }
        ReturnKw => return_stmt(p),
        ThrowKw => throw_stmt(p),
        BreakKw => break_stmt(p),
        ContinueKw => continue_stmt(p),
        SynchronizedKw => synchronized_stmt(p),
        AssertKw => assert_stmt(p),
        YieldKw
            if matches!(
                p.look(1),
                Eq | PlusEq
                    | MinusEq
                    | StarEq
                    | SlashEq
                    | PercentEq
                    | AmpEq
                    | PipeEq
                    | CaretEq
                    | LtLtEq
                    | GtGtEq
                    | GtGtGtEq
                    | Inc
                    | Dec
                    | Dot
            ) =>
        {
            expr_or_local_decl(p)
        }
        YieldKw => yield_stmt(p),
        Semi => {
            let m = p.start();
            p.bump();
            m.complete(p, EmptyStmt);
        }
        _ if is_local_type_decl(p) => type_decl::type_decl(p),
        _ => expr_or_local_decl(p),
    }
}

fn is_local_type_decl(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut la = p.lookahead();
    loop {
        if la.at_any(&[
            PublicKw,
            ProtectedKw,
            PrivateKw,
            AbstractKw,
            FinalKw,
            StaticKw,
            StrictfpKw,
            SealedKw,
            NonSealedKw,
        ]) || p.is_legacy_sealed_modifier(la.position()) {
            la.advance();
        } else if la.at(At) && la.kind() != Error {
            let before = la.kind();
            la.skip_annotations();
            if before == la.kind() {
                break;
            }
        } else {
            break;
        }
    }
    la.at_any(&[ClassKw, InterfaceKw, EnumKw])
        || p.is_legacy_record_declaration(la.position())
        || (la.eat(RecordKw) && Parser::is_identifier(la.kind()))
}

fn labeled_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(Ident);
    p.expect(Colon);
    stmt(p);
    m.complete(p, LabeledStmt);
}

pub(crate) fn if_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(IfKw);
    p.expect(LParen);
    expr::expr(p);
    p.expect(RParen);
    stmt(p);
    if p.eat(ElseKw) {
        stmt(p);
    }
    m.complete(p, IfStmt);
}

pub(crate) fn for_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(ForKw);
    p.expect(LParen);
    if is_foreach(p) {
        for_each(p);
    } else {
        for_init(p);
        p.expect(Semi);
        if !p.at(Semi) {
            let condition = p.start();
            expr::expr(p);
            condition.complete(p, ForCond);
        }
        p.expect(Semi);
        if !p.at(RParen) {
            for_expressions(p, ForUpdate);
        }
        p.expect(RParen);
        stmt(p);
    }
    m.complete(p, ForStmt);
}

pub(crate) fn is_foreach(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut la = p.lookahead();
    let mut depth = 1usize;
    let mut saw_colon = false;
    while la.kind() != Error {
        match la.kind() {
            LParen | LBrack | LBrace => depth += 1,
            RParen => {
                depth -= 1;
                if depth == 0 {
                    return saw_colon;
                }
            }
            RBrack | RBrace => depth = depth.saturating_sub(1).max(1),
            Colon if depth == 1 => saw_colon = true,
            Semi if depth == 1 => return false,
            _ => {}
        }
        la.advance();
    }
    saw_colon
}

pub(crate) fn for_each(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    top_level::modifier_list(p);
    ty::type_(p);
    p.expect(Ident);
    p.expect(Colon);
    expr::expr(p);
    p.expect(RParen);
    stmt(p);
    m.complete(p, ForEach);
}

// Keep the expression boundaries from parsing. A comma inside type
// arguments, an array initializer or a call does not separate loop steps.
fn for_expressions(p: &mut Parser, kind: JavaSyntaxKind) {
    loop {
        let step = p.start();
        expr::expr(p);
        step.complete(p, kind);
        if !p.eat(JavaSyntaxKind::Comma) {
            break;
        }
    }
}

pub(crate) fn for_init(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    if p.at(Semi) {
        m.abandon(p);
        return;
    }
    if is_local_var_decl(p) {
        top_level::modifier_list(p);
        ty::type_(p);
        let vlm = p.start();
        loop {
            let vm = p.start();
            p.expect(Ident);
            ty::eat_annotated_array_dims(p);
            if p.eat(Eq) {
                expr::variable_initializer(p);
            }
            vm.complete(p, VarDeclarator);
            if !p.eat(Comma) {
                break;
            }
        }
        vlm.complete(p, VarDeclaratorList);
    } else {
        for_expressions(p, ExprStmt);
    }
    m.complete(p, ForInit);
}

pub(crate) fn while_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(WhileKw);
    p.expect(LParen);
    expr::expr(p);
    p.expect(RParen);
    stmt(p);
    m.complete(p, WhileStmt);
}

pub(crate) fn do_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(DoKw);
    stmt(p);
    p.expect(WhileKw);
    p.expect(LParen);
    expr::expr(p);
    p.expect(RParen);
    p.expect(Semi);
    m.complete(p, DoStmt);
}

pub(crate) fn switch_expr(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(SwitchKw);
    p.expect(LParen);
    expr::expr(p);
    p.expect(RParen);
    let sbm = p.start();
    p.expect(LBrace);
    while !p.at(RBrace) && p.kind() != Error {
        let before = p.pos;
        switch_label(p);
        p.ensure_progress(before);
    }
    p.expect(RBrace);
    sbm.complete(p, SwitchBlock);
    m.complete(p, SwitchStmt);
}

pub(crate) fn switch_label(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    let is_default = !p.eat(CaseKw);
    if is_default {
        p.expect(DefaultKw);
    } else {
        loop {
            if p.at(NullKw) || p.at(DefaultKw) {
                p.bump();
            } else if is_case_pattern(p) {
                case_pattern(p);
            } else if p.at(Ident) && matches!(p.look(1), Arrow | Colon | Comma) {
                p.bump();
            } else {
                expr::expr(p);
            }
            if !p.eat(Comma) {
                break;
            }
        }
        if p.at(Ident) && p.tokens.get(p.pos).is_some_and(|t| t.text == "when") {
            p.bump();
            let previous = p.guard_terminator;
            p.guard_terminator = switch_guard_terminator(p);
            expr::expr(p);
            p.guard_terminator = previous;
        }
    }
    if p.eat(Colon) {
        let stop = if is_default {
            &[CaseKw, RBrace][..]
        } else {
            &[CaseKw, DefaultKw, RBrace][..]
        };
        while !p.at_any(stop) && p.kind() != Error {
            stmt(p);
        }
    } else {
        p.expect(Arrow);
        switch_arrow_body(p);
    }
    m.complete(p, SwitchLabel);
}

fn is_case_pattern(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut la = p.lookahead();
    la.eat(FinalKw);
    la.skip_annotations();
    if la.at(VarKw) {
        la.advance();
        return la.at(Ident);
    }
    if !la.at_any(&[Ident, BooleanKw, ByteKw, ShortKw, CharKw, IntKw, LongKw, FloatKw, DoubleKw]) {
        return false;
    }
    if !la.skip_type() {
        return false;
    }
    la.skip_array_dims();
    la.at(Ident) || la.at(LParen)
}

fn case_pattern(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.eat(FinalKw);
    ty::type_(p);
    if p.at(LParen) { record_pattern_components(p); }
    else { p.expect(Ident); }
    m.complete(p, PatternExpr);
}

pub(crate) fn record_pattern_components(p: &mut Parser) {
    use JavaSyntaxKind::*;
    p.expect(LParen);
    while !p.at(RParen) && p.kind() != Error {
        let before = p.pos;
        if is_case_pattern(p) { case_pattern(p); }
        else { p.eat(VarKw); p.expect(Ident); }
        p.ensure_progress(before);
        if !p.eat(Comma) { break; }
    }
    p.expect(RParen);
}

fn switch_arrow_body(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let rm = p.start();
    if p.at(ThrowKw) {
        stmt(p);
    } else if p.at(LBrace) {
        block(p);
    } else {
        expr::expr(p);
        p.eat(Semi);
    }
    rm.complete(p, SwitchRule);
}

pub(crate) fn try_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    let offset = p.tokens[p.pos].offset;
    p.expect(TryKw);
    let resources = p.at(LParen);
    if resources {
        let twm = p.start();
        p.expect(LParen);
        while !p.at(RParen) && p.kind() != Error {
            let rm = p.start();
            if is_local_var_decl(p) {
                top_level::modifier_list(p);
                ty::type_(p);
                p.expect(Ident);
                if p.eat(Eq) {
                    expr::expr(p);
                }
            } else {
                expr::expr(p);
            }
            rm.complete(p, Resource);
            if !p.eat(Semi) {
                break;
            }
        }
        p.expect(RParen);
        twm.complete(p, TryWithResources);
    }
    block(p);
    let handlers = p.at(CatchKw) || p.at(FinallyKw);
    while p.at(CatchKw) {
        catch_clause(p);
    }
    if p.at(FinallyKw) {
        let fm = p.start();
        p.expect(FinallyKw);
        block(p);
        fm.complete(p, FinallyClause);
    }
    if !resources && !handlers {
        p.err_statement_keyword(offset, "compiler.err.try.without.catch.finally.or.resource.decls");
    }
    m.complete(p, TryStmt);
}

pub(crate) fn catch_clause(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(CatchKw);
    p.expect(LParen);
    top_level::modifier_list(p);
    ty::type_(p);
    while p.eat(Pipe) {
        ty::type_(p);
    }
    p.expect(Ident);
    p.expect(RParen);
    block(p);
    m.complete(p, CatchClause);
}

pub(crate) fn return_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(ReturnKw);
    if !p.at(Semi) {
        expr::expr(p);
    }
    p.expect(Semi);
    m.complete(p, ReturnStmt);
}

pub(crate) fn throw_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(ThrowKw);
    expr::expr(p);
    p.expect(Semi);
    m.complete(p, ThrowStmt);
}

pub(crate) fn break_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(BreakKw);
    if p.at(Ident) {
        p.bump();
    }
    p.expect(Semi);
    m.complete(p, BreakStmt);
}

pub(crate) fn continue_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(ContinueKw);
    if p.at(Ident) {
        p.bump();
    }
    p.expect(Semi);
    m.complete(p, ContinueStmt);
}

pub(crate) fn synchronized_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(SynchronizedKw);
    p.expect(LParen);
    expr::expr(p);
    p.expect(RParen);
    block(p);
    m.complete(p, SynchronizedStmt);
}

pub(crate) fn assert_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(AssertKw);
    expr::expr(p);
    if p.eat(Colon) {
        expr::expr(p);
    }
    p.expect(Semi);
    m.complete(p, AssertStmt);
}

pub(crate) fn yield_stmt(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(YieldKw);
    expr::expr(p);
    p.expect(Semi);
    m.complete(p, YieldStmt);
}

pub(crate) fn is_local_var_decl(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let primitives = [
        IntKw, LongKw, ShortKw, ByteKw, CharKw, FloatKw, DoubleKw, BooleanKw, VoidKw,
    ];
    let mut la = p.lookahead();
    loop {
        if la.eat(FinalKw) {
            continue;
        }
        let before = la.position();
        la.skip_annotations();
        if la.position() == before {
            break;
        }
    }
    if la.at_any(&primitives) {
        return true;
    }
    if !la.at(Ident) {
        return false;
    }
    la.skip_type();
    la.skip_array_dims();
    la.at(Ident)
}

pub(crate) fn local_var_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    top_level::modifier_list(p);
    ty::type_(p);
    let vlm = p.start();
    loop {
        let vm = p.start();
        p.expect(Ident);
        ty::eat_annotated_array_dims(p);
        if p.eat(Eq) {
            expr::variable_initializer(p);
        }
        vm.complete(p, VarDeclarator);
        if !p.eat(Comma) {
            break;
        }
    }
    vlm.complete(p, VarDeclaratorList);
    p.expect(Semi);
    m.complete(p, LocalVarDecl);
}

pub(crate) fn expr_or_local_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    if is_local_var_decl(p) {
        local_var_decl(p);
    } else {
        let m = p.start();
        let start = p.pos;
        expr::expr(p);
        let kinds: Vec<_> = p.tokens[start..p.pos].iter().map(|token| token.kind).collect();
        if let Some(index) = crate::diagnostics::javac::not_statement_position(&kinds) {
            p.err_not_statement(p.tokens[start + index].offset);
        }
        let missing_semi = !p.at(Semi);
        p.expect(Semi);
        // A colon after a parenthesized expression cannot start a label.
        // Recover through it to the statement terminator, as javac does.
        if missing_semi && p.eat(Colon) { p.eat(Semi); }
        m.complete(p, ExprStmt);
    }
}

fn switch_guard_terminator(p: &Parser) -> Option<usize> {
    use JavaSyntaxKind::*;
    let (mut parens, mut brackets, mut braces, mut conditionals) = (0usize, 0usize, 0usize, 0usize);
    for (index, token) in p.tokens.iter().enumerate().skip(p.pos) {
        if parens == 0 && brackets == 0 && braces == 0 {
            if token.kind == Question { conditionals += 1; }
            if token.kind == Colon && conditionals > 0 { conditionals -= 1; }
            else if matches!(token.kind, Arrow | Colon) { return Some(index); }
        }
        match token.kind {
            LParen => parens += 1, RParen => parens = parens.saturating_sub(1),
            LBrack => brackets += 1, RBrack => brackets = brackets.saturating_sub(1),
            LBrace => braces += 1, RBrace => braces = braces.saturating_sub(1),
            _ => {}
        }
    }
    None
}
