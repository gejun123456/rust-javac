//! A closed attribution proof for ordinary reference overloads, including
//! varargs methods and constructors. No inferred, imported, or functional type
//! participates. Unknown applicability or recovery never grants completeness.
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
    "String",
    "Number",
    "Integer",
    "Long",
    "Throwable",
    "Exception",
    "RuntimeException",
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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Type {
    name: String,
    array: bool,
}
#[derive(Clone)]
struct Parameter {
    name: String,
    ty: Type,
}
#[derive(Clone)]
enum Argument {
    Null,
    Typed(Type),
}
struct Call {
    name: String,
    constructor: bool,
    offset: usize,
    arguments: Vec<Argument>,
}
struct Method {
    name: String,
    constructor: bool,
    static_: bool,
    varargs: bool,
    parameters: Vec<Parameter>,
    calls: Vec<Call>,
}
struct Schema {
    owner: String,
    interfaces: HashMap<String, Vec<String>>,
    methods: Vec<Method>,
}
struct Grammar {
    tokens: Vec<LexedToken>,
    pos: usize,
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
        let token = self.tokens.get(self.pos)?;
        if token.kind != K::Ident
            || token.text.is_empty()
            || token.text.len() > 128
            || token.text == "_"
            || !token
                .text
                .bytes()
                .enumerate()
                .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || i > 0 && b.is_ascii_digit())
        {
            return None;
        }
        self.pos += 1;
        Some(token.text.clone())
    }
    fn type_name(&mut self) -> Option<String> {
        let name = self.name()?;
        (!["var", "yield", "record", "sealed", "permits"].contains(&name.as_str())).then_some(name)
    }
    fn ty(&mut self) -> Option<Type> {
        let name = self.type_name()?;
        let array = self.eat(K::LBrack);
        if array && !self.eat(K::RBrack) {
            return None;
        }
        Some(Type { name, array })
    }
    fn parameters(&mut self) -> Option<(Vec<Parameter>, bool)> {
        if !self.eat(K::LParen) {
            return None;
        }
        let mut parameters = Vec::new();
        let mut varargs = false;
        if self.eat(K::RParen) {
            return Some((parameters, false));
        }
        loop {
            if parameters.len() >= 4 || varargs {
                return None;
            }
            let mut ty = self.ty()?;
            varargs = self.eat(K::Ellipsis);
            if varargs {
                if ty.array {
                    return None;
                }
                ty.array = true;
            }
            let name = self.name()?;
            if parameters.iter().any(|p: &Parameter| p.name == name) {
                return None;
            }
            parameters.push(Parameter { name, ty });
            if self.eat(K::RParen) {
                return Some((parameters, varargs));
            }
            if !self.eat(K::Comma) {
                return None;
            }
        }
    }
    fn arguments(&mut self, parameters: &[Parameter]) -> Option<Vec<Argument>> {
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
            args.push(if self.eat(K::NullKw) {
                Argument::Null
            } else if self.eat(K::NewKw) {
                let name = self.type_name()?;
                if !["Object", "String", "Exception", "RuntimeException"].contains(&name.as_str())
                    || !self.eat(K::LParen)
                    || !self.eat(K::RParen)
                {
                    return None;
                }
                Argument::Typed(Type { name, array: false })
            } else {
                let name = self.name()?;
                Argument::Typed(parameters.iter().find(|p| p.name == name)?.ty.clone())
            });
            if self.eat(K::RParen) {
                return Some(args);
            }
            if !self.eat(K::Comma) {
                return None;
            }
        }
    }
    fn schema(&mut self) -> Option<Schema> {
        self.eat(K::PublicKw);
        if !self.eat(K::ClassKw) {
            return None;
        }
        let owner = self.type_name()?;
        if BOOT.contains(&owner.as_str()) || !self.eat(K::LBrace) {
            return None;
        }
        let mut schema = Schema {
            owner,
            interfaces: HashMap::new(),
            methods: Vec::new(),
        };
        while !self.eat(K::RBrace) {
            if self.eat(K::Semi) {
                continue;
            }
            if self.eat(K::InterfaceKw) {
                let name = self.type_name()?;
                if schema.interfaces.len() >= 8
                    || name == schema.owner
                    || BOOT.contains(&name.as_str())
                    || schema.interfaces.contains_key(&name)
                {
                    return None;
                }
                let mut parents = Vec::new();
                if self.eat(K::ExtendsKw) {
                    loop {
                        let parent = self.type_name()?;
                        if parents.len() >= 4 || parents.contains(&parent) {
                            return None;
                        }
                        parents.push(parent);
                        if !self.eat(K::Comma) {
                            break;
                        }
                    }
                }
                if !self.eat(K::LBrace) || !self.eat(K::RBrace) {
                    return None;
                }
                schema.interfaces.insert(name, parents);
                continue;
            }
            if schema.methods.len() >= 24 {
                return None;
            }
            if !self.eat(K::PublicKw) && !self.eat(K::PrivateKw) {
                self.eat(K::ProtectedKw);
            }
            let static_ = self.eat(K::StaticKw);
            let constructor = !self.eat(K::VoidKw);
            let name = self.name()?;
            if constructor && (name != schema.owner || static_)
                || !constructor && (name == schema.owner || OBJECT_METHODS.contains(&name.as_str()))
            {
                return None;
            }
            let (parameters, varargs) = self.parameters()?;
            if !self.eat(K::LBrace) {
                return None;
            }
            let mut calls = Vec::new();
            while !self.eat(K::RBrace) {
                if constructor || calls.len() >= 64 {
                    return None;
                }
                if self.eat(K::Semi) {
                    continue;
                }
                let offset = u32::from(self.tokens.get(self.pos)?.range.start()) as usize;
                let constructor = self.eat(K::NewKw);
                let name = self.name()?;
                if constructor && name != schema.owner {
                    return None;
                }
                let arguments = self.arguments(&parameters)?;
                if !self.eat(K::Semi) {
                    return None;
                }
                calls.push(Call {
                    name,
                    constructor,
                    offset,
                    arguments,
                });
            }
            schema.methods.push(Method {
                name,
                constructor,
                static_,
                varargs,
                parameters,
                calls,
            });
        }
        while self.eat(K::Semi) {}
        (self.pos == self.tokens.len()).then_some(schema)
    }
}

