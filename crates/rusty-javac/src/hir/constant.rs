//! Java constant expressions (JLS 4.12.4 and 15.29).
//!
//! This pass runs after all source members have been registered, so constants
//! may depend on other compilation units without depending on compilation order.
use super::{BinaryOp, Body, Expr, ExprId, FieldDecl, TypeDecl, UnaryOp};
use crate::call_resolver::ClassCatalog;
use crate::ty::Ty;
use std::collections::{HashMap, HashSet};
use ustr::Ustr;

#[derive(Debug, Clone, PartialEq)]
pub enum ConstantValue {
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Boolean(bool),
    Char(u16),
    String(String),
    StringUnits(Vec<u16>),
}

impl ConstantValue {
    pub fn cast(self, ty: &Ty) -> Option<Self> {
        use ConstantValue::*;
        if matches!(ty, Ty::Boolean) {
            return if matches!(self, Boolean(_)) {
                Some(self)
            } else {
                None
            };
        }
        if matches!(ty, Ty::Class(n) if n.as_str() == "java/lang/String") {
            return if matches!(self, String(_) | StringUnits(_)) {
                Some(self)
            } else {
                None
            };
        }
        // Rust's saturating float-to-integer conversion has Java's NaN and
        // out-of-range semantics. Narrowing then keeps the low bits (JLS 5.1.3).
        let integer = match self {
            Int(v) => v as i64,
            Long(v) => v,
            Char(v) => v as i64,
            Float(v) => {
                if matches!(ty, Ty::Long) {
                    v as i64
                } else {
                    (v as i32) as i64
                }
            }
            Double(v) => {
                if matches!(ty, Ty::Long) {
                    v as i64
                } else {
                    (v as i32) as i64
                }
            }
            _ => return None,
        };
        Some(match ty {
            Ty::Byte => Int(integer as i8 as i32),
            Ty::Short => Int(integer as i16 as i32),
            Ty::Char => Char(integer as u16),
            Ty::Int => Int(integer as i32),
            Ty::Long => Long(integer),
            Ty::Float => Float(match self {
                Float(v) => v,
                Double(v) => v as f32,
                Long(v) => v as f32,
                _ => integer as f32,
            }),
            Ty::Double => Double(match self {
                Float(v) => v as f64,
                Double(v) => v,
                Long(v) => v as f64,
                _ => integer as f64,
            }),
            _ => return None,
        })
    }

    fn utf16_units(self) -> Option<Result<String, Vec<u16>>> {
        Some(match self {
            Self::String(v) => Ok(v),
            Self::StringUnits(v) => Err(v),
            Self::Boolean(v) => Ok(v.to_string()),
            Self::Char(v) => match char::from_u32(v as u32) {
                Some(ch) => Ok(ch.to_string()),
                None => Err(vec![v]),
            },
            Self::Int(v) => Ok(v.to_string()),
            Self::Long(v) => Ok(v.to_string()),
            Self::Float(v) => Ok(java_float_text(v as f64, v.to_string(), format!("{v:.1e}"))),
            Self::Double(v) => Ok(java_float_text(v, v.to_string(), format!("{v:.1e}"))),
        })
    }

    fn as_utf16_vec(&self) -> Option<Vec<u16>> {
        match self {
            Self::String(v) => Some(v.encode_utf16().collect()),
            Self::StringUnits(v) => Some(v.clone()),
            _ => None,
        }
    }
}

// Java's decimal layout uses scientific notation outside [1e-3, 1e7),
// an uppercase E, and a fractional digit even for integral floating values.
fn java_float_text(value: f64, shortest: String, two_digits: String) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        }
        .to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let text = shortest.trim_start_matches('-');
    let (mantissa, explicit) = text
        .split_once(['e', 'E'])
        .map_or((text, 0), |(a, b)| (a, b.parse::<i32>().unwrap()));
    let point = mantissa.find('.').unwrap_or(mantissa.len()) as i32;
    let raw = mantissa.replace('.', "");
    let leading = raw.len() - raw.trim_start_matches('0').len();
    let exponent = point - leading as i32 - 1 + explicit;
    let mut digits = raw.trim_start_matches('0').trim_end_matches('0').to_owned();
    if !(-3..7).contains(&exponent) {
        // Java chooses at least two significant digits for the subnormal
        // one-digit cases (e.g. Double.MIN_VALUE is 4.9E-324, not 5.0E-324).
        if digits.len() == 1 {
            let (mantissa, exp) = two_digits.trim_start_matches('-').split_once('e').unwrap();
            return format!("{sign}{mantissa}E{}", exp.parse::<i32>().unwrap());
        }
        digits.insert(1, '.');
        return format!("{sign}{digits}E{exponent}");
    }
    let point = exponent + 1;
    if point <= 0 {
        format!("{sign}0.{}{digits}", "0".repeat((-point) as usize))
    } else if point as usize >= digits.len() {
        format!(
            "{sign}{digits}{}.0",
            "0".repeat(point as usize - digits.len())
        )
    } else {
        digits.insert(point as usize, '.');
        format!("{sign}{digits}")
    }
}

