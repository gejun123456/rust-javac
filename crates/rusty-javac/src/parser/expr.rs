use crate::parser::{JavaSyntaxKind, Parser};
use crate::parser::{stmt, top_level, ty, type_decl};

pub(crate) fn expr(p: &mut Parser) {
    assignment_expr(p);
}

pub(crate) fn variable_initializer(p: &mut Parser) {
    if p.at(JavaSyntaxKind::LBrace) {
        array_init(p);
    } else {
        expr(p);
    }
}

pub(crate) fn assignment_expr(p: &mut Parser) {
    use JavaSyntaxKind::*;
    ternary_expr(p);
    if p.at_any(&[
        Eq, PlusEq, MinusEq, StarEq, SlashEq, AmpEq, PipeEq, CaretEq, PercentEq, LtLtEq, GtGtEq,
        GtGtGtEq,
    ]) {
        p.bump();
        assignment_expr(p);
    }
}

pub(crate) fn ternary_expr(p: &mut Parser) {
    use JavaSyntaxKind::*;
    binary_expr(p, 0);
    if p.eat(Question) {
        expr(p);
        p.expect(Colon);
        ternary_expr(p);
    }
}

pub(crate) fn binary_expr(p: &mut Parser, min_prec: usize) {
    unary_expr(p);
    loop {
        let prec = binop_prec(p);
        if prec == 0 || prec < min_prec {
            break;
        }
        let op = p.kind();
        p.bump();
        if op == JavaSyntaxKind::InstanceofKw {
            p.eat(JavaSyntaxKind::FinalKw);
            ty::type_(p);
            if p.at(JavaSyntaxKind::LParen) { stmt::record_pattern_components(p); }
            else if p.at(JavaSyntaxKind::Ident) { p.bump(); }
        } else {
            binary_expr(p, prec + 1);
        }
    }
}

pub(crate) fn binop_prec(p: &Parser) -> usize {
    use JavaSyntaxKind::*;
    match p.kind() {
        PipePipe => 1,
        AmpAmp => 2,
        Pipe => 3,
        Caret => 4,
        Amp => 5,
        EqEq | Neq => 6,
        Lt | Gt | Le | Ge | InstanceofKw => 7,
        LtLt | GtGt | GtGtGt => 8,
        Plus | Minus => 9,
        Star | Slash | Percent => 10,
        _ => 0,
    }
}

pub(crate) fn unary_expr(p: &mut Parser) {
    use JavaSyntaxKind::*;
    match p.kind() {
        Plus | Minus => {
            let negative = p.kind() == Minus;
            p.bump();
            if negative && matches!(p.kind(), IntLiteral | LongLiteral) {
                p.negative_integer_offsets.push(p.tokens[p.pos].offset);
            }
            unary_expr(p);
        }
        Inc | Dec => {
            p.bump();
            unary_expr(p);
        }
        Tilde | Bang => {
            p.bump();
            unary_expr(p);
        }
        _ => {
            cast_or_postfix_expr(p);
        }
    }
}

pub(crate) fn cast_or_postfix_expr(p: &mut Parser) {
    use JavaSyntaxKind::*;
    if p.at(LParen) && is_cast(p) {
        let m = p.start();
        p.expect(LParen);
        ty::cast_type(p);
        p.expect(RParen);
        unary_expr(p);
        m.complete(p, CastExpr);
        postfix_suffix(p);
        return;
    }
    primary_expr(p);
    postfix_suffix(p);
}

pub(crate) fn is_cast(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut la = p.lookahead();
    if !la.eat(LParen) {
        return false;
    }
    let annotation_only = if la.at(At) {
        la.skip_annotations();
        la.at(RParen)
    } else { false };
    let is_primitive = if annotation_only { false } else {
        let Some((primitive, _)) = la.skip_cast_type() else { return false; };
        primitive
    };
    if !la.at(RParen) {
        return false;
    }
    la.advance();
    la.skip_trivia();
    if la.at(Arrow) {
        return false;
    }
    // A primitive/void class literal is a primary expression, so it may be
    // the operand of either a primitive or reference cast. Reuse the same
    // complete lookahead as primary_expr; a bare keyword is not an operand.
    if la.at_any(&[BooleanKw, ByteKw, CharKw, ShortKw, IntKw, LongKw, FloatKw, DoubleKw, VoidKw])
        && class_literal_length_at(la.clone()).is_some()
    {
        return true;
    }
    if is_primitive {
        return la.at_any(&[
            Tilde,
            Bang,
            LParen,
            Ident,
            IntLiteral,
            LongLiteral,
            FloatLiteral,
            DoubleLiteral,
            CharLiteral,
            StringLiteral,
            TextBlockLiteral,
            TrueKw,
            FalseKw,
            NullKw,
            ThisKw,
            SuperKw,
            NewKw,
            SwitchKw,
            Plus,
            Minus,
            Inc,
            Dec,
        ]);
    }
    la.at_any(&[
        Tilde,
        Bang,
        LParen,
        Ident,
        IntLiteral,
        LongLiteral,
        FloatLiteral,
        DoubleLiteral,
        CharLiteral,
        StringLiteral,
        TextBlockLiteral,
        TrueKw,
        FalseKw,
        NullKw,
        ThisKw,
        SuperKw,
        NewKw,
        SwitchKw,
    ])
}

