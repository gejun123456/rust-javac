use crate::parser::{JavaSyntaxKind, Parser, top_level};

pub(crate) fn skip_type_annotations(p: &mut Parser) {
    while p.at(JavaSyntaxKind::At) && p.look(1) != JavaSyntaxKind::InterfaceKw {
        top_level::annotation(p);
    }
}

pub(crate) fn eat_annotated_array_dims(p: &mut Parser) {
    use JavaSyntaxKind::*;
    loop {
        let mut la = p.lookahead();
        la.skip_annotations();
        if la.at(LBrack) {
            skip_type_annotations(p);
            p.bump();
            p.expect(RBrack);
        } else {
            if p.at(At) && !la.at(Ellipsis) {
                p.err_illegal_type();
                skip_type_annotations(p);
            }
            break;
        }
    }
}

pub(crate) fn type_(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    type_base(p);
    eat_annotated_array_dims(p);
    m.complete(p, Type);
}

pub(crate) fn cast_type(p: &mut Parser) {
    type_(p);
    while p.eat(JavaSyntaxKind::Amp) {
        type_(p);
    }
}

pub(crate) fn type_no_array(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    type_base(p);
    m.complete(p, Type);
}

fn type_base(p: &mut Parser) {
    use JavaSyntaxKind::*;
    skip_type_annotations(p);
    if p.at(RParen) {
        p.err_illegal_type();
    } else if p.at(VarKw) {
        p.bump();
    } else if p.at_any(&[
        IntKw, LongKw, ShortKw, ByteKw, CharKw, FloatKw, DoubleKw, BooleanKw, VoidKw,
    ]) {
        let pm = p.start();
        p.bump();
        pm.complete(p, PrimitiveType);
    } else if p.at(Ident) || p.kind() == Error {
        class_type(p);
    } else {
        p.err_illegal_type();
    }
}

pub(crate) fn class_type(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    skip_type_annotations(p);
    p.expect(Ident);
    if p.at(Lt) {
        type_arg_list(p);
    }
    while p.eat(Dot) {
        let sm = p.start();
        skip_type_annotations(p);
        p.expect(Ident);
        if p.at(Lt) {
            type_arg_list(p);
        }
        sm.complete(p, ClassTypeSegment);
    }
    m.complete(p, ClassType);
}

pub(crate) fn type_arg_list(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(Lt);
    while !p.at(Gt) && p.kind() != Error {
        skip_type_annotations(p);
        if p.at(Question) {
            let wm = p.start();
            p.bump();
            if p.eat(ExtendsKw) || p.eat(SuperKw) {
                type_(p);
            }
            wm.complete(p, WildcardType);
        } else {
            type_(p);
        }
        if !p.eat(Comma) {
            break;
        }
    }
    if p.at_any(&[Gt, GtGt, GtGtGt]) || p.kind() == Error {
        p.expect_type_gt();
    } else {
        // typeArguments reports this at the current token, then leaves it
        // available to the enclosing declaration's recovery production.
        p.err_type_argument_terminator();
    }
    m.complete(p, TypeArgList);
}

pub(crate) fn type_param_list(p: &mut Parser) {
    use JavaSyntaxKind::*;
    let m = p.start();
    p.expect(Lt);
    while !p.at(Gt) && p.kind() != Error {
        let pm = p.start();
        skip_type_annotations(p);
        p.expect_type_identifier();
        if p.eat(ExtendsKw) {
            let bm = p.start();
            type_(p);
            while p.eat(Amp) {
                type_(p);
            }
            bm.complete(p, TypeBound);
        }
        pm.complete(p, TypeParam);
        if !p.eat(Comma) {
            break;
        }
    }
    p.expect_type_gt();
    m.complete(p, TypeParamList);
}

pub(crate) fn type_list(p: &mut Parser) {
    type_(p);
    while p.eat(JavaSyntaxKind::Comma) {
        type_(p);
    }
}