pub fn evaluate(
    body: &Body,
    id: ExprId,
    resolve: &mut impl FnMut(Option<&str>, &str) -> Option<ConstantValue>,
) -> Option<ConstantValue> {
    use ConstantValue as V;
    fn leaf(
        body: &Body,
        id: ExprId,
        resolve: &mut impl FnMut(Option<&str>, &str) -> Option<ConstantValue>,
    ) -> Option<ConstantValue> {
        Some(match &body.exprs[id] {
            Expr::IntLiteral(v) => V::Int(*v as i32),
            Expr::LongLiteral(v) => V::Long(*v),
            Expr::FloatLiteral(v) => V::Float(*v),
            Expr::DoubleLiteral(v) => V::Double(*v),
            Expr::BoolLiteral(v) => V::Boolean(*v),
            Expr::CharLiteral(v) => V::Char(*v),
            Expr::StringLiteral(v) => V::String(v.to_string()),
            Expr::StringLiteralUnits(v) => V::StringUnits(v.to_vec()),
            Expr::Ident(name) => resolve(None, name.as_str())?,
            Expr::FieldAccess { target, field } => {
                let Expr::ClassName(owner) = &body.exprs[*target] else {
                    return None;
                };
                resolve(Some(owner.as_str()), field.as_str())?
            }
            _ => return None,
        })
    }
    if !matches!(
        body.exprs[id],
        Expr::Binary { .. }
            | Expr::Unary { .. }
            | Expr::Cast { .. }
            | Expr::Parens(_)
            | Expr::Ternary { .. }
    ) {
        return leaf(body, id, resolve);
    }
    // Explicit postorder traversal avoids exhausting the native stack on long
    // constant chains. Values are consumed, so growing strings retain capacity.
    let mut work = vec![(id, false)];
    let mut values: Vec<ConstantValue> = Vec::new();
    while let Some((id, expanded)) = work.pop() {
        if !expanded {
            match &body.exprs[id] {
                Expr::Parens(inner) => work.push((*inner, false)),
                Expr::Unary { operand, .. } | Expr::Cast { expr: operand, .. } => {
                    work.push((id, true));
                    work.push((*operand, false));
                }
                Expr::Binary { left, right, .. } => {
                    work.push((id, true));
                    work.push((*right, false));
                    work.push((*left, false));
                }
                Expr::Ternary {
                    condition,
                    then_expr,
                    else_expr,
                } => {
                    work.push((id, true));
                    work.push((*else_expr, false));
                    work.push((*then_expr, false));
                    work.push((*condition, false));
                }
                _ => values.push(leaf(body, id, resolve)?),
            }
            continue;
        }
        let value = match &body.exprs[id] {
            Expr::Cast { ty, .. } => values.pop()?.cast(ty)?,
            Expr::Unary { op, .. } => match (op, values.pop()?) {
                (UnaryOp::Not, V::Boolean(v)) => V::Boolean(!v),
                (UnaryOp::Neg, V::Int(v)) => V::Int(v.wrapping_neg()),
                (UnaryOp::Neg, V::Char(v)) => V::Int(-(v as i32)),
                (UnaryOp::Neg, V::Long(v)) => V::Long(v.wrapping_neg()),
                (UnaryOp::Neg, V::Float(v)) => V::Float(-v),
                (UnaryOp::Neg, V::Double(v)) => V::Double(-v),
                (UnaryOp::BitNot, V::Int(v)) => V::Int(!v),
                (UnaryOp::BitNot, V::Char(v)) => V::Int(!(v as i32)),
                (UnaryOp::BitNot, V::Long(v)) => V::Long(!v),
                _ => return None,
            },
            Expr::Binary { op, .. } => {
                let right = values.pop()?;
                binary(op, values.pop()?, right)?
            }
            Expr::Ternary { .. } => {
                let otherwise = values.pop()?;
                let then = values.pop()?;
                let V::Boolean(condition) = values.pop()? else {
                    return None;
                };
                // Mixing numeric, boolean and String operands requires a
                // reference conditional (boxing), which is not a Java constant
                // expression even when its condition is constant.
                let category = |value: &V| match value {
                    V::Boolean(_) => 0,
                    V::String(_) | V::StringUnits(_) => 1,
                    _ => 2,
                };
                if category(&then) != category(&otherwise) {
                    return None;
                }
                let chosen = if condition { then } else { otherwise };
                if let Some(ty) = body.expr_types.get(&id) {
                    chosen.cast(ty)?
                } else {
                    chosen
                }
            }
            _ => return None,
        };
        values.push(value);
    }
    values.pop()
}