fn is_type_args_before_ctor_call(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut la = p.lookahead();
    if !la.at(Lt) {
        return false;
    }
    la.skip_balanced(Lt, Gt);
    la.at(ThisKw) || la.at(SuperKw)
}

fn is_type_args_before_method_ref(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut la = p.lookahead();
    if !la.at(Lt) {
        return false;
    }
    la.skip_balanced(Lt, Gt);
    while la.at(Dot) {
        la.advance();
        if !la.eat(Ident) {
            return false;
        }
        la.skip_balanced(Lt, Gt);
    }
    la.skip_array_dims();
    la.at(ColonColon)
}

fn is_array_dims_before_method_ref(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut la = p.lookahead();
    if !la.skip_array_dims() {
        return false;
    }
    la.at(ColonColon)
}

pub(crate) fn postfix_suffix(p: &mut Parser) {
    use JavaSyntaxKind::*;
    loop {
        match p.kind() {
            At => {
                let mut look = p.lookahead();
                look.skip_annotations();
                if !look.eat(LBrack) || look.at(RBrack) { break; }
                let offset = p.tokens[p.pos].offset;
                while p.at(At) { top_level::annotation(p); }
                p.expect(LBrack);
                expr(p);
                p.err_index_annotation(offset);
                p.expect(RBrack);
            }
            Dot => {
                p.bump();
                if p.at(NewKw) {
                    new_expr(p);
                } else if p.at(ThisKw) || p.at(SuperKw) {
                    p.bump();
                } else if p.at(Lt) {
                    ty::type_arg_list(p);
                    if p.at(ThisKw) || p.at(SuperKw) {
                        p.bump();
                    } else {
                        p.expect(Ident);
                    }
                } else {
                    let recover_class = p.at(ClassKw);
                    p.expect(Ident);
                    if recover_class { p.bump(); }
                }
            }
            Lt if is_type_args_before_method_ref(p) => {
                ty::type_arg_list(p);
                while p.at(Dot) {
                    p.bump();
                    p.expect(Ident);
                    if p.at(Lt) {
                        ty::type_arg_list(p);
                    }
                }
                while p.at(LBrack) && p.look(1) == RBrack {
                    p.bump();
                    p.bump();
                }
            }
            LBrack if is_array_dims_before_method_ref(p) => {
                while p.at(LBrack) && p.look(1) == RBrack {
                    p.bump();
                    p.bump();
                }
            }
            LBrack => {
                p.bump();
                expr(p);
                p.expect(RBrack);
            }
            LParen => {
                argument_list(p);
            }
            Inc | Dec => {
                p.bump();
                break;
            }
            ColonColon => {
                let m = p.start();
                p.bump();
                if p.at(Lt) {
                    ty::type_arg_list(p);
                }
                if !p.eat(NewKw) {
                    p.expect(Ident);
                }
                m.complete(p, MethodRefExpr);
            }
            _ => break,
        }
    }
}

