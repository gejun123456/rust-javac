use crate::parser::{JavaSyntaxKind, Parser};
use crate::parser::{expr, member, top_level, ty};

pub(crate) fn type_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    top_level::modifier_list(p);
    match p.kind() {
        ClassKw => class_decl(p),
        InterfaceKw => interface_decl(p),
        EnumKw => enum_decl(p),
        RecordKw => record_decl(p),
        Ident if p.is_legacy_record_declaration(p.pos) => record_decl(p),
        At if p.look(1) == InterfaceKw => annotation_decl(p),
        _ => {
            p.err_type_declaration();
            if p.eat(Semi) || p.kind() == Error { return; }
            p.bump();
            while p.kind() != Error {
                if p.eat(Semi) { break; }
                if p.at_any(&[PublicKw, FinalKw, AbstractKw, At, ClassKw, InterfaceKw, EnumKw]) { break; }
                p.bump();
            }
        }
    }
}

pub(crate) fn class_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(ClassKw);
    p.expect_type_identifier();
    if p.at(Lt) {
        ty::type_param_list(p);
    }
    if p.eat(ExtendsKw) {
        let m = p.start();
        ty::type_(p);
        m.complete(p, ExtendsClause);
    }
    if p.eat(ImplementsKw) {
        let m = p.start();
        ty::type_list(p);
        m.complete(p, ImplementsClause);
    }
    if p.at(PermitsKw) || p.legacy_keyword_at(p.pos, "permits") {
        permits_clause(p);
    }
    class_body(p);
    m.complete(p, ClassDecl);
}

pub(crate) fn interface_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(InterfaceKw);
    p.expect_type_identifier();
    if p.at(Lt) {
        ty::type_param_list(p);
    }
    if p.eat(ExtendsKw) {
        let m = p.start();
        ty::type_list(p);
        m.complete(p, ExtendsClause);
    }
    if p.at(PermitsKw) || p.legacy_keyword_at(p.pos, "permits") {
        permits_clause(p);
    }
    class_body(p);
    m.complete(p, InterfaceDecl);
}

pub(crate) fn enum_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(EnumKw);
    p.expect_type_identifier();
    if p.at(Lt) {
        ty::type_param_list(p);
    }
    if p.eat(ImplementsKw) {
        let clause = p.start();
        ty::type_list(p);
        clause.complete(p, ImplementsClause);
    }
    enum_body(p);
    m.complete(p, EnumDecl);
}

pub(crate) fn record_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    if p.is_legacy_record_declaration(p.pos) { p.tokens[p.pos].kind = RecordKw; }
    p.expect(RecordKw);
    p.expect_type_identifier();
    if p.at(Lt) {
        ty::type_param_list(p);
    }
    member::record_component_list(p);
    if p.eat(ImplementsKw) {
        let clause = p.start();
        ty::type_list(p);
        clause.complete(p, ImplementsClause);
    }
    class_body(p);
    m.complete(p, RecordDecl);
}

pub(crate) fn annotation_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(At);
    p.expect(InterfaceKw);
    p.expect_type_identifier();
    class_body(p);
    m.complete(p, AnnotationDecl);
}

pub(crate) fn permits_clause(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    if p.legacy_keyword_at(p.pos, "permits") { p.tokens[p.pos].kind = PermitsKw; }
    p.expect(PermitsKw);
    ty::type_list(p);
    m.complete(p, PermitsClause);
}

pub(crate) fn class_body(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(LBrace);
    while !p.at(RBrace) && p.kind() != Error {
        let before = p.pos;
        member::class_member(p);
        p.ensure_progress(before);
    }
    p.expect(RBrace);
    m.complete(p, ClassBody);
}

pub(crate) fn enum_body(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(LBrace);
    if !p.at_any(&[RBrace, Semi]) {
        enum_constant_list(p);
    }
    if p.eat(Semi) {
        while !p.at(RBrace) && p.kind() != Error {
            let before = p.pos;
            member::class_member(p);
            p.ensure_progress(before);
        }
    }
    p.expect(RBrace);
    m.complete(p, EnumBody);
}

pub(crate) fn enum_constant_list(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    if p.eat(Comma) {
        m.complete(p, EnumConstantList);
        return;
    }
    loop {
        if p.at_any(&[RBrace, Semi]) {
            break;
        }
        enum_constant(p);
        if !p.eat(Comma) {
            break;
        }
        if p.at_any(&[RBrace, Semi]) {
            break;
        }
    }
    m.complete(p, EnumConstantList);
}

pub(crate) fn enum_constant(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    top_level::modifier_list(p);
    p.expect(Ident);
    if p.at(LParen) {
        expr::argument_list(p);
    }
    if p.at(LBrace) {
        class_body(p);
    }
    m.complete(p, EnumConstant);
}
