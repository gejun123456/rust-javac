//! Whole-source attribution proof for a binary return-only overload pair.
use super::{DrawDiagnosticReport, position, render_error_list};
use crate::{
    ast::JavaSyntaxKind as K,
    lexer::{LexedToken, Lexer},
    parser::Parser,
};
use std::{collections::HashSet, path::Path};

struct Grammar {
    tokens: Vec<LexedToken>,
    pos: usize,
}
impl Grammar {
    fn eat(&mut self, kind: K) -> bool {
        if self
            .tokens
            .get(self.pos)
            .is_some_and(|token| token.kind == kind)
        {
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
                .all(|(i, b)| b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit()))
        {
            return None;
        }
        self.pos += 1;
        Some(token.text.clone())
    }
    fn type_name(&mut self) -> Option<String> {
        let name = self.name()?;
        (![
            "Object", "String", "var", "yield", "record", "sealed", "permits",
        ]
        .contains(&name.as_str()))
        .then_some(name)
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
    let mut grammar = Grammar {
        tokens: Lexer::new(source)
            .filter(|token| !matches!(token.kind, K::Whitespace | K::Comment))
            .collect(),
        pos: 0,
    };
    grammar.eat(K::PublicKw);
    if !grammar.eat(K::ClassKw) {
        return None;
    }
    let owner = grammar.type_name()?;
    if owner != path.file_stem()?.to_str()? || !grammar.eat(K::LBrace) {
        return None;
    }
    let mut methods = HashSet::new();
    let mut target: Option<String> = None;
    let mut calls = Vec::new();
    loop {
        if grammar.eat(K::RBrace) {
            break;
        }
        // Exactly one ordinary parameter makes receiver lookup unambiguous.
        if !grammar.eat(K::PublicKw) && !grammar.eat(K::PrivateKw) {
            grammar.eat(K::ProtectedKw);
        }
        grammar.eat(K::StaticKw);
        if !grammar.eat(K::VoidKw) {
            return None;
        }
        let method = grammar.name()?;
        if methods.len() >= 16
            || !methods.insert(method.clone())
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
            .contains(&method.as_str())
            || !grammar.eat(K::LParen)
        {
            return None;
        }
        let parameter_type = grammar.type_name()?;
        if parameter_type == owner || target.as_ref().is_some_and(|old| old != &parameter_type) {
            return None;
        }
        target = Some(parameter_type);
        let parameter = grammar.name()?;
        if !grammar.eat(K::RParen) || !grammar.eat(K::LBrace) {
            return None;
        }
        while !grammar.eat(K::RBrace) {
            if grammar.eat(K::Semi) {
                continue;
            }
            if grammar.name()? != parameter {
                return None;
            }
            let offset = u32::from(grammar.tokens.get(grammar.pos)?.range.start()) as usize;
            if !grammar.eat(K::Dot) {
                return None;
            }
            let member = grammar.name()?;
            if !grammar.eat(K::LParen)
                || !grammar.eat(K::RParen)
                || !grammar.eat(K::Semi)
                || calls.len() >= 64
            {
                return None;
            }
            calls.push((member, offset));
        }
    }
    while grammar.eat(K::Semi) {}
    if grammar.pos != grammar.tokens.len() || calls.is_empty() {
        return None;
    }
    let target = target?;
    if [target.as_str(), "Object", "String"].iter().any(|name| {
        path.parent()
            .is_none_or(|parent| parent.join(format!("{name}.java")).exists())
    }) {
        return None;
    }
    let (member, _) = crate::compiler::ambiguous_return_on_classpath(classpath, &target)?;
    if calls.iter().any(|(name, _)| name != &member) {
        return None;
    }
    let errors = calls.iter().map(|(_,offset)| {
        let (line,column) = position(source,*offset);
        Some(format!("{}:{line}:{column}: compiler.err.ref.ambiguous: {member}, kindname.method, {member}(), {target}, kindname.method, {member}(), {target}", path.file_name()?.to_str()?))
    }).collect::<Option<Vec<_>>>()?;
    Some(DrawDiagnosticReport {
        complete: true,
        output: render_error_list(&errors),
    })
}
