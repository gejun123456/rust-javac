//! A whole-source proof for one ordinary conversion diagnostic. The finite
//! type universe has no inference variables, captures, raw/unchecked casts,
//! annotations, inheritance, or independently executable unknown expressions.
use super::{DrawDiagnosticReport, position, render_error_list};
use crate::{
    ast::JavaSyntaxKind as K,
    lexer::{LexedToken, Lexer},
    parser::Parser,
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

const BOOT: &[&str] = &[
    "Object",
    "Number",
    "String",
    "Comparable",
    "Boolean",
    "Byte",
    "Short",
    "Character",
    "Integer",
    "Long",
    "Float",
    "Double",
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Primitive {
    Boolean,
    Byte,
    Short,
    Char,
    Int,
    Long,
    Float,
    Double,
}
impl Primitive {
    pub(super) fn keyword(kind: K) -> Option<Self> {
        Some(match kind {
            K::BooleanKw => Self::Boolean,
            K::ByteKw => Self::Byte,
            K::ShortKw => Self::Short,
            K::CharKw => Self::Char,
            K::IntKw => Self::Int,
            K::LongKw => Self::Long,
            K::FloatKw => Self::Float,
            K::DoubleKw => Self::Double,
            _ => return None,
        })
    }
    pub(super) fn wrapper(name: &str) -> Option<Self> {
        Some(match name {
            "Boolean" => Self::Boolean,
            "Byte" => Self::Byte,
            "Short" => Self::Short,
            "Character" => Self::Char,
            "Integer" => Self::Int,
            "Long" => Self::Long,
            "Float" => Self::Float,
            "Double" => Self::Double,
            _ => return None,
        })
    }
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Boolean => "boolean",
            Self::Byte => "byte",
            Self::Short => "short",
            Self::Char => "char",
            Self::Int => "int",
            Self::Long => "long",
            Self::Float => "float",
            Self::Double => "double",
        }
    }
    pub(super) fn boxed_name(self) -> &'static str {
        match self {
            Self::Boolean => "Boolean",
            Self::Byte => "Byte",
            Self::Short => "Short",
            Self::Char => "Character",
            Self::Int => "Integer",
            Self::Long => "Long",
            Self::Float => "Float",
            Self::Double => "Double",
        }
    }
    fn numeric(self) -> bool {
        self != Self::Boolean
    }
    fn integral_constant(self) -> bool {
        matches!(self, Self::Byte | Self::Short | Self::Char | Self::Int)
    }
    pub(super) fn widens(self, to: Self) -> bool {
        self == to
            || matches!(
                (self, to),
                (
                    Self::Byte,
                    Self::Short | Self::Int | Self::Long | Self::Float | Self::Double
                ) | (
                    Self::Short | Self::Char,
                    Self::Int | Self::Long | Self::Float | Self::Double
                ) | (Self::Int, Self::Long | Self::Float | Self::Double)
                    | (Self::Long, Self::Float | Self::Double)
                    | (Self::Float, Self::Double)
            )
    }
    fn contains(self, n: i64) -> bool {
        match self {
            Self::Byte => i8::try_from(n).is_ok(),
            Self::Short => i16::try_from(n).is_ok(),
            Self::Char => u16::try_from(n).is_ok(),
            Self::Int => i32::try_from(n).is_ok(),
            _ => false,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    Primitive(Primitive),
    Wrapper(Primitive),
    Object,
    Number,
    String,
    Comparable(Primitive),
    Null,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Type {
    base: Base,
    array: bool,
}
impl Type {
    fn scalar(base: Base) -> Self {
        Self { base, array: false }
    }
    fn primitive(self) -> Option<Primitive> {
        if self.array {
            return None;
        }
        match self.base {
            Base::Primitive(p) => Some(p),
            _ => None,
        }
    }
    fn reference(self) -> bool {
        self.array || !matches!(self.base, Base::Primitive(_))
    }
    fn display(self) -> String {
        let base = match self.base {
            Base::Primitive(p) => p.name().to_owned(),
            Base::Wrapper(p) => format!("java.lang.{}", p.boxed_name()),
            Base::Object => "java.lang.Object".into(),
            Base::Number => "java.lang.Number".into(),
            Base::String => "java.lang.String".into(),
            Base::Comparable(p) => format!("java.lang.Comparable<java.lang.{}>", p.boxed_name()),
            Base::Null => "compiler.misc.type.null".into(),
        };
        format!("{base}{}", if self.array { "[]" } else { "" })
    }
}
fn reference_subtype(from: Type, to: Type) -> bool {
    if from == to {
        return true;
    }
    if from.base == Base::Null && !from.array {
        return to.reference();
    }
    if to == Type::scalar(Base::Object) {
        return from.reference();
    }
    match (from.array, to.array) {
        (true, true) => {
            let from = Type::scalar(from.base);
            let to = Type::scalar(to.base);
            from.reference() && to.reference() && reference_subtype(from, to)
        }
        (true, _) | (_, true) => false,
        _ => match (from.base, to.base) {
            (Base::Wrapper(p), Base::Number) => !matches!(p, Primitive::Boolean | Primitive::Char),
            (Base::Wrapper(p), Base::Comparable(q)) => p == q,
            _ => false,
        },
    }
}
fn assignable(from: Type, to: Type, constant: Option<i64>) -> bool {
    if from == to {
        return true;
    }
    if let (Some(from), Some(to)) = (from.primitive(), to.primitive()) {
        return from.widens(to)
            || from.integral_constant() && constant.is_some_and(|n| to.contains(n));
    }
    if let Some(from) = from.primitive() {
        if let Base::Wrapper(to_primitive) = to.base
            && !to.array
            && matches!(
                to_primitive,
                Primitive::Byte | Primitive::Short | Primitive::Char
            )
            && from.integral_constant()
            && constant.is_some_and(|n| to_primitive.contains(n))
        {
            return true;
        }
        return reference_subtype(Type::scalar(Base::Wrapper(from)), to);
    }
    if let Some(to) = to.primitive() {
        return !from.array && matches!(from.base,Base::Wrapper(p) if p.widens(to));
    }
    reference_subtype(from, to)
}
fn castable(from: Type, to: Type) -> bool {
    if let Some(target) = to.primitive() {
        if let Some(source) = from.primitive() {
            return source == target || source.numeric() && target.numeric();
        }
        return assignable(from, to, None)
            || reference_subtype(Type::scalar(Base::Wrapper(target)), from);
    }
    // Only reifiable array cast targets are in this grammar. Class casts and
    // parameterized reference casts need an independent unchecked-warning proof.
    if !to.array {
        return false;
    }
    if reference_subtype(from, to) || reference_subtype(to, from) {
        return true;
    }
    if from.array {
        let (a, b) = (Type::scalar(from.base), Type::scalar(to.base));
        return a.reference()
            && b.reference()
            && (reference_subtype(a, b) || reference_subtype(b, a));
    }
    false
}
struct ConversionError {
    found: Type,
    required: Type,
    offset: usize,
    precision: bool,
}
struct Value {
    ty: Type,
    constant: Option<i64>,
    offset: usize,
    literal_float: bool,
    error: Option<ConversionError>,
}
struct Grammar {
    tokens: Vec<LexedToken>,
    pos: usize,
    fields: HashMap<String, (Type, bool)>,
    methods: HashSet<String>,
    errors: Vec<ConversionError>,
}
impl Grammar {
    fn at(&self, k: K) -> bool {
        self.tokens.get(self.pos).is_some_and(|t| t.kind == k)
    }
    fn eat(&mut self, k: K) -> bool {
        if self.at(k) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn name(&mut self) -> Option<String> {
        let t = self.tokens.get(self.pos)?;
        if t.kind != K::Ident
            || t.text.is_empty()
            || t.text.len() > 128
            || t.text == "_"
            || !t
                .text
                .bytes()
                .enumerate()
                .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || i > 0 && b.is_ascii_digit())
        {
            return None;
        }
        self.pos += 1;
        Some(t.text.clone())
    }
    fn ty(&mut self) -> Option<Type> {
        let t = self.tokens.get(self.pos)?;
        let base = if let Some(p) = Primitive::keyword(t.kind) {
            self.pos += 1;
            Base::Primitive(p)
        } else {
            let name = self.name()?;
            if let Some(p) = Primitive::wrapper(&name) {
                Base::Wrapper(p)
            } else {
                match name.as_str() {
                    "Object" => Base::Object,
                    "Number" => Base::Number,
                    "String" => Base::String,
                    "Comparable" => {
                        if !self.eat(K::Lt) {
                            return None;
                        }
                        let p = Primitive::wrapper(&self.name()?)?;
                        if !self.eat(K::Gt) {
                            return None;
                        }
                        Base::Comparable(p)
                    }
                    _ => return None,
                }
            }
        };
        let array = self.eat(K::LBrack);
        if array && (!self.eat(K::RBrack) || matches!(base, Base::Comparable(_))) {
            return None;
        }
        Some(Type { base, array })
    }
    fn atom(&mut self, parameters: &HashMap<String, Type>) -> Option<Value> {
        let offset = u32::from(self.tokens.get(self.pos)?.range.start()) as usize;
        let negative = self.eat(K::Minus);
        let positive = !negative && self.eat(K::Plus);
        let t = self.tokens.get(self.pos)?;
        let mut constant = None;
        let mut literal_float = false;
        let ty = match t.kind {
            K::IntLiteral | K::LongLiteral => {
                let digits = t.text.trim_end_matches(['l', 'L']);
                if digits.len() > 19
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                    || digits.len() > 1 && digits.starts_with('0')
                {
                    return None;
                }
                let n = digits.parse::<i128>().ok()? * if negative { -1 } else { 1 };
                let n = i64::try_from(n).ok()?;
                let p = if t.kind == K::LongLiteral {
                    Primitive::Long
                } else {
                    if i32::try_from(n).is_err() {
                        return None;
                    }
                    Primitive::Int
                };
                constant = Some(n);
                Type::scalar(Base::Primitive(p))
            }
            K::FloatLiteral => {
                let digits = t.text.trim_end_matches(['f', 'F', 'd', 'D']);
                if digits.len() > 12
                    || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    || digits.bytes().filter(|b| *b == b'.').count() > 1
                    || !digits.bytes().any(|b| b.is_ascii_digit())
                {
                    return None;
                }
                literal_float = true;
                Type::scalar(Base::Primitive(if t.text.ends_with(['f', 'F']) {
                    Primitive::Float
                } else {
                    Primitive::Double
                }))
            }
            K::CharLiteral if !negative && !positive => {
                let body = t.text.strip_prefix('\'')?.strip_suffix('\'')?;
                let mut chars = body.chars();
                let c = chars.next()?;
                if c == '\\' || c.len_utf16() != 1 || chars.next().is_some() {
                    return None;
                }
                constant = Some(c as i64);
                Type::scalar(Base::Primitive(Primitive::Char))
            }
            K::TrueKw | K::FalseKw if !negative && !positive => {
                Type::scalar(Base::Primitive(Primitive::Boolean))
            }
            K::NullKw if !negative && !positive => Type::scalar(Base::Null),
            K::StringLiteral if !negative && !positive && t.text.len() <= 1024 => {
                Type::scalar(Base::String)
            }
            K::Ident if !negative && !positive => *parameters.get(&t.text)?,
            _ => return None,
        };
        self.pos += 1;
        Some(Value {
            ty,
            constant,
            offset,
            literal_float,
            error: None,
        })
    }
    fn value(&mut self, parameters: &HashMap<String, Type>) -> Option<Value> {
        if !self.at(K::LParen) {
            return self.atom(parameters);
        }
        let offset = u32::from(self.tokens.get(self.pos)?.range.start()) as usize;
        self.pos += 1;
        let target = self.ty()?;
        if target.primitive().is_none() && !target.array || !self.eat(K::RParen) {
            return None;
        }
        let mut value = self.atom(parameters)?;
        // Numeric literal folding through float/double -> integral casts is
        // outside this small proof; ordinary parameter casts remain known.
        if value.literal_float
            && target
                .primitive()
                .is_some_and(|p| p.integral_constant() || p == Primitive::Long)
        {
            return None;
        }
        if !castable(value.ty, target) {
            value.error = Some(ConversionError {
                found: value.ty,
                required: target,
                offset: value.offset,
                precision: false,
            });
            value.constant = None;
        } else if let Some(n) = value.constant {
            value.constant = match target.primitive() {
                Some(Primitive::Byte) => Some(n as i8 as i64),
                Some(Primitive::Short) => Some(n as i16 as i64),
                Some(Primitive::Char) => Some(n as u16 as i64),
                Some(Primitive::Int) => Some(n as i32 as i64),
                Some(Primitive::Long) => Some(n),
                _ => None,
            };
        }
        value.ty = target;
        value.offset = offset;
        value.literal_float = false;
        Some(value)
    }
    fn assignment(&mut self, target: Type, parameters: &HashMap<String, Type>) -> Option<()> {
        let value = self.value(parameters)?;
        if let Some(error) = value.error {
            // Do not infer how an erroneous inner cast recovers into another
            // independently invalid outer assignment or return conversion.
            if !assignable(value.ty, target, None) {
                return None;
            }
            self.errors.push(error);
        } else if !assignable(value.ty, target, value.constant) {
            // A valid cast followed by a failing outer conversion needs a
            // separate anchor/recovery audit; all current originals fail the cast.
            if self
                .tokens
                .iter()
                .find(|t| u32::from(t.range.start()) as usize == value.offset)
                .is_some_and(|t| t.kind == K::LParen)
            {
                return None;
            }
            let precision = matches!((value.ty.primitive(),target.primitive()),(Some(a),Some(b)) if a.numeric() && b.numeric());
            self.errors.push(ConversionError {
                found: value.ty,
                required: target,
                offset: value.offset,
                precision,
            });
        }
        Some(())
    }
    fn block(
        &mut self,
        parameters: &HashMap<String, Type>,
        static_: bool,
        initializer: bool,
    ) -> Option<()> {
        let mut locals = parameters.keys().cloned().collect::<HashSet<_>>();
        let mut count = 0;
        while !self.eat(K::RBrace) {
            if count >= 32 {
                return None;
            }
            count += 1;
            if self.eat(K::Semi) {
                continue;
            }
            if self.at(K::Ident)
                && self
                    .tokens
                    .get(self.pos + 1)
                    .is_some_and(|t| t.kind == K::Eq)
            {
                if initializer {
                    return None;
                }
                let name = self.name()?;
                if locals.contains(&name) {
                    return None;
                }
                let (ty, field_static) = *self.fields.get(&name)?;
                if static_ && !field_static {
                    return None;
                }
                self.pos += 1;
                self.assignment(ty, parameters)?;
            } else {
                let ty = self.ty()?;
                let name = self.name()?;
                if !locals.insert(name) || !self.eat(K::Eq) {
                    return None;
                }
                self.assignment(ty, parameters)?;
            }
            if !self.eat(K::Semi) {
                return None;
            }
        }
        Some(())
    }
    fn source(&mut self) -> Option<String> {
        self.eat(K::PublicKw);
        if !self.eat(K::ClassKw) {
            return None;
        }
        let owner = self.name()?;
        if BOOT.contains(&owner.as_str()) || !self.eat(K::LBrace) {
            return None;
        }
        let mut members = 0;
        while !self.eat(K::RBrace) {
            if members >= 32 {
                return None;
            }
            members += 1;
            if self.eat(K::Semi) {
                continue;
            }
            if self.eat(K::LBrace) {
                self.block(&HashMap::new(), false, true)?;
                continue;
            }
            let visibility =
                self.eat(K::PublicKw) || self.eat(K::PrivateKw) || self.eat(K::ProtectedKw);
            let static_ = self.eat(K::StaticKw);
            if static_ && self.eat(K::LBrace) {
                if visibility {
                    return None;
                }
                self.block(&HashMap::new(), true, true)?;
                continue;
            }
            let result = if self.eat(K::VoidKw) {
                None
            } else {
                Some(self.ty()?)
            };
            let name = self.name()?;
            if self.eat(K::LParen) {
                if self.methods.len() >= 16
                    || !self.methods.insert(name.clone())
                    || [
                        "getClass",
                        "hashCode",
                        "equals",
                        "clone",
                        "toString",
                        "notify",
                        "notifyAll",
                        "wait",
                        "finalize",
                    ]
                    .contains(&name.as_str())
                {
                    return None;
                }
                let mut parameters = HashMap::new();
                if !self.eat(K::RParen) {
                    loop {
                        let ty = self.ty()?;
                        let name = self.name()?;
                        if parameters.len() >= 4 || parameters.insert(name, ty).is_some() {
                            return None;
                        }
                        if self.eat(K::RParen) {
                            break;
                        }
                        if !self.eat(K::Comma) {
                            return None;
                        }
                    }
                }
                if !self.eat(K::LBrace) {
                    return None;
                }
                if let Some(result) = result {
                    if !self.eat(K::ReturnKw) {
                        return None;
                    }
                    self.assignment(result, &parameters)?;
                    if !self.eat(K::Semi) || !self.eat(K::RBrace) {
                        return None;
                    }
                } else {
                    self.block(&parameters, static_, false)?;
                }
            } else {
                let ty = result?;
                if self.fields.len() >= 16 || self.fields.insert(name, (ty, static_)).is_some() {
                    return None;
                }
                if self.eat(K::Eq) {
                    self.assignment(ty, &HashMap::new())?;
                }
                if !self.eat(K::Semi) {
                    return None;
                }
            }
        }
        while self.eat(K::Semi) {}
        (self.pos == self.tokens.len()).then_some(owner)
    }
}

pub(super) fn report(
    sources: &[(String, String)],
    classpath: &[String],
    output_dir: &str,
    parse_cache: &super::SourceParse,
) -> Option<DrawDiagnosticReport> {
    if Path::new(output_dir).exists() && !Path::new(output_dir).is_dir() {
        return None;
    }
    if sources.len() != 1 || Path::new(output_dir).join("module-info.class").exists() {
        return None;
    }
    let (filename, source) = &sources[0];
    let path = Path::new(filename);
    if source.contains("\\u") || path.extension()?.to_str()? != "java" {
        return None;
    }
    let parse = parse_cache.get_or_init(|| Parser::parse(source));
    if !parse.errors.is_empty()
        || !parse.literal_errors.is_empty()
        || !parse.integer_overflows.is_empty()
    {
        return None;
    }
    let mut grammar = Grammar {
        tokens: Lexer::new(source)
            .filter(|t| !matches!(t.kind, K::Whitespace | K::Comment))
            .collect(),
        pos: 0,
        fields: HashMap::new(),
        methods: HashSet::new(),
        errors: Vec::new(),
    };
    if grammar.source()? != path.file_stem()?.to_str()? || grammar.errors.len() != 1 {
        return None;
    }
    let mut entries = classpath
        .iter()
        .flat_map(|entry| std::env::split_paths(entry))
        .collect::<Vec<PathBuf>>();
    if entries.iter().any(|p| !p.is_dir()) {
        return None;
    }
    entries.push(path.parent()?.to_path_buf());
    entries.push(std::env::current_dir().ok()?);
    if entries.iter().any(|entry| {
        BOOT.iter().any(|name| {
            entry.join(format!("{name}.java")).exists()
                || entry.join(format!("{name}.class")).exists()
                || entry.join(format!("java/lang/{name}.java")).exists()
                || entry.join(format!("java/lang/{name}.class")).exists()
        })
    }) {
        return None;
    }
    let error = grammar.errors.pop()?;
    let (line, column) = position(source, error.offset);
    let fragment = if error.precision {
        "possible.loss.of.precision"
    } else {
        "inconvertible.types"
    };
    let output = format!(
        "{}:{line}:{column}: compiler.err.prob.found.req: (compiler.misc.{fragment}: {}, {})",
        path.file_name()?.to_str()?,
        error.found.display(),
        error.required.display()
    );
    Some(DrawDiagnosticReport {
        complete: true,
        output: render_error_list(&[output]),
    })
}
