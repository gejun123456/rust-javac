use crate::parser::JavaSyntaxKind;
use crate::parser::Parser;
use crate::parser::{expr, stmt, top_level, ty, type_decl};

pub(crate) fn record_component_list(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(LParen);
    while !p.at(RParen) && p.kind() != Error {
        let cm = p.start();
        top_level::modifier_list(p);
        ty::type_(p);
        ty::skip_type_annotations(p);
        let varargs = p.eat(Ellipsis);
        let name_offset = p.tokens.get(p.pos).map_or(p.source.len(), |token| token.offset);
        p.expect(Ident);
        cm.complete(p, RecordComponent);
        if varargs && p.at(Comma) {
            p.err_statement_keyword(name_offset, "compiler.err.varargs.must.be.last");
        }
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect(RParen);
    m.complete(p, RecordComponentList);
}

pub(crate) fn class_member(p: &mut Parser) {
    use JavaSyntaxKind::*;
    if p.at(LBrace) {
        let m = p.start();
        stmt::block(p);
        m.complete(p, InstanceInit);
        return;
    }
    if p.at(StaticKw) && p.look(1) == LBrace {
        let m = p.start();
        p.eat(StaticKw);
        stmt::block(p);
        m.complete(p, StaticInit);
        return;
    }

    top_level::modifier_list(p);

    if p.eat(Semi) {
        return;
    }

    if p.at_any(&[ClassKw, InterfaceKw, EnumKw, RecordKw]) || (p.at(At) && p.look(1) == InterfaceKw)
        || p.is_legacy_record_declaration(p.pos)
    {
        type_decl::type_decl(p);
        return;
    }

    if is_constructor(p) {
        constructor_decl(p);
    } else if is_method_decl(p) {
        method_decl(p);
    } else if p.at(VoidKw) && Parser::is_identifier(p.look(1)) && p.pos + 2 == p.tokens.len() {
        // A void declaration without its '(' is diagnosed by javac's member
        // production at the current EOF, rather than by accept at prev.end.
        let m = p.start();
        p.bump();
        p.bump();
        p.err_statement_keyword(p.source.len(), "compiler.err.premature.eof");
        m.complete(p, MethodDecl);
    } else {
        field_decl(p);
    }
}

pub(crate) fn is_constructor(p: &Parser) -> bool {
    let mut la = p.lookahead();
    la.skip_annotations();
    la.skip_balanced(JavaSyntaxKind::Lt, JavaSyntaxKind::Gt);
    la.at(JavaSyntaxKind::Ident) && {
        la.advance();
        la.at(JavaSyntaxKind::LParen) || la.at(JavaSyntaxKind::LBrace)
    }
}

pub(crate) fn constructor_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    if p.at(Lt) {
        ty::type_param_list(p);
    }
    p.expect(Ident);
    if p.at(LParen) {
        formal_param_list(p);
    }
    if p.at(ThrowsKw) {
        throws_clause(p);
    }
    let bm = p.start();
    stmt::block(p);
    bm.complete(p, MethodBody);
    m.complete(p, ConstructorDecl);
}

pub(crate) fn is_method_decl(p: &Parser) -> bool {
    use JavaSyntaxKind::*;
    let mut la = p.lookahead();
    la.skip_annotations();
    la.skip_balanced(Lt, Gt);
    la.skip_type();
    la.skip_array_dims();
    // After type + dims, expect: name dims '('
    if !la.eat(Ident) {
        return false;
    }
    la.skip_array_dims();
    la.at(LParen)
}

pub(crate) fn method_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    if p.at(Lt) {
        ty::type_param_list(p);
    }
    ty::type_(p);
    p.expect(Ident);
    formal_param_list(p);
    ty::eat_annotated_array_dims(p);
    if p.eat(DefaultKw) {
        top_level::annotation_value(p);
        p.expect(Semi);
        m.complete(p, MethodDecl);
        return;
    }
    if p.at(ThrowsKw) {
        throws_clause(p);
    }
    if p.eat(Semi) {
    } else {
        let bm = p.start();
        stmt::block(p);
        bm.complete(p, MethodBody);
    }
    m.complete(p, MethodDecl);
}

pub(crate) fn field_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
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
    let missing_semicolon = !p.at(Semi);
    p.expect(Semi);
    if missing_semicolon {
        // Class-body recovery stops at the next possible member declaration.
        // Numeric leftovers (e.g. the `2` of `0b012`) are skipped, rather than
        // inventing several declarations and cascading identifier errors.
        while !p.at_any(&[Error, Semi, LBrace, RBrace, PublicKw, ProtectedKw, PrivateKw,
            AbstractKw, FinalKw, StaticKw, TransientKw, NativeKw, VolatileKw,
            SynchronizedKw, StrictfpKw, At, ClassKw, InterfaceKw, EnumKw, Lt,
            ByteKw, ShortKw, CharKw, IntKw, LongKw, FloatKw, DoubleKw, BooleanKw,
            VoidKw, Ident]) {
            p.bump();
        }
        p.eat(Semi);
    }
    m.complete(p, FieldDecl);
}

pub(crate) fn formal_param_list(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(LParen);
    let mut after_comma = false;
    while (!p.at(RParen) || after_comma) && p.kind() != Error {

        if p.at(ThisKw) {
            let rm = p.start();
            p.bump();
            rm.complete(p, ReceiverParam);
            break;
        }
        let fm = p.start();
        top_level::modifier_list(p);
        ty::type_(p);
        ty::skip_type_annotations(p);
        let varargs = p.eat(Ellipsis);
        let name_offset = p.tokens.get(p.pos).map_or(p.source.len(), |token| token.offset);
        if p.at(ThisKw) {
            p.bump();
            fm.complete(p, ReceiverParam);
        } else if p.at(Ident) && p.look(1) == Dot && p.look(2) == ThisKw {
            p.bump();
            p.bump();
            p.bump();
            fm.complete(p, ReceiverParam);
        } else {
            p.expect(Ident);
            let before_dims = p.pos;
            if varargs && p.at(LBrack) {
                p.err_statement_keyword(p.tokens[p.pos].offset, "compiler.err.varargs.and.old.array.syntax");
            }
            ty::eat_annotated_array_dims(p);
            if varargs && p.pos != before_dims && p.tokens[before_dims].kind != LBrack {
                p.err("varargs parameter cannot have array declarators after its name");
            }
            fm.complete(p, FormalParam);
        }
        if !p.at(Comma) { break; }
        if varargs {
            p.err_statement_keyword(name_offset, "compiler.err.varargs.must.be.last");
        }
        p.bump();
        after_comma = true;
    }
    if !p.eat(RParen) {
        p.err_parameter_terminator();
        while p.kind() != Error && !p.at_any(&[RParen, LBrace, RBrace, Semi]) { p.bump(); }
        p.eat(RParen);
    }
    m.complete(p, FormalParamList);
}

pub(crate) fn throws_clause(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(ThrowsKw);
    let em = p.start();
    ty::type_list(p);
    em.complete(p, ExceptionTypeList);
    m.complete(p, ThrowsClause);
}
