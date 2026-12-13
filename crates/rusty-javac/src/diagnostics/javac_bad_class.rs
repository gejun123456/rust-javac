use super::{DrawDiagnosticReport, position, render_error_list};
use crate::{
    ast::JavaSyntaxKind as K,
    compiler::BadMemberKind,
    lexer::{LexedToken, Lexer},
    parser::Parser,
};
use std::path::Path;

struct Grammar {
    tokens: Vec<LexedToken>,
    pos: usize,
}
impl Grammar {
    fn at(&self, kind: K) -> bool {
        self.tokens
            .get(self.pos)
            .is_some_and(|token| token.kind == kind)
    }
    fn eat(&mut self, kind: K) -> bool {
        if self.at(kind) {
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
            || !token.text.bytes().enumerate().all(|(index, byte)| {
                byte.is_ascii_alphabetic() || byte == b'_' || (index > 0 && byte.is_ascii_digit())
            })
        {
            return None;
        }
        self.pos += 1;
        Some(token.text.clone())
    }
    fn named(&mut self, name: &str) -> bool {
        self.name().is_some_and(|actual| actual == name)
    }
}

/// A whole-source proof: one class with one initializer, containing only
/// repeated access to a single malformed binary member. No other enter or
/// attribution diagnostic can be produced by this grammar and classpath.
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
    let stem = path.file_stem()?.to_str()?;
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
    let owner = grammar.name()?;
    if owner != stem || !grammar.eat(K::LBrace) || !grammar.eat(K::LBrace) {
        return None;
    }
    let mut first: Option<(String, String, BadMemberKind, usize)> = None;
    let mut uses_println = false;
    while !grammar.at(K::RBrace) {
        if grammar.eat(K::Semi) {
            continue;
        }
        let printing = grammar.at(K::Ident);
        if printing {
            if !grammar.named("System")
                || !grammar.eat(K::Dot)
                || !grammar.named("out")
                || !grammar.eat(K::Dot)
                || !grammar.named("println")
                || !grammar.eat(K::LParen)
            {
                return None;
            }
            uses_println = true;
        }
        if !grammar.eat(K::NewKw) {
            return None;
        }
        let offset = u32::from(grammar.tokens.get(grammar.pos)?.range.start()) as usize;
        let target = grammar.name()?;
        if target == owner
            || (printing && target == "System")
            || !grammar.eat(K::LParen)
            || !grammar.eat(K::RParen)
            || !grammar.eat(K::Dot)
        {
            return None;
        }
        let member = grammar.name()?;
        let kind = if printing {
            if !grammar.eat(K::RParen) {
                return None;
            }
            BadMemberKind::Field
        } else {
            if !grammar.eat(K::LParen) || !grammar.eat(K::RParen) {
                return None;
            }
            BadMemberKind::Method
        };
        if !grammar.eat(K::Semi) {
            return None;
        }
        if let Some((first_target, first_member, first_kind, _)) = &first {
            if first_target != &target || first_member != &member || *first_kind != kind {
                return None;
            }
        } else {
            first = Some((target, member, kind, offset));
        }
    }
    if !grammar.eat(K::RBrace) || !grammar.eat(K::RBrace) {
        return None;
    }
    while grammar.eat(K::Semi) {}
    if grammar.pos != grammar.tokens.len() {
        return None;
    }
    let (target, member, kind, offset) = first?;
    if uses_println && owner == "System" {
        return None;
    }
    if path.parent()?.join(format!("{target}.java")).exists()
        || (uses_println && path.parent()?.join("System.java").exists())
    {
        return None;
    }
    let binary = crate::compiler::bad_member_on_classpath(classpath, &target, uses_println)?;
    if binary.kind != kind || binary.member != member {
        return None;
    }
    let (line, column) = position(source, offset);
    let error = format!(
        "{}:{line}:{column}: {}",
        path.file_name()?.to_str()?,
        binary
            .reason
            .cant_access(&target, &format!("{target}.class"))
    );
    Some(DrawDiagnosticReport {
        complete: true,
        output: render_error_list(&[error]),
    })
}