fn binary(op: &BinaryOp, a: ConstantValue, b: ConstantValue) -> Option<ConstantValue> {
    use BinaryOp::*;
    use ConstantValue as V;
    if matches!(op, Add)
        && (matches!(a, V::String(_) | V::StringUnits(_)) || matches!(b, V::String(_) | V::StringUnits(_)))
    {
        return Some(match (a.utf16_units()?, b.utf16_units()?) {
            (Ok(mut left), Ok(right)) => {
                left.push_str(&right);
                V::String(left)
            }
            (left, right) => {
                let mut units = match left {
                    Ok(s) => s.encode_utf16().collect(),
                    Err(u) => u,
                };
                match right {
                    Ok(s) => units.extend(s.encode_utf16()),
                    Err(u) => units.extend(u),
                }
                match String::from_utf16(&units) {
                    Ok(s) => V::String(s),
                    Err(_) => V::StringUnits(units),
                }
            }
        });
    }
    if let (Some(left), Some(right)) = (a.as_utf16_vec(), b.as_utf16_vec()) {
        return match op {
            Eq => Some(V::Boolean(left == right)),
            Ne => Some(V::Boolean(left != right)),
            _ => None,
        };
    }
    if let (V::Boolean(a), V::Boolean(b)) = (&a, &b) {
        return Some(V::Boolean(match op {
            And | AndAnd => *a && *b,
            Or | OrOr => *a || *b,
            Xor | Ne => a != b,
            Eq => a == b,
            _ => return None,
        }));
    }
    let a = if let V::Char(v) = a {
        V::Int(v as i32)
    } else {
        a
    };
    let b = if let V::Char(v) = b {
        V::Int(v as i32)
    } else {
        b
    };
    if matches!(op, Shl | Shr | Ushr) {
        let shift = match b {
            V::Int(v) => v as u32,
            V::Long(v) => v as u32,
            _ => return None,
        };
        return Some(match a {
            V::Int(v) => V::Int(match op {
                Shl => v.wrapping_shl(shift),
                Shr => v.wrapping_shr(shift),
                _ => (v as u32).wrapping_shr(shift) as i32,
            }),
            V::Long(v) => V::Long(match op {
                Shl => v.wrapping_shl(shift),
                Shr => v.wrapping_shr(shift),
                _ => (v as u64).wrapping_shr(shift) as i64,
            }),
            _ => return None,
        });
    }
    let ty = if matches!(a, V::Double(_)) || matches!(b, V::Double(_)) {
        Ty::Double
    } else if matches!(a, V::Float(_)) || matches!(b, V::Float(_)) {
        Ty::Float
    } else if matches!(a, V::Long(_)) || matches!(b, V::Long(_)) {
        Ty::Long
    } else {
        Ty::Int
    };
    macro_rules! calculate {
        ($a:expr, $b:expr, $variant:ident, $add:ident, $sub:ident, $mul:ident, $div:ident, $rem:ident) => {{
            let (a, b) = ($a, $b);
            Some(match op {
                Eq => V::Boolean(a == b),
                Ne => V::Boolean(a != b),
                Lt => V::Boolean(a < b),
                Le => V::Boolean(a <= b),
                Gt => V::Boolean(a > b),
                Ge => V::Boolean(a >= b),
                Add => V::$variant(a.$add(b)),
                Sub => V::$variant(a.$sub(b)),
                Mul => V::$variant(a.$mul(b)),
                Div => V::$variant(a.$div(b)?),
                Rem => V::$variant(a.$rem(b)?),
                And => V::$variant(a & b),
                Or => V::$variant(a | b),
                Xor => V::$variant(a ^ b),
                _ => return None,
            })
        }};
    }
    match (a.cast(&ty)?, b.cast(&ty)?) {
        (V::Int(a), V::Int(b)) => {
            // checked division rejects zero but MIN / -1 wraps in Java.
            if matches!(op, Div | Rem) && b == 0 {
                return None;
            }
            if matches!(op, Div) {
                return Some(V::Int(a.wrapping_div(b)));
            }
            if matches!(op, Rem) {
                return Some(V::Int(a.wrapping_rem(b)));
            }
            calculate!(
                a,
                b,
                Int,
                wrapping_add,
                wrapping_sub,
                wrapping_mul,
                checked_div,
                checked_rem
            )
        }
        (V::Long(a), V::Long(b)) => {
            if matches!(op, Div | Rem) && b == 0 {
                return None;
            }
            if matches!(op, Div) {
                return Some(V::Long(a.wrapping_div(b)));
            }
            if matches!(op, Rem) {
                return Some(V::Long(a.wrapping_rem(b)));
            }
            calculate!(
                a,
                b,
                Long,
                wrapping_add,
                wrapping_sub,
                wrapping_mul,
                checked_div,
                checked_rem
            )
        }
        (V::Float(a), V::Float(b)) => float_binary(op, a as f64, b as f64, true),
        (V::Double(a), V::Double(b)) => float_binary(op, a, b, false),
        _ => None,
    }
}