pub(crate) fn primary_expr(p: &mut Parser) {
    use JavaSyntaxKind::*;
    if let Some((length, prefix_annotations, dimension_annotations)) = class_literal_length(p) {
        let m = p.start();
        let type_end = p.pos + length - 2;
        while p.pos < type_end {
            if p.at(At) { top_level::annotation(p); }
            else { p.bump(); }
        }
        p.bump(); // '.'
        p.bump(); // 'class'
        if dimension_annotations { p.err_class_literal_annotations(false); }
        if prefix_annotations { p.err_class_literal_annotations(true); }
        m.complete(p, ClassLiteralExpr);
        return;
    }
    if p.at_any(&[
        IntKw, LongKw, ShortKw, ByteKw, CharKw, FloatKw, DoubleKw, BooleanKw,
    ]) && is_primitive_array_method_ref(p)
    {
        ty::type_(p);
        return;
    }
    match p.kind() {
        IntLiteral | LongLiteral | FloatLiteral | DoubleLiteral | CharLiteral | StringLiteral
        | TextBlockLiteral | TrueKw | FalseKw | NullKw => {
            let m = p.start();
            if matches!(p.kind(), StringLiteral | TextBlockLiteral)
                && crate::diagnostics::javac::has_string_template(&p.tokens[p.pos].text) {
                // Keep unimplemented template grammar incomplete instead of
                // treating an embedded expression as ordinary string text.
                p.err("string template syntax is not supported");
            }
            if matches!(p.kind(), IntLiteral | LongLiteral) {
                let token = &p.tokens[p.pos];
                if let Some(overflow) = crate::diagnostics::javac::integer_overflow(
                    &token.text, token.offset, p.negative_integer_offsets.contains(&token.offset)) {
                    p.integer_overflows.push(overflow);
                }
            }
            p.bump();
            m.complete(p, Literal);
        }
        ThisKw => {
            let m = p.start();
            p.bump();
            m.complete(p, ThisExpr);
        }
        SuperKw => {
            let m = p.start();
            p.bump();
            m.complete(p, SuperExpr);
        }
        Lt if is_type_args_before_ctor_call(p) => {
            let m = p.start();
            ty::type_arg_list(p);
            let is_this = p.at(ThisKw);
            p.bump();
            m.complete(p, if is_this { ThisExpr } else { SuperExpr });
        }
        NewKw => {
            new_expr(p);
        }
        SwitchKw => {
            stmt::switch_expr(p);
        }
        LParen if is_lambda_paren(p) => {
            lambda_expr_from_paren(p);
        }
        LParen => {
            let m = p.start();
            p.bump();
            expr(p);
            p.expect(RParen);
            m.complete(p, ParenExpr);
        }
        Ident | VarKw | YieldKw | RecordKw | SealedKw | PermitsKw if is_ident_lambda(p) => {
            lambda_expr_from_ident(p);
        }
        Ident | VarKw | YieldKw | RecordKw | SealedKw | PermitsKw => {
            name_expr(p);
        }
        At => {
            ty::type_(p);
        }
        _ => {
            p.err_illegal_expression();
            if !p.at_any(&[Semi, Comma, RParen, RBrack, RBrace, Error]) { p.bump(); }
        }
    }
}

fn class_literal_length(p: &Parser) -> Option<(usize, bool, bool)> {
    class_literal_length_at(p.lookahead())
}

fn class_literal_length_at(mut look: super::core::Lookahead<'_>) -> Option<(usize, bool, bool)> {
    use JavaSyntaxKind::*;
    let start = look.position();
    let prefix_annotations = look.at(At);
    look.skip_annotations();
    let void = look.at(VoidKw);
    match look.kind() {
        Ident => {
            look.advance();
            loop {
                let mut segment = look.clone();
                if !segment.eat(Dot) || !segment.eat(Ident) { break; }
                look = segment;
            }
        }
        VoidKw | BooleanKw | ByteKw | CharKw | ShortKw | IntKw | LongKw | FloatKw | DoubleKw => look.advance(),
        _ => return None,
    }
    let mut dimension_annotations = false;
    if !void {
        loop {
            let annotated = look.at(At);
            look.skip_annotations();
            if !look.eat(LBrack) { if annotated { return None; } break; }
            if !look.eat(RBrack) { return None; }
            dimension_annotations |= annotated;
        }
    }
    (look.eat(Dot) && look.eat(ClassKw)).then_some((look.position() - start, prefix_annotations, dimension_annotations))
}

fn is_primitive_array_method_ref(p: &Parser) -> bool {
    let mut la = p.lookahead();
    la.advance();
    la.skip_array_dims() && la.at(JavaSyntaxKind::ColonColon)
}

pub(crate) fn name_expr(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(Ident);
    while p.at(Dot) && Parser::is_identifier(p.look(1)) {
        p.bump();
        let sm = p.start();
        p.expect(Ident);
        sm.complete(p, MemberSelect);
    }
    m.complete(p, Name);
}

