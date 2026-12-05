use rusty_javac::hir::{Body, Expr, LambdaBody, infer::{self, TypeEnvironment}};
use rusty_javac::ty::Ty;
use std::cell::Cell;
use ustr::Ustr;

struct CountingEnvironment(Cell<usize>);

impl TypeEnvironment for CountingEnvironment {
    fn local_ty(&self, _: Ustr) -> Option<Ty> { None }
    fn field_ty(&self, _: Ustr) -> Option<Ty> { None }
    fn resolve_static_field(&self, _: &str, _: &str) -> Option<Ty> { None }
    fn resolve_instance_method(&self, _: &Ty, _: &str, _: &[Ty]) -> Option<Ty> { None }
    fn resolve_current_method(&self, _: Ustr, arguments: &[Ty]) -> Option<Ty> {
        assert!(matches!(&arguments[0], Ty::Functional(shape) if shape.value_compatible));
        self.0.set(self.0.get() + 1);
        Some(Ty::string())
    }
}

#[test]
fn nested_lambda_shapes_do_not_repeat_return_expression_inference() {
    for depth in [2, 8, 16] {
        let environment = CountingEnvironment(Cell::new(0));
        let mut body = Body::default();
        let mut expression = body.exprs.alloc(Expr::StringLiteral(Ustr::from("value")));
        for index in 0..depth {
            if index != 0 {
                expression = body.exprs.alloc(Expr::MethodCall {
                    target: None, method: Ustr::from("m"), args: vec![expression],
                });
            }
            expression = body.exprs.alloc(Expr::Lambda {
                params: vec![], body: LambdaBody::Expr(expression), target_ty: None,
                captured_locals: vec![], captures_this: false, reference: None,
            });
        }
        let Ty::Functional(shape) = infer::expr_ty(&environment, &body, expression) else {
            panic!("expected a functional expression");
        };
        assert!(shape.value_compatible);
        assert_eq!(shape.primitive_result, Some(false));
        assert!(environment.0.get() <= 2 * depth, "{} calls at depth {depth}", environment.0.get());
    }
}