fn float_binary(op: &BinaryOp, a: f64, b: f64, single: bool) -> Option<ConstantValue> {
    use BinaryOp::*;
    use ConstantValue as V;
    if single && matches!(op, Add | Sub | Mul | Div | Rem) {
        let (a, b) = (a as f32, b as f32);
        return Some(V::Float(match op {
            Add => a + b,
            Sub => a - b,
            Mul => a * b,
            Div => a / b,
            Rem => a % b,
            _ => unreachable!(),
        }));
    }
    let value = match op {
        Eq => return Some(V::Boolean(a == b)),
        Ne => return Some(V::Boolean(a != b)),
        Lt => return Some(V::Boolean(a < b)),
        Le => return Some(V::Boolean(a <= b)),
        Gt => return Some(V::Boolean(a > b)),
        Ge => return Some(V::Boolean(a >= b)),
        Add => a + b,
        Sub => a - b,
        Mul => a * b,
        Div => a / b,
        Rem => a % b,
        _ => return None,
    };
    Some(if single {
        V::Float(value as f32)
    } else {
        V::Double(value)
    })
}

pub fn register_constants<'a>(catalog: &ClassCatalog, types: impl Iterator<Item = &'a TypeDecl>) {
    fn collect<'a>(decl: &'a TypeDecl, fields: &mut HashMap<(String, String), &'a FieldDecl>) {
        for field in &decl.fields {
            if field.access_flags & crate::classfile::ACC_FINAL != 0 && field.initializer.is_some()
            {
                fields.insert((decl.name.to_string(), field.name.to_string()), field);
            }
        }
        for nested in &decl.inner_types {
            collect(nested, fields);
        }
    }
    fn field_value(
        key: &(String, String),
        fields: &HashMap<(String, String), &FieldDecl>,
        active: &mut HashSet<(String, String)>,
        done: &mut HashSet<(String, String)>,
        catalog: &ClassCatalog,
    ) -> Option<ConstantValue> {
        if let Some(value) = catalog.constant_value(&key.0, &key.1) {
            return Some(value);
        }
        if done.contains(key) || !active.insert(key.clone()) {
            return None;
        }
        let result = fields.get(key).and_then(|field| {
            evaluate(&field.body, field.initializer?, &mut |owner, name| {
                let unqualified = owner.is_none();
                let mut owner = owner.unwrap_or(&key.0).to_string();
                loop {
                    if let Some(reference) =
                        catalog.resolve_field(&Ty::Class(Ustr::from(&owner)), name)
                    {
                        return field_value(
                            &(reference.owner, reference.name),
                            fields,
                            active,
                            done,
                            catalog,
                        );
                    }
                    if !unqualified {
                        return None;
                    }
                    let (outer, _) = owner.rsplit_once('$')?;
                    owner = outer.to_string();
                }
            })?
            .cast(&field.ty)
        });
        active.remove(key);
        done.insert(key.clone());
        if let Some(value) = &result {
            catalog.insert_constant(&key.0, &key.1, value.clone());
        }
        result
    }
    let mut fields = HashMap::new();
    for decl in types {
        collect(decl, &mut fields);
    }
    let mut active = HashSet::new();
    let mut done = HashSet::new();
    for key in fields.keys() {
        field_value(key, &fields, &mut active, &mut done, catalog);
    }
}