pub(crate) fn new_expr(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(NewKw);
    if p.at(Lt) {
        ty::type_arg_list(p);
    }
    ty::type_no_array(p);
    ty::skip_type_annotations(p);
    if p.at(LBrack) {
        p.bump();
        if !p.at(RBrack) {
            expr(p);
        }
        p.expect(RBrack);
        loop {
            ty::skip_type_annotations(p);
            if !p.eat(LBrack) {
                break;
            }
            if !p.at(RBrack) {
                expr(p);
            }
            p.expect(RBrack);
        }
        if p.at(LBrace) {
            array_init(p);
        }
    } else {
        argument_list(p);
        if p.at(LBrace) {
            type_decl::class_body(p);
        }
    }
    m.complete(p, NewExpr);
}

pub(crate) fn array_init(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(LBrace);
    if !(p.eat(Comma) && p.at(RBrace)) {
        while !p.at(RBrace) && p.kind() != Error {
            variable_initializer(p);
            if !p.eat(Comma) {
                break;
            }
        }
        p.eat(Comma);
    }
    p.expect(RBrace);
    m.complete(p, ArrayInit);
}

pub(crate) fn argument_list(p: &mut Parser) {
    use JavaSyntaxKind::*;
    p.expect(LParen);
    if !p.at(RParen) {
        expr(p);
        while p.eat(Comma) {
            expr(p);
        }
    }
    if !p.at(RParen) && p.kind() != Error {
        p.err_argument_terminator();
        let mut depth = 0usize;
        while p.kind() != Error {
            if depth == 0 && p.at_any(&[RParen, Semi, RBrace]) { break; }
            if p.at(LParen) { depth += 1; }
            else if p.at(RParen) { depth -= 1; }
            p.bump();
        }
        p.eat(RParen);
    } else {
        p.expect(RParen);
    }
}

fn is_lambda_paren(p: &mut Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut depth = 1;
    let mut i = p.pos + 1;
    loop {
        if i >= p.tokens.len() {
            return false;
        }
        match p.tokens[i].kind {
            LParen => depth += 1,
            RParen => {
                depth -= 1;
                if depth == 0 {
                    i += 1;
                    while i < p.tokens.len() && matches!(p.tokens[i].kind, Whitespace | Comment) {
                        i += 1;
                    }
                    return i < p.tokens.len() && p.tokens[i].kind == Arrow;
                }
            }
            Whitespace | Comment => {}
            Arrow => return false,
            _ => {}
        }
        i += 1;
    }
}

fn is_ident_lambda(p: &mut Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut next = p.pos + 1;
    while next < p.tokens.len() && matches!(p.tokens[next].kind, Whitespace | Comment) {
        next += 1;
    }
    next < p.tokens.len() && p.tokens[next].kind == Arrow && p.guard_terminator != Some(next)
}

fn lambda_expr_from_paren(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(LParen);
    while !p.at(RParen) && p.kind() != Error {
        let before = p.pos;
        lambda_param(p);
        p.ensure_progress(before);
        p.eat(Comma);
    }
    p.expect(RParen);
    p.expect(Arrow);
    lambda_body(p);
    m.complete(p, LambdaExpr);
}

fn lambda_expr_from_ident(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    lambda_param(p);
    p.expect(Arrow);
    lambda_body(p);
    m.complete(p, LambdaExpr);
}

fn is_typed_lambda_param(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    if p.at(Ident) && matches!(p.look(1), Arrow | RParen | Comma) {
        return false;
    }
    let mut la = p.lookahead();
    if la.at_any(&[
        FinalKw, At, VarKw, IntKw, LongKw, ShortKw, ByteKw, CharKw, FloatKw, DoubleKw, BooleanKw,
    ]) {
        return true;
    }
    if !la.skip_type() {
        return false;
    }
    la.skip_array_dims();
    la.eat(Ellipsis);
    la.at(Ident)
}

fn lambda_param(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    if is_typed_lambda_param(p) {
        top_level::modifier_list(p);
        ty::type_(p);
        p.eat(Ellipsis);
        lambda_param_name(p);
        while p.eat(LBrack) {
            p.expect(RBrack);
        }
    } else {
        lambda_param_name(p);
    }
    m.complete(p, LambdaParam);
}

fn lambda_param_name(p: &mut Parser) {
    // Java 8 permits `_` elsewhere, but not as a lambda parameter. Restrict
    // this extra diagnostic to the remapped legacy token; modern errors stay unchanged.
    if p.kind() == JavaSyntaxKind::Ident && p.tokens[p.pos].text == "_" {
        p.err("underscore cannot be used as a lambda parameter");
    }
    p.expect(JavaSyntaxKind::Ident);
}

fn lambda_body(p: &mut Parser) {
    use JavaSyntaxKind::*;
    if p.at(LBrace) {
        stmt::block(p);
    } else {
        expr(p);
    }
}
