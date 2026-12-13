//! The array rank limit is checked by javac's Gen, after attribution.
//! This grammar certifies an entire ordinary class, never just an array token.
//! Its phase ordering targets Java 21. Java 8 adds synthetic null-array casts.
use super::{DrawDiagnosticReport, position, render_error_list};
use crate::{
    ast::JavaSyntaxKind as K,
    lexer::{LexedToken, Lexer},
    parser::Parser,
};
use std::{collections::HashSet, path::Path};
#[derive(Clone, Copy, PartialEq, Eq)]
enum Base {
    Primitive(K),
    Object,
    String,
    Void,
}
#[derive(Clone, Copy)]
struct Type {
    base: Base,
    rank: usize,
}
#[derive(Clone, Copy)]
enum Initializer {
    Absent,
    Null,
    Literal,
    Array(Type, usize),
}
struct Grammar {
    tokens: Vec<LexedToken>,
    pos: usize,
    abstract_class: bool,
    fields: HashSet<String>,
    methods: HashSet<String>,
    field_errors: Vec<usize>,
    instance_errors: Vec<usize>,
    method_errors: Vec<usize>,
    static_errors: Vec<usize>,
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
    fn offset(&self) -> Option<usize> {
        Some(u32::from(self.tokens.get(self.pos)?.range.start()) as usize)
    }
    fn name(&mut self) -> Option<String> {
        let t = self.tokens.get(self.pos)?;
        if t.kind != K::Ident
            || t.text.is_empty()
            || t.text.len() > 128
            || !t
                .text
                .bytes()
                .enumerate()
                .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit()))
        {
            return None;
        }
        self.pos += 1;
        Some(t.text.clone())
    }
    fn modifiers(&mut self) -> Option<HashSet<K>> {
        let mut set = HashSet::new();
        while let Some(k) = self.tokens.get(self.pos).map(|t| t.kind) {
            if !matches!(
                k,
                K::PublicKw
                    | K::PrivateKw
                    | K::ProtectedKw
                    | K::StaticKw
                    | K::FinalKw
                    | K::AbstractKw
                    | K::TransientKw
                    | K::VolatileKw
            ) {
                break;
            }
            if !set.insert(k) {
                return None;
            }
            self.pos += 1;
        }
        if [K::PublicKw, K::PrivateKw, K::ProtectedKw]
            .iter()
            .filter(|k| set.contains(k))
            .count()
            > 1
        {
            return None;
        }
        Some(set)
    }
    fn rank(&mut self) -> Option<usize> {
        let mut n = 0;
        while self.eat(K::LBrack) {
            if !self.eat(K::RBrack) {
                return None;
            }
            n += 1;
            if n > 512 {
                return None;
            }
        }
        Some(n)
    }
    fn base(&mut self) -> Option<Base> {
        let token = self.tokens.get(self.pos)?;
        let base = match token.kind {
            K::VoidKw => Base::Void,
            K::BooleanKw
            | K::ByteKw
            | K::ShortKw
            | K::CharKw
            | K::IntKw
            | K::LongKw
            | K::FloatKw
            | K::DoubleKw => Base::Primitive(token.kind),
            K::Ident if token.text == "Object" => Base::Object,
            K::Ident if token.text == "String" => Base::String,
            _ => return None,
        };
        self.pos += 1;
        Some(base)
    }
    fn type_(&mut self) -> Option<Type> {
        let base = self.base()?;
        let rank = self.rank()?;
        if base == Base::Void && rank != 0 {
            return None;
        }
        Some(Type { base, rank })
    }
    fn initializer(&mut self, declared: Type) -> Option<Initializer> {
        if !self.eat(K::Eq) {
            return Some(Initializer::Absent);
        }
        if self.eat(K::NullKw) {
            return (declared.rank > 0 || matches!(declared.base, Base::Object | Base::String))
                .then_some(Initializer::Null);
        }
        // An explicit Object upcast contributes no dimension check of its own.
        let cast = self.eat(K::LParen);
        if cast {
            if self.name()?.as_str() != "Object" || !self.eat(K::RParen) {
                return None;
            }
        }
        if self.at(K::NewKw) {
            let offset = self.offset()?;
            self.pos += 1;
            let element = Type {
                base: self.base()?,
                rank: 0,
            };
            if element.base == Base::Void {
                return None;
            }
            let (mut rank, mut sized, mut empty) = (0, 0, false);
            while self.eat(K::LBrack) {
                rank += 1;
                if rank > 512 {
                    return None;
                }
                if self.eat(K::RBrack) {
                    empty = true;
                } else {
                    if empty {
                        return None;
                    }
                    let t = self.tokens.get(self.pos)?;
                    if t.kind != K::IntLiteral || !matches!(t.text.as_str(), "0" | "1") {
                        return None;
                    }
                    self.pos += 1;
                    if !self.eat(K::RBrack) {
                        return None;
                    }
                    sized += 1;
                }
            }
            if sized == 0 {
                return None;
            }
            let ty = Type {
                base: element.base,
                rank,
            };
            let assignable = if cast {
                declared.base == Base::Object && declared.rank == 0
            } else {
                (declared.base == Base::Object && declared.rank == 0)
                    || (declared.rank == rank
                        && (declared.base == element.base
                            || (declared.base == Base::Object && element.base == Base::String)))
            };
            return assignable.then_some(Initializer::Array(ty, offset));
        }
        if cast || declared.rank != 0 {
            return None;
        }
        let token = self.tokens.get(self.pos)?;
        let valid = match declared.base {
            Base::Primitive(K::BooleanKw) => matches!(token.kind, K::TrueKw | K::FalseKw),
            Base::Primitive(K::CharKw) => {
                token.kind == K::CharLiteral && super::supported_character(&token.text)
            }
            Base::Primitive(_) => {
                token.kind == K::IntLiteral && matches!(token.text.as_str(), "0" | "1")
            }
            Base::String => {
                token.kind == K::StringLiteral
                    && token.text.len() <= 1024
                    && super::string_escape_diagnostics(&token.text, token.kind, 0)
                        .is_some_and(|e| e.is_empty())
            }
            Base::Object | Base::Void => false,
        };
        if !valid {
            return None;
        }
        self.pos += 1;
        Some(Initializer::Literal)
    }
    fn field(
        &mut self,
        prefix: Type,
        name: String,
        offset: usize,
        modifiers: &HashSet<K>,
    ) -> Option<()> {
        if prefix.base == Base::Void
            || modifiers.contains(&K::AbstractKw)
            || (modifiers.contains(&K::FinalKw) && modifiers.contains(&K::VolatileKw))
        {
            return None;
        }
        let (mut name, mut offset) = (name, offset);
        loop {
            let rank = prefix.rank + self.rank()?;
            if rank > 512 || !self.fields.insert(name) || self.fields.len() > 32 {
                return None;
            }
            let ty = Type {
                base: prefix.base,
                rank,
            };
            let init = self.initializer(ty)?;
            if modifiers.contains(&K::FinalKw) && matches!(init, Initializer::Absent) {
                return None;
            }
            if rank > 255 {
                self.field_errors.push(offset);
            }
            if let Initializer::Array(created, pos) = init {
                if created.rank > 255 {
                    if modifiers.contains(&K::StaticKw) {
                        self.static_errors.push(pos);
                    } else {
                        self.instance_errors.push(pos);
                    }
                }
            }
            if self.eat(K::Semi) {
                return Some(());
            }
            if !self.eat(K::Comma) {
                return None;
            }
            offset = self.offset()?;
            name = self.name()?;
        }
    }
    fn method(
        &mut self,
        mut result: Type,
        name: String,
        offset: usize,
        modifiers: &HashSet<K>,
    ) -> Option<()> {
        if !self.methods.insert(name.clone())
            || self.methods.len() > 16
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
            || modifiers.contains(&K::TransientKw)
            || modifiers.contains(&K::VolatileKw)
        {
            return None;
        }
        if !self.eat(K::LParen) {
            return None;
        }
        let mut parameters = Vec::new();
        let mut names = HashSet::new();
        if !self.eat(K::RParen) {
            loop {
                self.eat(K::FinalKw);
                let mut ty = self.type_()?;
                if ty.base == Base::Void {
                    return None;
                }
                let pos = self.offset()?;
                if !names.insert(self.name()?) {
                    return None;
                }
                ty.rank += self.rank()?;
                if ty.rank > 512 {
                    return None;
                }
                parameters.push((ty, pos));
                if parameters.len() > 4 {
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
        result.rank += self.rank()?;
        if result.rank > 512 || result.base == Base::Void && result.rank != 0 {
            return None;
        }
        let abstract_ = modifiers.contains(&K::AbstractKw);
        if abstract_ {
            if !self.abstract_class
                || modifiers
                    .iter()
                    .any(|k| matches!(k, K::StaticKw | K::PrivateKw | K::FinalKw))
                || !self.eat(K::Semi)
            {
                return None;
            }
        } else {
            if !self.eat(K::LBrace) {
                return None;
            }
            if !(result.base == Base::Void && result.rank == 0) {
                if !(result.rank > 0 || matches!(result.base, Base::Object | Base::String))
                    || !self.eat(K::ReturnKw)
                    || !self.eat(K::NullKw)
                    || !self.eat(K::Semi)
                {
                    return None;
                }
            }
            if !self.eat(K::RBrace) {
                return None;
            }
        }
        if result.rank > 255 || parameters.iter().any(|(ty, _)| ty.rank > 255) {
            self.method_errors.push(offset);
        }
        if !abstract_ {
            for (ty, pos) in parameters {
                if ty.rank > 255 {
                    self.method_errors.push(pos);
                }
            }
        }
        Some(())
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
    if source.contains("\\u") {
        return None;
    }
    let parse = parse_cache.get_or_init(|| Parser::parse(source));
    if !parse.errors.is_empty()
        || !parse.literal_errors.is_empty()
        || !parse.integer_overflows.is_empty()
    {
        return None;
    }
    let path = Path::new(filename);
    if path.extension()?.to_str()? != "java" {
        return None;
    }
    let parent = path.parent()?;
    // Classpath/source lookups or malformed archives can add earlier diagnostics.
    let mut roots = classpath
        .iter()
        .flat_map(|entry| std::env::split_paths(entry))
        .collect::<Vec<_>>();
    if roots.is_empty() {
        roots.push(std::env::current_dir().ok()?);
    }
    if roots.iter().any(|root| {
        !root.is_dir()
            || ["Object.class", "Object.java", "String.class", "String.java"]
                .iter()
                .any(|name| root.join(name).exists())
    }) || ["Object.java", "String.java"]
        .iter()
        .any(|name| parent.join(name).exists())
    {
        return None;
    }
    let mut grammar = Grammar {
        tokens: Lexer::new(source)
            .filter(|t| !matches!(t.kind, K::Whitespace | K::Comment))
            .collect(),
        pos: 0,
        abstract_class: false,
        fields: HashSet::new(),
        methods: HashSet::new(),
        field_errors: Vec::new(),
        instance_errors: Vec::new(),
        method_errors: Vec::new(),
        static_errors: Vec::new(),
    };
    let modifiers = grammar.modifiers()?;
    if modifiers
        .iter()
        .any(|k| !matches!(k, K::PublicKw | K::AbstractKw))
    {
        return None;
    }
    grammar.abstract_class = modifiers.contains(&K::AbstractKw);
    if !grammar.eat(K::ClassKw) {
        return None;
    }
    let name = grammar.name()?;
    if name != path.file_stem()?.to_str()?
        || matches!(name.as_str(), "Object" | "String")
        || !grammar.eat(K::LBrace)
    {
        return None;
    }
    while !grammar.at(K::RBrace) {
        if grammar.eat(K::Semi) {
            continue;
        }
        let modifiers = grammar.modifiers()?;
        let ty = grammar.type_()?;
        let offset = grammar.offset()?;
        let name = grammar.name()?;
        if grammar.at(K::LParen) {
            grammar.method(ty, name, offset, &modifiers)?;
        } else {
            grammar.field(ty, name, offset, &modifiers)?;
        }
    }
    grammar.eat(K::RBrace);
    while grammar.eat(K::Semi) {}
    if grammar.pos != grammar.tokens.len() {
        return None;
    }
    // normalizeDefs checks all fields before any method. The implicit constructor
    // receives instance initializers, and synthetic <clinit> follows source methods.
    let mut seen = HashSet::new();
    let errors = grammar
        .field_errors
        .into_iter()
        .chain(grammar.instance_errors)
        .chain(grammar.method_errors)
        .chain(grammar.static_errors)
        .filter(|offset| seen.insert(*offset))
        .map(|offset| {
            let (line, column) = position(source, offset);
            format!(
                "{}:{line}:{column}: compiler.err.limit.dimensions",
                path.file_name().unwrap().to_str().unwrap()
            )
        })
        .collect::<Vec<_>>();
    if errors.is_empty() || errors.len() > 100 {
        return None;
    }
    Some(DrawDiagnosticReport {
        complete: true,
        output: render_error_list(&errors),
    })
}