impl Schema {
    fn known(&self, ty: &Type) -> bool {
        BOOT.contains(&ty.name.as_str()) || self.interfaces.contains_key(&ty.name)
    }
    fn valid(&self) -> bool {
        for parents in self.interfaces.values() {
            if parents.iter().any(|p| !self.interfaces.contains_key(p)) {
                return false;
            }
        }
        // Empty interfaces may inherit a DAG, but an enter error from a cycle
        // or repeated erased signature must suppress this attribution proof.
        for name in self.interfaces.keys() {
            let mut pending = self.interfaces[name].clone();
            let mut visited = HashSet::new();
            while let Some(next) = pending.pop() {
                if &next == name {
                    return false;
                }
                if visited.insert(next.clone()) {
                    pending.extend(self.interfaces[&next].iter().cloned());
                }
            }
        }
        let mut signatures = HashSet::new();
        self.methods.iter().all(|m| {
            m.parameters.iter().all(|p| self.known(&p.ty))
                && signatures.insert((
                    m.constructor,
                    m.name.clone(),
                    m.parameters
                        .iter()
                        .map(|p| p.ty.clone())
                        .collect::<Vec<_>>(),
                ))
        })
    }
    fn scalar_subtype(&self, from: &str, to: &str) -> bool {
        if from == to || to == "Object" {
            return true;
        }
        let mut pending = vec![from.to_owned()];
        let mut visited = HashSet::new();
        while let Some(name) = pending.pop() {
            if name == to {
                return true;
            }
            if !visited.insert(name.clone()) {
                continue;
            }
            if let Some(parents) = self.interfaces.get(&name) {
                pending.extend(parents.iter().cloned());
            } else if let Some(parent) = match name.as_str() {
                "String" | "Number" | "Throwable" => Some("Object"),
                "Integer" | "Long" => Some("Number"),
                "Exception" => Some("Throwable"),
                "RuntimeException" => Some("Exception"),
                _ => None,
            } {
                pending.push(parent.to_owned());
            }
        }
        false
    }
    fn subtype(&self, from: &Type, to: &Type) -> bool {
        match (from.array, to.array) {
            (true, false) => to.name == "Object",
            (false, true) => false,
            _ => self.scalar_subtype(&from.name, &to.name),
        }
    }
    fn expanded(&self, m: &Method, length: usize, variable: bool) -> Option<Vec<Type>> {
        if !variable || !m.varargs {
            return (m.parameters.len() == length)
                .then(|| m.parameters.iter().map(|p| p.ty.clone()).collect());
        }
        if length < m.parameters.len().saturating_sub(1) {
            return None;
        }
        let mut result = m.parameters[..m.parameters.len() - 1]
            .iter()
            .map(|p| p.ty.clone())
            .collect::<Vec<_>>();
        let mut element = m.parameters.last()?.ty.clone();
        element.array = false;
        while result.len() < length {
            result.push(element.clone());
        }
        Some(result)
    }
    fn applicable(&self, m: &Method, args: &[Argument], variable: bool) -> bool {
        if variable && !m.varargs {
            return false;
        }
        self.expanded(m, args.len(), variable)
            .is_some_and(|formals| {
                formals.iter().zip(args).all(|(formal, arg)| match arg {
                    Argument::Null => true,
                    Argument::Typed(ty) => self.subtype(ty, formal),
                })
            })
    }
    fn more_specific(
        &self,
        left: &Method,
        right: &Method,
        actual_count: usize,
        variable: bool,
    ) -> bool {
        let length = actual_count
            .max(left.parameters.len())
            .max(right.parameters.len());
        let (Some(left), Some(right)) = (
            self.expanded(left, length, variable),
            self.expanded(right, length, variable),
        ) else {
            return false;
        };
        left.iter().zip(&right).all(|(a, b)| self.subtype(a, b))
    }
    fn ambiguity(&self, call: &Call, caller: &Method) -> Option<Option<(usize, usize)>> {
        let group = self
            .methods
            .iter()
            .enumerate()
            .filter(|(_, m)| m.constructor == call.constructor && m.name == call.name)
            .collect::<Vec<_>>();
        // A default constructor is valid only for an empty argument list.
        if call.constructor && group.is_empty() {
            return call.arguments.is_empty().then_some(None);
        }
        if !call.constructor && caller.static_ && group.iter().any(|(_, m)| !m.static_) {
            return None;
        }
        let mut variable = false;
        let mut applicable = group
            .iter()
            .copied()
            .filter(|(_, m)| self.applicable(m, &call.arguments, false))
            .collect::<Vec<_>>();
        if applicable.is_empty() {
            variable = true;
            applicable = group
                .into_iter()
                .filter(|(_, m)| self.applicable(m, &call.arguments, true))
                .collect();
        }
        // A fixed-arity use of varargs with an inexact final argument can
        // produce a non-varargs-call warning (null, or String[] -> Object[]).
        // Certify only an exactly typed array argument; no warning recovery.
        if !variable
            && applicable.iter().any(|(_, m)| {
                m.varargs
                    && !matches!(call.arguments.last(), Some(Argument::Typed(actual))
                if m.parameters.last().is_some_and(|p| &p.ty == actual))
            })
        {
            return None;
        }
        if applicable.len() == 1 {
            return Some(None);
        }
        if applicable.is_empty() {
            return None;
        }
        if applicable.iter().any(|(i, m)| {
            applicable.iter().all(|(j, n)| {
                i == j
                    || self.more_specific(m, n, call.arguments.len(), variable)
                        && !self.more_specific(n, m, call.arguments.len(), variable)
            })
        }) {
            return Some(None);
        }
        // With more maximal candidates, javac's diagnostic pair also depends
        // on candidate enumeration and recovery. Keep that case incomplete.
        if applicable.len() != 2 {
            return None;
        }
        Some(Some((applicable[0].0, applicable[1].0)))
    }
    fn signature(&self, m: &Method) -> String {
        let parameters = m
            .parameters
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let base = if BOOT.contains(&p.ty.name.as_str()) {
                    format!("java.lang.{}", p.ty.name)
                } else {
                    format!("{}.{}", self.owner, p.ty.name)
                };
                format!(
                    "{base}{}",
                    if m.varargs && i + 1 == m.parameters.len() {
                        "..."
                    } else if p.ty.array {
                        "[]"
                    } else {
                        ""
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("{}({parameters})", m.name)
    }
}

pub(super) fn report(
    sources: &[(String, String)],
    classpath: &[String],
    output_dir: &str,
    parse_cache: &super::SourceParse,
) -> Option<DrawDiagnosticReport> {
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
    };
    let schema = grammar.schema()?;
    if schema.owner != path.file_stem()?.to_str()? || !schema.valid() {
        return None;
    }
    let mut entries = classpath
        .iter()
        .flat_map(|entry| std::env::split_paths(entry))
        .collect::<Vec<PathBuf>>();
    if entries.iter().any(|entry| !entry.is_dir()) {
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
    let mut errors = Vec::new();
    for caller in &schema.methods {
        for call in &caller.calls {
            if let Some((left, right)) = schema.ambiguity(call, caller)? {
                if errors.len() >= 64 {
                    return None;
                }
                let kind = if call.constructor {
                    "constructor"
                } else {
                    "method"
                };
                let (line, column) = position(source, call.offset);
                errors.push(format!("{}:{line}:{column}: compiler.err.ref.ambiguous: {}, kindname.{kind}, {}, {}, kindname.{kind}, {}, {}",path.file_name()?.to_str()?,call.name,schema.signature(&schema.methods[left]),schema.owner,schema.signature(&schema.methods[right]),schema.owner));
            }
        }
    }
    (!errors.is_empty()).then(|| DrawDiagnosticReport {
        complete: true,
        output: render_error_list(&errors),
    })
}
