use crate::parser::type_decl;
use crate::parser::{JavaSyntaxKind, Parser};

pub(crate) fn compilation_unit(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    if p.at(PackageKw) || (p.at(At) && package_follows_annotations(p)) {
        if p.at(At) {
            modifier_list(p);
        }
        package_decl(p);
    }
    while p.at(ImportKw) {
        import_decl(p);
    }
    while p.pos < p.tokens.len() {
        if p.eat(Semi) {
            continue;
        }
        let before = p.pos;
        type_decl::type_decl(p);
        p.ensure_progress(before);
    }
    m.complete(p, CompilationUnit);
}

fn package_follows_annotations(p: &Parser) -> bool {
    let mut la = p.lookahead();
    la.skip_annotations();
    la.at(JavaSyntaxKind::PackageKw)
}

pub(crate) fn package_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(PackageKw);
    qualified_name(p);
    p.expect(Semi);
    m.complete(p, PackageDecl);
}

pub(crate) fn import_decl(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(ImportKw);
    p.eat(StaticKw);
    let name_start = p.pos;
    qualified_name_impl(p, true);
    let mut has_dot = p.tokens[name_start..p.pos].iter().any(|token| token.kind == Dot);
    if p.at(Dot) && p.look(1) == Star {
        p.bump();
        p.bump();
        has_dot = true;
    }
    if !has_dot {
        // An import must select a type/member or an on-demand star. Recover
        // a bare name like javac's mandatory dot/identifier production.
        p.expect(Dot);
        p.expect(Ident);
    }
    p.expect(Semi);
    m.complete(p, ImportDecl);
}

pub(crate) fn modifier_list(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    let mods = [
        PublicKw,
        ProtectedKw,
        PrivateKw,
        AbstractKw,
        FinalKw,
        StaticKw,
        StrictfpKw,
        SealedKw,
        NonSealedKw,
        NativeKw,
        SynchronizedKw,
        TransientKw,
        VolatileKw,
        DefaultKw,
    ];
    let mut seen = std::collections::HashSet::new();
    let mut visibility = false;
    loop {
        if p.is_legacy_sealed_modifier(p.pos) { p.tokens[p.pos].kind = SealedKw; }
        if p.at_any(&mods) {
            let kind = p.kind();
            let repeated = !seen.insert(kind);
            if repeated {
                p.err_repeated_modifier();
            }
            if matches!(kind, PublicKw | ProtectedKw | PrivateKw) {
                if visibility && !repeated {
                    p.err("conflicting access modifiers");
                }
                visibility = true;
            }
            p.bump();
        } else if p.at(At) && p.look(1) != InterfaceKw {
            annotation(p);
        } else {
            break;
        }
    }
    m.complete(p, ModifierList);
}

pub(crate) fn qualified_name(p: &mut Parser) {
    qualified_name_impl(p, false);
}

fn qualified_name_impl(p: &mut Parser, stop_at_star: bool) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(Ident);
    while p.at(Dot) && !(stop_at_star && p.look(1) == Star) {
        p.bump();
        p.expect(Ident);
    }
    m.complete(p, QualifiedName);
}

pub(crate) fn annotation(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(At);
    qualified_name(p);
    if p.at(LParen) {
        let args = p.start();
        p.bump();
        if !p.at(RParen) {
            loop {
                let arg = p.start();
                if p.at(Ident) && p.look(1) == Eq {
                    p.bump();
                    p.bump();
                }
                annotation_value(p);
                arg.complete(p, AnnotationArg);
                if !p.eat(Comma) {
                    break;
                }
            }
        }
        p.expect(RParen);
        args.complete(p, AnnotationArgList);
    }
    m.complete(p, Annotation);
}

pub(crate) fn annotation_value(p: &mut Parser) {
    use JavaSyntaxKind::*;
    match p.kind() {
        At => annotation(p),
        LBrace => {
            let m = p.start();
            p.bump();
            if !p.eat(Comma) {
                while !p.at(RBrace) && p.kind() != Error {
                    let before = p.pos;
                    annotation_value(p);
                    p.ensure_progress(before);
                    if !p.eat(Comma) || p.at(RBrace) {
                        break;
                    }
                }
            }
            if p.at(RBrace) || p.kind() == Error { p.expect(RBrace); }
            else { p.err_annotation_array_terminator(); }
            m.complete(p, ArrayInit);
        }
        _ => crate::parser::expr::ternary_expr(p),
    }
}
