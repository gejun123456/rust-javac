//! Closed non-generic call applicability. Each name has exactly one source
//! declaration; there are no inherited candidates, imports, inference, varargs,
//! unknown expressions, or unchecked conversions to hide another diagnostic.
use super::{DrawDiagnosticReport, known_conversions::Primitive, position, render_error_list};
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
    "String",
    "Number",
    "Boolean",
    "Byte",
    "Short",
    "Character",
    "Integer",
    "Long",
    "Float",
    "Double",
];
const OBJECT_METHODS: &[&str] = &[
    "getClass",
    "hashCode",
    "equals",
    "clone",
    "toString",
    "notify",
    "notifyAll",
    "wait",
    "finalize",
];
#[derive(Clone, Debug, PartialEq, Eq)]
enum Type {
    Primitive(Primitive),
    Named(String),
    Array(Box<Type>),
    Null,
}
impl Type {
    fn reference(&self) -> bool {
        !matches!(self, Self::Primitive(_))
    }
    fn display(&self) -> String {
        match self {
            Self::Primitive(p) => p.name().into(),
            Self::Named(n) => {
                if BOOT.contains(&n.as_str()) {
                    format!("java.lang.{n}")
                } else {
                    n.clone()
                }
            }
            Self::Array(t) => format!("{}[]", t.display()),
            Self::Null => "compiler.misc.type.null".into(),
        }
    }
    fn known(&self, classes: &HashMap<String, Class>) -> bool {
        match self {
            Self::Named(n) => BOOT.contains(&n.as_str()) || classes.contains_key(n),
            Self::Array(t) => t.known(classes),
            _ => true,
        }
    }
}
fn converts(from: &Type, to: &Type) -> bool {
    if from == to {
        return true;
    }
    if *from == Type::Null {
        return to.reference();
    }
    match (from, to) {
        (Type::Primitive(a), Type::Primitive(b)) => a.widens(*b),
        (Type::Primitive(p), _) => converts(&Type::Named(p.boxed_name().into()), to),
        (Type::Named(n), Type::Primitive(p)) => {
            Primitive::wrapper(n).is_some_and(|actual| actual.widens(*p))
        }
        (_, Type::Named(n)) if n == "Object" => from.reference(),
        (Type::Named(a), Type::Named(b)) if b == "Number" => Primitive::wrapper(a)
            .is_some_and(|p| !matches!(p, Primitive::Boolean | Primitive::Char)),
        (Type::Array(a), Type::Array(b)) => a.reference() && b.reference() && converts(a, b),
        _ => false,
    }
}
struct Parameter {
    name: String,
    ty: Type,
}
struct Method {
    name: String,
    parameters: Vec<Parameter>,
    static_: bool,
    private: bool,
}
struct Class {
    public: bool,
    fields: HashSet<String>,
    field_types: Vec<Type>,
    methods: HashMap<String, Method>,
    constructor: Option<Method>,
}
struct Call {
    owner: String,
    target: String,
    constructor: bool,
    caller_static: bool,
    offset: usize,
    arguments: Vec<Type>,
    context: usize,
}
struct Schema {
    classes: HashMap<String, Class>,
    class_order: Vec<String>,
    calls: Vec<Call>,
    field_initializers: Vec<(Type, Type)>,
}
struct Grammar {
    tokens: Vec<LexedToken>,
    pos: usize,
    context: usize,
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
        let mut ty = if let Some(p) = Primitive::keyword(self.tokens.get(self.pos)?.kind) {
            self.pos += 1;
            Type::Primitive(p)
        } else {
            Type::Named(self.name()?)
        };
        if self.eat(K::LBrack) {
            if !self.eat(K::RBrack) {
                return None;
            }
            ty = Type::Array(Box::new(ty));
        }
        Some(ty)
    }
    fn parameters(&mut self) -> Option<Vec<Parameter>> {
        if !self.eat(K::LParen) {
            return None;
        }
        let mut params = Vec::new();
        if self.eat(K::RParen) {
            return Some(params);
        }
        loop {
            if params.len() >= 4 {
                return None;
            }
            let ty = self.ty()?;
            let name = self.name()?;
            if params.iter().any(|p: &Parameter| p.name == name) {
                return None;
            }
            params.push(Parameter { name, ty });
            if self.eat(K::RParen) {
                return Some(params);
            }
            if !self.eat(K::Comma) {
                return None;
            }
        }
    }
    fn argument(&mut self, parameters: &[Parameter]) -> Option<Type> {
        let sign = self.eat(K::Minus) || self.eat(K::Plus);
        let t = self.tokens.get(self.pos)?;
        let ty = match t.kind {
            K::IntLiteral | K::LongLiteral => {
                let digits = t.text.trim_end_matches(['l', 'L']);
                if digits.len() > 19
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                    || digits.len() > 1 && digits.starts_with('0')
                {
                    return None;
                }
                Type::Primitive(if t.kind == K::LongLiteral {
                    Primitive::Long
                } else {
                    Primitive::Int
                })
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
                Type::Primitive(if t.text.ends_with(['f', 'F']) {
                    Primitive::Float
                } else {
                    Primitive::Double
                })
            }
            K::TrueKw | K::FalseKw if !sign => Type::Primitive(Primitive::Boolean),
            K::CharLiteral if !sign => {
                let body = t.text.strip_prefix('\'')?.strip_suffix('\'')?;
                let mut chars = body.chars();
                let c = chars.next()?;
                if c == '\\' || c.len_utf16() != 1 || chars.next().is_some() {
                    return None;
                }
                Type::Primitive(Primitive::Char)
            }
            K::StringLiteral if !sign && t.text.len() <= 1024 => Type::Named("String".into()),
            K::NullKw if !sign => Type::Null,
            K::Ident if !sign => parameters.iter().find(|p| p.name == t.text)?.ty.clone(),
            _ => return None,
        };
        self.pos += 1;
        Some(ty)
    }
    fn arguments(&mut self, parameters: &[Parameter]) -> Option<Vec<Type>> {
        if !self.eat(K::LParen) {
            return None;
        }
        let mut args = Vec::new();
        if self.eat(K::RParen) {
            return Some(args);
        }
        loop {
            if args.len() >= 8 {
                return None;
            }
            args.push(self.argument(parameters)?);
            if self.eat(K::RParen) {
                return Some(args);
            }
            if !self.eat(K::Comma) {
                return None;
            }
        }
    }
    fn call(&mut self, owner: &str, parameters: &[Parameter], static_: bool) -> Option<Call> {
        let offset = u32::from(self.tokens.get(self.pos)?.range.start()) as usize;
        let constructor = self.eat(K::NewKw);
        let target = self.name()?;
        let arguments = self.arguments(parameters)?;
        if constructor && self.eat(K::LBrace) && !self.eat(K::RBrace) {
            return None;
        }
        Some(Call {
            owner: owner.into(),
            target,
            constructor,
            caller_static: static_,
            offset,
            arguments,
            context: self.context,
        })
    }
    fn schema(&mut self) -> Option<Schema> {
        let mut schema = Schema {
            classes: HashMap::new(),
            class_order: Vec::new(),
            calls: Vec::new(),
            field_initializers: Vec::new(),
        };
        while self.pos < self.tokens.len() {
            if self.eat(K::Semi) {
                continue;
            }
            if schema.classes.len() >= 4 {
                return None;
            }
            let public = self.eat(K::PublicKw);
            if !self.eat(K::ClassKw) {
                return None;
            }
            let owner = self.name()?;
            if BOOT.contains(&owner.as_str())
                || schema.classes.contains_key(&owner)
                || !self.eat(K::LBrace)
            {
                return None;
            }
            let mut class = Class {
                public,
                fields: HashSet::new(),
                field_types: Vec::new(),
                methods: HashMap::new(),
                constructor: None,
            };
            let mut members = 0;
            while !self.eat(K::RBrace) {
                if members >= 24 {
                    return None;
                }
                members += 1;
                self.context += 1;
                if self.eat(K::Semi) {
                    continue;
                }
                let private = if self.eat(K::PublicKw) {
                    false
                } else if self.eat(K::PrivateKw) {
                    true
                } else {
                    self.eat(K::ProtectedKw);
                    false
                };
                let static_ = self.eat(K::StaticKw);
                let void = self.eat(K::VoidKw);
                let constructor = !void
                    && self.at(K::Ident)
                    && self.tokens.get(self.pos).is_some_and(|t| t.text == owner)
                    && self
                        .tokens
                        .get(self.pos + 1)
                        .is_some_and(|t| t.kind == K::LParen);
                if void || constructor {
                    let name = self.name()?;
                    if constructor && (static_ || class.constructor.is_some())
                        || !constructor
                            && (class.methods.len() >= 12
                                || class.methods.contains_key(&name)
                                || OBJECT_METHODS.contains(&name.as_str()))
                    {
                        return None;
                    }
                    let parameters = self.parameters()?;
                    if !self.eat(K::LBrace) {
                        return None;
                    }
                    if constructor {
                        if !self.eat(K::RBrace) {
                            return None;
                        }
                    } else {
                        let mut count = 0;
                        while !self.eat(K::RBrace) {
                            if count >= 32 {
                                return None;
                            }
                            count += 1;
                            if self.eat(K::Semi) {
                                continue;
                            }
                            schema.calls.push(self.call(&owner, &parameters, static_)?);
                            if !self.eat(K::Semi) {
                                return None;
                            }
                        }
                    }
                    let method = Method {
                        name,
                        parameters,
                        static_,
                        private,
                    };
                    if constructor {
                        class.constructor = Some(method);
                    } else {
                        class.methods.insert(method.name.clone(), method);
                    }
                } else {
                    let ty = self.ty()?;
                    let name = self.name()?;
                    if class.fields.len() >= 16 || !class.fields.insert(name) {
                        return None;
                    }
                    class.field_types.push(ty.clone());
                    if self.eat(K::Eq) {
                        let initializer = if self.eat(K::NullKw) {
                            Type::Null
                        } else {
                            if !self.at(K::NewKw) {
                                return None;
                            }
                            let call = self.call(&owner, &[], static_)?;
                            let target = Type::Named(call.target.clone());
                            schema.calls.push(call);
                            target
                        };
                        schema.field_initializers.push((initializer, ty));
                    }
                    if !self.eat(K::Semi) {
                        return None;
                    }
                }
            }
            schema.class_order.push(owner.clone());
            schema.classes.insert(owner, class);
        }
        Some(schema)
    }
}
fn list(types: impl IntoIterator<Item = Type>) -> String {
    let names = types.into_iter().map(|t| t.display()).collect::<Vec<_>>();
    if names.is_empty() {
        "compiler.misc.no.args".into()
    } else {
        names.join(",")
    }
}
impl Schema {
    fn report(&self, source: &str, filename: &str) -> Option<DrawDiagnosticReport> {
        let mut errors = Vec::new();
        let mut error_context = None;
        for class in self.classes.values() {
            if class.field_types.iter().any(|t| !t.known(&self.classes))
                || class
                    .methods
                    .values()
                    .chain(class.constructor.iter())
                    .flat_map(|m| &m.parameters)
                    .any(|p| !p.ty.known(&self.classes))
            {
                return None;
            }
        }
        if self
            .field_initializers
            .iter()
            .any(|(from, to)| !converts(from, to))
        {
            return None;
        }
        for call in &self.calls {
            if call.arguments.iter().any(|t| !t.known(&self.classes)) {
                return None;
            }
            let default;
            let (owner, method) = if call.constructor {
                let class = self.classes.get(&call.target)?;
                let method = if let Some(method) = &class.constructor {
                    method
                } else {
                    default = Method {
                        name: call.target.clone(),
                        parameters: Vec::new(),
                        private: false,
                        static_: false,
                    };
                    &default
                };
                if method.private && call.owner != call.target {
                    return None;
                }
                (&call.target, method)
            } else {
                let method = self.classes.get(&call.owner)?.methods.get(&call.target)?;
                if call.caller_static && !method.static_ {
                    return None;
                }
                (&call.owner, method)
            };
            let reason = if call.arguments.len() != method.parameters.len() {
                Some("compiler.misc.arg.length.mismatch".to_owned())
            } else {
                call.arguments.iter().zip(&method.parameters).find(|(actual,formal)|!converts(actual,&formal.ty)).map(|(actual,formal)|{
                let fragment=if matches!((actual,&formal.ty),(Type::Primitive(a),Type::Primitive(b)) if *a!=Primitive::Boolean && *b!=Primitive::Boolean){"possible.loss.of.precision"}else{"inconvertible.types"};
                format!("compiler.misc.no.conforming.assignment.exists: (compiler.misc.{fragment}: {}, {})",actual.display(),formal.ty.display())
            })
            };
            if let Some(reason) = reason {
                // Attr can visit different field/method bodies in a phase-specific
                // order. Only one erroneous member is certified here; repeated
                // independent calls within that member retain statement order.
                if errors.len() >= 32 || error_context.is_some_and(|old| old != call.context) {
                    return None;
                }
                error_context = Some(call.context);
                let kind = if call.constructor {
                    "constructor"
                } else {
                    "method"
                };
                let (line, column) = position(source, call.offset);
                errors.push(format!("{filename}:{line}:{column}: compiler.err.cant.apply.symbol: kindname.{kind}, {}, {}, {}, kindname.class, {owner}, ({reason})",call.target,list(method.parameters.iter().map(|p|p.ty.clone())),list(call.arguments.iter().cloned())));
            }
        }
        (!errors.is_empty()).then(|| DrawDiagnosticReport {
            complete: true,
            output: render_error_list(&errors),
        })
    }
}
pub(super) fn report(
    sources: &[(String, String)],
    classpath: &[String],
    output_dir: &str,
    parse_cache: &super::SourceParse,
) -> Option<DrawDiagnosticReport> {
    let output = Path::new(output_dir);
    if sources.len() != 1
        || output.exists() && !output.is_dir()
        || output.join("module-info.class").exists()
    {
        return None;
    }
    let (filename, source) = &sources[0];
    let path = Path::new(filename);
    if path.extension()?.to_str()? != "java" || source.contains("\\u") {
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
        context: 0,
    };
    let schema = grammar.schema()?;
    let stem = path.file_stem()?.to_str()?;
    if schema.class_order.first().is_none_or(|name| name != stem)
        || schema
            .classes
            .iter()
            .any(|(name, class)| class.public && name != stem)
    {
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
            entry.join(format!("{name}.class")).exists()
                || entry.join(format!("{name}.java")).exists()
                || entry.join(format!("java/lang/{name}.class")).exists()
                || entry.join(format!("java/lang/{name}.java")).exists()
        })
    }) {
        return None;
    }
    schema.report(source, path.file_name()?.to_str()?)
}