fn integer_constant(grammar: &mut Grammar, target: K, negative: bool) -> bool {
    let Some(token) = grammar.tokens.get(grammar.pos) else {
        return false;
    };
    if !matches!(token.kind, K::IntLiteral | K::LongLiteral)
        || (token.kind == K::LongLiteral && !matches!(target, K::LongKw | K::FloatKw | K::DoubleKw))
    {
        return false;
    }
    let text = token.text.trim_end_matches(['l', 'L']);
    if text.is_empty()
        || !text.bytes().all(|byte| byte.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return false;
    }
    let Ok(value) = text.parse::<u64>() else {
        return false;
    };
    let bits = match target {
        K::ByteKw => 8,
        K::ShortKw => 16,
        _ if token.kind == K::LongLiteral => 64,
        _ => 32,
    };
    let bound = if bits == 64 {
        1u64 << 63
    } else {
        1u64 << (bits - 1)
    };
    if value > bound - u64::from(!negative) {
        return false;
    }
    grammar.pos += 1;
    true
}
fn field_constant(grammar: &mut Grammar, ty: K) -> bool {
    if ty == K::Ident {
        let Some(token) = grammar.tokens.get(grammar.pos) else {
            return false;
        };
        if token.kind != K::StringLiteral
            || token.text.len() > 1024
            || !super::string_escape_diagnostics(&token.text, token.kind, 0)
                .is_some_and(|errors| errors.is_empty())
        {
            return false;
        }
        grammar.pos += 1;
        return true;
    }
    if ty == K::BooleanKw {
        return grammar.eat(K::TrueKw) || grammar.eat(K::FalseKw);
    }
    if ty == K::CharKw {
        let Some(token) = grammar.tokens.get(grammar.pos) else {
            return false;
        };
        if token.kind != K::CharLiteral || !super::supported_character(&token.text) {
            return false;
        }
        grammar.pos += 1;
        return true;
    }
    let negative = grammar.eat(K::Minus);
    if !negative {
        grammar.eat(K::Plus);
    }
    if matches!(ty, K::FloatKw | K::DoubleKw) {
        let Some(token) = grammar.tokens.get(grammar.pos) else {
            return false;
        };
        if (token.kind == K::FloatLiteral || (ty == K::DoubleKw && token.kind == K::DoubleLiteral))
            && super::bounded_float(&token.text)
        {
            grammar.pos += 1;
            return true;
        }
    }
    integer_constant(grammar, ty, negative)
}

/// A missing inherited interface is completed in a source extends clause.
/// Literal fields cannot add attribution errors; other members remain unknown.
pub(super) fn missing_interface_report(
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
    let owner = grammar.name()?;
    if path.file_stem()?.to_str()? != owner || !grammar.eat(K::ExtendsKw) {
        return None;
    }
    let offset = u32::from(grammar.tokens.get(grammar.pos)?.range.start()) as usize;
    let target = grammar.name()?;
    if target == owner || !grammar.eat(K::LBrace) {
        return None;
    }
    let mut fields = std::collections::HashSet::new();
    let mut uses_string = false;
    while !grammar.at(K::RBrace) {
        if grammar.eat(K::Semi) {
            continue;
        }
        let mut modifiers = std::collections::HashSet::new();
        while let Some(kind) = grammar.tokens.get(grammar.pos).map(|token| token.kind) {
            if !matches!(
                kind,
                K::PublicKw
                    | K::PrivateKw
                    | K::ProtectedKw
                    | K::StaticKw
                    | K::FinalKw
                    | K::TransientKw
                    | K::VolatileKw
            ) {
                break;
            }
            if !modifiers.insert(kind) {
                return None;
            }
            grammar.pos += 1;
        }
        if [K::PublicKw, K::PrivateKw, K::ProtectedKw]
            .iter()
            .filter(|kind| modifiers.contains(kind))
            .count()
            > 1
            || (modifiers.contains(&K::FinalKw) && modifiers.contains(&K::VolatileKw))
        {
            return None;
        }
        let ty = grammar.tokens.get(grammar.pos)?.kind;
        if ty == K::Ident {
            if !grammar.named("String") {
                return None;
            }
            uses_string = true;
        } else if matches!(
            ty,
            K::BooleanKw
                | K::ByteKw
                | K::ShortKw
                | K::CharKw
                | K::IntKw
                | K::LongKw
                | K::FloatKw
                | K::DoubleKw
        ) {
            grammar.pos += 1;
        } else {
            return None;
        }
        let field = grammar.name()?;
        if !fields.insert(field)
            || !grammar.eat(K::Eq)
            || !field_constant(&mut grammar, ty)
            || !grammar.eat(K::Semi)
        {
            return None;
        }
    }
    grammar.eat(K::RBrace);
    while grammar.eat(K::Semi) {}
    if grammar.pos != grammar.tokens.len() || (uses_string && owner == "String") {
        return None;
    }
    let interface = crate::compiler::missing_inherited_interface(classpath, &target, uses_string)?;
    if interface == owner
        || (uses_string && interface == "String")
        || path.parent()?.join(format!("{target}.java")).exists()
        || path.parent()?.join(format!("{interface}.java")).exists()
        || (uses_string && path.parent()?.join("String.java").exists())
    {
        return None;
    }
    let (line, column) = position(source, offset);
    let error = format!(
        "{}:{line}:{column}: compiler.err.cant.access: {interface}, (compiler.misc.class.file.not.found: {interface})",
        path.file_name()?.to_str()?
    );
    Some(DrawDiagnosticReport {
        complete: true,
        output: render_error_list(&[error]),
    })
}
