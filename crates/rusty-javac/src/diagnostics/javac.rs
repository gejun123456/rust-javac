//! Exact draw diagnostics for numeric literals and certified declaration errors.
//! Completeness is certified separately from recognizing an individual error.
use crate::{ast::JavaSyntaxKind as K, lexer::Lexer, parser::{Parse, Parser}};
use std::{collections::HashSet, path::Path};
#[path = "javac_bad_class.rs"]
mod bad_class;
#[path = "javac_array_limits.rs"]
mod array_limits;
#[path = "javac_ambiguous_return.rs"]
mod ambiguous_return;
#[path = "javac_reference_overloads.rs"]
mod reference_overloads;
#[path = "javac_known_conversions.rs"]
mod known_conversions;
#[path = "javac_fixed_calls.rs"]
mod fixed_calls;

// Each cache belongs to one immutable source list and one diagnostic query.
// Sharing parse results does not share grammar cursors or suppress checks.
type SourceParse = std::cell::OnceCell<Parse>;

#[derive(Debug, Clone)]
pub struct IntegerOverflow {
    pub offset: usize,
    pub argument: String,
}

#[derive(Debug, Clone)]
pub struct LiteralDiagnostic {
    pub offset: usize,
    pub token_offset: usize,
    pub key: &'static str,
    pub arguments: Vec<String>,
}

pub(crate) fn malformed_integer(text: &str, offset: usize) -> Option<LiteralDiagnostic> {
    let prefix = text.strip_suffix(['l', 'L']).unwrap_or(text);
    let key = match prefix {
        "0b" | "0B" => "compiler.err.invalid.binary.number",
        "0x" | "0X" => "compiler.err.invalid.hex.number",
        text if (text.starts_with("0b") || text.starts_with("0B")) && text[2..].trim_start_matches('_').as_bytes().first().is_some_and(|ch| matches!(ch, b'2'..=b'9')) => "compiler.err.invalid.binary.number",
        _ => return None,
    };
    Some(LiteralDiagnostic { offset, token_offset: offset, key, arguments: Vec::new() })
}

fn malformed_decimal_fp(text: &str, offset: usize) -> Option<LiteralDiagnostic> {
    let ascii = crate::lexer::java_digits::ascii_text(text);
    let clean = ascii.trim_end_matches(['f', 'F', 'd', 'D']).replace('_', "");
    if clean.starts_with("0x") || clean.starts_with("0X") { return None; }
    let (_, exponent) = clean.split_once(['e', 'E'])?;
    if !exponent.trim_start_matches(['+', '-']).is_empty() { return None; }
    Some(LiteralDiagnostic { offset, token_offset: offset, key: "compiler.err.malformed.fp.lit", arguments: Vec::new() })
}

pub(crate) fn has_string_template(text: &str) -> bool {
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            if ch == '{' { return true; }
            escaped = false;
        } else if ch == '\\' { escaped = true; }
    }
    false
}

fn string_escape_diagnostics(text: &str, kind: K, offset: usize) -> Option<Vec<LiteralDiagnostic>> {
    let block = kind == K::TextBlockLiteral;
    let delimiter = if block { 3 } else { 1 };
    if text.len() < 2 * delimiter || (block && !text.ends_with("\"\"\"")) { return None; }
    let body = &text[delimiter..text.len() - delimiter];
    // The current text-block token rule does not distinguish escaped closing
    // quotes. Keep those delimiters outside this scanner certificate.
    if block && body.contains('"') { return None; }
    let mut errors = Vec::new();
    let mut pos = 0;
    while pos < body.len() {
        let ch = body[pos..].chars().next().unwrap();
        if ch != '\\' { pos += ch.len_utf8(); continue; }
        let escaped = pos + 1;
        let next = body[escaped..].chars().next()?;
        if next == '{' { return None; } // Java 21 string-template grammar.
        if let Some((_, len)) = crate::lexer::character::parse_lone_surrogate_escape(&body[pos..]) {
            pos += len;
        } else if matches!(next, 'b' | 't' | 'n' | 'f' | 'r' | 's' | '\'' | '"' | '\\') {
            pos = escaped + next.len_utf8();
        } else if matches!(next, '0'..='7') {
            pos = escaped + 1;
            let end = escaped + if next <= '3' { 3 } else { 2 };
            while pos < end && body.as_bytes().get(pos).is_some_and(|ch| matches!(ch, b'0'..=b'7')) { pos += 1; }
        } else if block && matches!(next, '\r' | '\n') {
            pos = escaped + 1;
            if next == '\r' && body.as_bytes().get(pos) == Some(&b'\n') { pos += 1; }
        } else {
            errors.push(LiteralDiagnostic { offset: offset + delimiter + escaped,
                token_offset: offset, key: "compiler.err.illegal.esc.char", arguments: Vec::new() });
            // scanLitChar leaves an illegal escaped character for the next
            // iteration of scanString, after consuming only its backslash.
            pos = escaped;
        }
    }
    Some(errors)
}

pub(crate) fn literal_diagnostics(text: &str, kind: K, offset: usize) -> Vec<LiteralDiagnostic> {
    if matches!(kind, K::StringLiteral | K::TextBlockLiteral) {
        if kind == K::TextBlockLiteral && (text.len() < 6 || !text.ends_with("\"\"\"")) {
            return vec![LiteralDiagnostic { offset, token_offset: offset,
                key: "compiler.err.unclosed.text.block", arguments: Vec::new() }];
        }
        return string_escape_diagnostics(text, kind, offset).unwrap_or_default();
    }
    if kind == K::CharLiteral {
        let scan = crate::lexer::character::scan(&text[1..]);
        let mut errors = Vec::new();
        let mut emit = |position, key| errors.push(LiteralDiagnostic {
            offset: offset + position, token_offset: offset, key, arguments: Vec::new() });
        if scan.empty { emit(0, "compiler.err.empty.char.lit"); }
        else {
            if scan.illegal_line_end { emit(0, "compiler.err.illegal.line.end.in.char.lit"); }
            if let Some(position) = scan.illegal_escape { emit(1 + position, "compiler.err.illegal.esc.char"); }
            if !scan.closed { emit(0, "compiler.err.unclosed.char.lit"); }
        }
        return errors;
    }
    if !matches!(kind, K::IntLiteral | K::LongLiteral | K::FloatLiteral | K::DoubleLiteral) { return Vec::new(); }
    let mut errors: Vec<_> = malformed_integer(text, offset).into_iter().collect();
    let float = matches!(kind, K::FloatLiteral | K::DoubleLiteral);
    if float { errors.extend(malformed_decimal_fp(text, offset)); }
    let body = if float { text.trim_end_matches(['f', 'F', 'd', 'D']) } else { text.trim_end_matches(['l', 'L']) };
    let hex = body.starts_with("0x") || body.starts_with("0X");
    let prefixed = hex || body.starts_with("0b") || body.starts_with("0B");
    let exponent = if float { body.find(if hex { &['p', 'P'][..] } else { &['e', 'E'][..] }) } else { None };
    let mantissa_end = exponent.unwrap_or(body.len());
    let dot = body[..mantissa_end].find('.');
    let mut positions = Vec::new();
    fn segment(raw: &str, start: usize, skip_leading: bool, positions: &mut Vec<usize>) {
        let leading = if skip_leading { raw.len() - raw.trim_start_matches('_').len() } else { 0 };
        if leading > 0 { positions.push(start); }
        if raw.len() > leading && raw.ends_with('_') { positions.push(start + raw.len() - 1); }
    }
    let integer_end = dot.unwrap_or(mantissa_end);
    let mut integer_start = if prefixed { 2 } else { 0 };
    if !prefixed && body.starts_with("0_") {
        // The scanner consumes an underscore run immediately after its first
        // zero separately, reporting the first underscore if no digit follows.
        integer_start = 1 + body[1..].len() - body[1..].trim_start_matches('_').len();
        if !body.as_bytes().get(integer_start).is_some_and(u8::is_ascii_digit) { positions.push(1); }
    }
    segment(&body[integer_start..integer_end], integer_start, prefixed, &mut positions);
    if let Some(dot) = dot { segment(&body[dot + 1..mantissa_end], dot + 1, true, &mut positions); }
    if let Some(exponent) = exponent {
        let start = exponent + 1;
        let sign = usize::from(body.as_bytes().get(start).is_some_and(|ch| matches!(ch, b'+' | b'-')));
        segment(&body[start + sign..], start + sign, true, &mut positions);
    }
    // Nonfloating leading-zero numbers are scanned a second time as octal.
    // `0___` therefore reports both the first and the final underscore; javac
    // deduplicates positions when the same underscore is found in both scans.
    if !float && !prefixed && body.starts_with('0') && body.ends_with('_') { positions.push(body.len() - 1); }
    positions.sort_unstable();
    positions.dedup();
    errors.extend(positions.into_iter().map(|position| LiteralDiagnostic { offset: offset + position,
        token_offset: offset, key: "compiler.err.illegal.underscore", arguments: Vec::new() }));
    errors.extend(text.char_indices().filter(|(_, ch)| !ch.is_ascii() && crate::lexer::java_digits::value(*ch, 16).is_some())
        .map(|(position, _)| LiteralDiagnostic { offset: offset + position, token_offset: offset,
            key: "compiler.err.illegal.nonascii.digit", arguments: Vec::new() }));
    errors
}

fn integer_parts(text: &str) -> Option<(u32, bool, String)> {
    let unicode_decimal = text.chars().next().is_some_and(|ch| !ch.is_ascii() && crate::lexer::java_digits::value(ch, 10).is_some());
    let ascii = crate::lexer::java_digits::ascii_text(text);
    let text = ascii.as_str();
    let long = text.ends_with(['l', 'L']);
    let raw = text.trim_end_matches(['l', 'L']);
    if raw.ends_with('_') { return None; }
    let clean = raw.replace('_', "");
    let (radix, digits) = if clean.starts_with("0x") || clean.starts_with("0X") {
        if raw.as_bytes().get(2) == Some(&b'_') { return None; }
        (16, &clean[2..])
    } else if clean.starts_with("0b") || clean.starts_with("0B") {
        if raw.as_bytes().get(2) == Some(&b'_') { return None; }
        (2, &clean[2..])
    } else if !unicode_decimal && clean.starts_with('0') && clean.len() > 1 { (8, clean.as_str()) }
    else { (10, clean.as_str()) };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii() && c.is_digit(radix)) { return None; }
    Some((radix, long, digits.to_owned()))
}

pub(crate) fn integer_overflow(text: &str, offset: usize, negative: bool) -> Option<IntegerOverflow> {
    let (radix, long, digits) = integer_parts(&text.replace('_', ""))?;
    let negative = negative && radix == 10;
    let limit = match (radix == 10, long) {
        (true, false) => i32::MAX as u128 + u128::from(negative),
        (true, true) => i64::MAX as u128 + u128::from(negative),
        (false, false) => u32::MAX as u128,
        (false, true) => u64::MAX as u128,
    };
    let mut value = 0u128;
    for digit in digits.chars() {
        value = value.saturating_mul(radix as u128).saturating_add(digit.to_digit(radix)? as u128);
        if value > limit { return Some(IntegerOverflow { offset, argument: format!("{}{digits}", if negative { "-" } else { "" }) }); }
    }
    None
}

// Return the preferred position only when this expression certainly cannot
// be a statement expression. Calls, creations, updates and casts are left to
// the ordinary AST validator until their outer expression shape is known.
pub(crate) fn not_statement_position(kinds: &[K]) -> Option<usize> {
    let first = *kinds.first()?;
    let mut depth = 0usize;
    let mut whole_parens = first == K::LParen;
    for (index, kind) in kinds.iter().enumerate() {
        if *kind == K::LParen { depth += 1; }
        if *kind == K::RParen {
            depth = depth.checked_sub(1)?;
            if depth == 0 && index + 1 != kinds.len() { whole_parens = false; }
        }
    }
    if depth != 0 { return None; }
    if whole_parens { return Some(0); }
    if first == K::LParen || kinds.iter().any(|kind| matches!(kind,
        K::Eq | K::PlusEq | K::MinusEq | K::StarEq | K::SlashEq | K::PercentEq |
        K::AmpEq | K::PipeEq | K::CaretEq | K::LtLtEq | K::GtGtEq | K::GtGtGtEq |
        K::Inc | K::Dec | K::NewKw | K::Arrow | K::ColonColon | K::Question | K::LBrack)) { return None; }
    if kinds.windows(2).any(|pair| pair[1] == K::LParen &&
        (Parser::is_identifier(pair[0]) || matches!(pair[0], K::ThisKw | K::SuperKw | K::RParen))) { return None; }
    let (mut depth, mut operand, mut root, mut lowest, mut selector) = (0usize, true, None, u8::MAX, None);
    for (index, kind) in kinds.iter().copied().enumerate() {
        if kind == K::LParen { depth += 1; continue; }
        if kind == K::RParen { depth -= 1; operand = false; continue; }
        if depth != 0 { continue; }
        let precedence = match kind {
            K::PipePipe => 1, K::AmpAmp => 2, K::Pipe => 3, K::Caret => 4, K::Amp => 5,
            K::EqEq | K::Neq => 6, K::Lt | K::Gt | K::Le | K::Ge => 7,
            K::LtLt | K::GtGt | K::GtGtGt => 8,
            K::Plus | K::Minus if !operand => 9, K::Star | K::Slash | K::Percent => 10,
            _ => 0,
        };
        if precedence > 0 {
            if precedence <= lowest { root = Some(index); lowest = precedence; }
            operand = true;
        } else if kind == K::Dot { selector = Some(index); }
        else if !matches!(kind, K::Plus | K::Minus | K::Bang | K::Tilde) { operand = false; }
    }
    root.or_else(|| if matches!(first, K::Plus | K::Minus | K::Bang | K::Tilde) { Some(0) } else { selector.or(Some(0)) })
}

fn position(source: &str, offset: usize) -> (usize, usize) {
    let mut line = 1; let mut column = 1; let mut previous_cr = false;
    let mut end = offset.min(source.len());
    while !source.is_char_boundary(end) { end -= 1; }
    for ch in source[..end].chars() {
        match ch {
            '\r' => { line += 1; column = 1; }
            '\n' => { if !previous_cr { line += 1; } column = 1; }
            '\t' => column = ((column - 1) / 8 + 1) * 8 + 1,
            _ => column += ch.len_utf16(),
        }
        previous_cr = ch == '\r';
    }
    (line, column)
}

pub fn render_integer_errors(filename: &str, source: &str, parse: &Parse) -> Vec<String> {
    let name = Path::new(filename).file_name().and_then(|name| name.to_str()).unwrap_or(filename);
    let mut errors: Vec<_> = parse.integer_overflows.iter().map(|error|
        (error.offset, 1, error.offset, "compiler.err.int.number.too.large", vec![error.argument.clone()], false))
        .chain(parse.literal_errors.iter().map(|error| (error.token_offset, 0, error.offset, error.key, error.arguments.clone(), false)))
        .chain(parse.errors.iter().filter_map(|error| error.draw.as_ref().map(|draw| (draw, error.draw_direct)))
            .map(|(error, direct)| (error.token_offset, 2, error.offset, error.key, error.arguments.clone(), direct))).collect();
    // Scanner errors for a literal precede its parser range error, even when
    // their displayed column is later (e.g. an overflowing `2147483648_`).
    errors.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1))
        .then_with(|| if a.1 == 2 || (a.1 == 0 && a.3.contains("char") && b.3.contains("char")) { std::cmp::Ordering::Equal } else { a.2.cmp(&b.2) }));
    let mut last_syntax_position = None;
    let mut recorded_positions = HashSet::new();
    errors.into_iter().filter_map(|(_, phase, offset, key, arguments, draw_direct)| {
        // JavacParser.reportSyntaxError suppresses diagnostics at or before
        // the scanner's last error, then updates that position even when the
        // error is suppressed. Numeric range errors are logged directly.
        let direct = draw_direct || key == "compiler.err.illegal.nonascii.digit" || key == "compiler.err.repeated.modifier" || key == "compiler.err.not.stmt"
            || key == "compiler.err.try.without.catch.finally.or.resource.decls" || key == "compiler.err.varargs.must.be.last" || key == "compiler.err.varargs.and.old.array.syntax";
        // doRecover restores the entry error position before reporting an
        // orphan keyword. Its nested subtree may already have logged errors
        // at later positions; those do not suppress the enclosing keyword.
        let recovered = matches!(key, "compiler.err.catch.without.try" | "compiler.err.else.without.if" | "compiler.err.finally.without.try");
        let emit = phase != 2 || direct || recovered || last_syntax_position.is_none_or(|previous| offset > previous);
        if phase != 1 && !direct { last_syntax_position = Some(offset); }
        if !emit { return None; }
        if !recorded_positions.insert(offset) { return None; }
        let (line, column) = position(source, offset);
        Some(format!("{name}:{line}:{column}: {key}{}", if arguments.is_empty() { String::new() } else { format!(": {}", arguments.join(", ")) }))
    }).collect()
}

struct EmptyTypeDeclaration {
    name: String,
    kind: &'static str,
    offset: usize,
    public: bool,
}

// This enter-phase certificate intentionally excludes signatures, modifiers,
// imports, packages, annotations and nested types that can add other errors.
fn empty_type_declarations(source: &str, parse: &Parse) -> Option<Vec<EmptyTypeDeclaration>> {
    if source.contains("\\u") || crate::ast::JavaSyntaxNode::new_root(parse.green_node.clone())
        .descendants().any(|node| !matches!(node.kind(), K::CompilationUnit | K::ClassDecl |
            K::InterfaceDecl | K::EnumDecl | K::ModifierList | K::ClassBody | K::EnumBody))
    { return None; }
    let tokens = Lexer::new(source).filter(|token| !matches!(token.kind, K::Whitespace | K::Comment))
        .collect::<Vec<_>>();
    let mut declarations = Vec::new();
    let mut pos = 0;
    while pos < tokens.len() {
        if tokens[pos].kind == K::Semi { pos += 1; continue; }
        let public = tokens[pos].kind == K::PublicKw;
        if public { pos += 1; }
        let offset = u32::from(tokens.get(pos)?.range.start()) as usize;
        let kind = match tokens.get(pos)?.kind {
            K::ClassKw => "kindname.class", K::InterfaceKw => "kindname.interface",
            K::EnumKw => "kindname.enum", _ => return None,
        };
        pos += 1;
        let name = tokens.get(pos)?;
        if name.kind != K::Ident || !name.text.is_ascii() || name.text == "_" { return None; }
        pos += 1;
        if tokens.get(pos)?.kind != K::LBrace { return None; }
        pos += 1;
        while tokens.get(pos).is_some_and(|token| token.kind == K::Semi) { pos += 1; }
        if tokens.get(pos)?.kind != K::RBrace { return None; }
        pos += 1;
        declarations.push(EmptyTypeDeclaration {
            name: name.text.clone(), kind, offset, public,
        });
    }
    Some(declarations)
}

/// Preserve javac's phase ordering: any parse error suppresses enter errors.
/// The filename checks are complete only for independent empty declarations.
pub fn render_source_errors(sources: &[(&str, &str, &Parse)]) -> (Vec<String>, bool) {
    if sources.iter().any(|(_, _, parse)| !parse.errors.is_empty()
        || !parse.literal_errors.is_empty() || !parse.integer_overflows.is_empty())
    {
        return (sources.iter().flat_map(|(filename, source, parse)|
            render_integer_errors(filename, source, parse)).collect(),
            sources.iter().all(|(_, source, parse)| complete_source(source, parse)));
    }
    let mut units = Vec::new();
    let mut names = HashSet::new();
    let mut complete = true;
    for (filename, source, parse) in sources {
        let Some(declarations) = empty_type_declarations(source, parse) else { complete = false; continue; };
        let file = Path::new(filename);
        let Some(stem) = file.file_stem().and_then(|stem| stem.to_str()) else { complete = false; continue; };
        if file.extension().and_then(|extension| extension.to_str()) != Some("java")
            || !stem.chars().enumerate().all(|(index, ch)| ch.is_ascii_alphabetic()
                || matches!(ch, '_' | '$') || (index > 0 && ch.is_ascii_digit()))
        { complete = false; continue; }
        for declaration in &declarations {
            if !names.insert(declaration.name.clone()) { complete = false; }
            if declaration.public && declaration.name != stem && declaration.name.eq_ignore_ascii_case(stem) {
                // The file manager's case compatibility depends on the host.
                complete = false;
            }
        }
        units.push((*filename, *source, stem, declarations));
    }
    let mut errors = Vec::new();
    for (filename, source, stem, declarations) in units {
        let name = Path::new(filename).file_name().and_then(|name| name.to_str()).unwrap_or(filename);
        for declaration in declarations.into_iter().filter(|declaration| declaration.public
            && declaration.name != stem && !declaration.name.eq_ignore_ascii_case(stem)) {
            let (line, column) = position(source, declaration.offset);
            errors.push(format!("{name}:{line}:{column}: compiler.err.class.public.should.be.in.file: {}, {}", declaration.kind, declaration.name));
        }
    }
    (errors, complete)
}

pub struct DrawDiagnosticReport {
    pub complete: bool,
    pub output: String,
}

impl DrawDiagnosticReport {
    pub fn integer_sources(sources: &[(String, String)]) -> Self {
        let parsed = sources.iter().map(|(filename, source)| (filename, source, Parser::parse(source))).collect::<Vec<_>>();
        let inputs = parsed.iter().map(|(filename, source, parse)| (filename.as_str(), source.as_str(), parse)).collect::<Vec<_>>();
        let (errors, mut complete) = render_source_errors(&inputs);
        complete &= !errors.is_empty() && errors.len() <= 100;
        let output = render_error_list(&errors);
        Self { complete, output }
    }

    /// Module initialization follows parsing and precedes enter/attribution.
    /// A proven global module failure suppresses all enter diagnostics.
    pub fn output_module_sources(sources: &[(String, String)], output_dir: &str) -> Option<Self> {
        let names = sources.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
        if sources.is_empty() || crate::compiler::has_explicit_module_source(&names) { return None; }
        let module_error = crate::compiler::output_module_draw_error(output_dir)?;
        let parsed = sources.iter().map(|(filename, source)| (filename, source, Parser::parse(source))).collect::<Vec<_>>();
        let mut errors = parsed.iter().flat_map(|(filename, source, parse)|
            render_integer_errors(filename, source, parse)).collect::<Vec<_>>();
        let complete = errors.len() < 100 && parsed.iter().all(|(_, source, parse)| complete_source(source, parse));
        errors.push(module_error);
        Some(Self { complete, output: render_error_list(&errors) })
    }

    pub(crate) fn semantic_sources(sources: &[(String, String)], classpath: &[String], output_dir: &str) -> Option<Self> {
        // These closed-source grammars have no package/import productions.
        // Let ordinary attribution handle those inputs without constructing
        // full parse trees and token vectors for inapplicable certificates.
        if sources.len() == 1 && Lexer::new(&sources[0].1)
            .find(|token| !matches!(token.kind, K::Whitespace | K::Comment))
            .is_some_and(|token| matches!(token.kind, K::PackageKw | K::ImportKw)) {
            return None;
        }
        let parse = SourceParse::new();
        bad_class::report(sources, classpath, output_dir, &parse)
            .or_else(|| bad_class::missing_interface_report(sources, classpath, output_dir, &parse))
            .or_else(|| array_limits::report(sources, classpath, output_dir, &parse))
            .or_else(|| ambiguous_return::report(sources, classpath, output_dir, &parse))
            .or_else(|| reference_overloads::report(sources, classpath, output_dir, &parse))
            .or_else(|| known_conversions::report(sources, classpath, output_dir, &parse))
            .or_else(|| fixed_calls::report(sources, classpath, output_dir, &parse))
    }

    pub fn bad_member_sources(sources: &[(String, String)], classpath: &[String], output_dir: &str) -> Option<Self> {
        bad_class::report(sources, classpath, output_dir, &SourceParse::new())
    }

    pub fn missing_interface_sources(sources: &[(String, String)], classpath: &[String], output_dir: &str) -> Option<Self> {
        bad_class::missing_interface_report(sources, classpath, output_dir, &SourceParse::new())
    }

    pub fn array_limit_sources(sources: &[(String, String)], classpath: &[String], output_dir: &str) -> Option<Self> {
        array_limits::report(sources, classpath, output_dir, &SourceParse::new())
    }

    pub fn ambiguous_return_sources(sources: &[(String, String)], classpath: &[String], output_dir: &str) -> Option<Self> {
        ambiguous_return::report(sources, classpath, output_dir, &SourceParse::new())
    }

    pub fn reference_overload_sources(sources: &[(String, String)], classpath: &[String], output_dir: &str) -> Option<Self> {
        reference_overloads::report(sources, classpath, output_dir, &SourceParse::new())
    }

    pub fn known_conversion_sources(sources: &[(String, String)], classpath: &[String], output_dir: &str) -> Option<Self> {
        known_conversions::report(sources, classpath, output_dir, &SourceParse::new())
    }

    pub fn fixed_call_sources(sources: &[(String, String)], classpath: &[String], output_dir: &str) -> Option<Self> {
        fixed_calls::report(sources, classpath, output_dir, &SourceParse::new())
    }

    pub fn to_json(&self) -> String {
        let mut output = String::new();
        for ch in self.output.chars() {
            match ch {
                '"' => output.push_str("\\\""), '\\' => output.push_str("\\\\"),
                '\n' => output.push_str("\\n"), '\r' => output.push_str("\\r"), '\t' => output.push_str("\\t"),
                ch if ch < ' ' => output.push_str(&format!("\\u{:04x}", ch as u32)),
                ch => output.push(ch),
            }
        }
        format!("{{\"schema\":1,\"complete\":{},\"output\":\"{output}\"}}\n", self.complete)
    }
}

pub(crate) fn complete_source(source: &str, parse: &Parse) -> bool {
    // An erroneous string token may cause javac to skip the rest of its
    // containing declaration. Certify scanner-only escape errors; parser and
    // integer-range recovery mixed with them still needs a separate proof.
    let escape_recovery = parse.literal_errors.iter().any(|error| error.key == "compiler.err.illegal.esc.char")
        && (!parse.errors.is_empty() || !parse.integer_overflows.is_empty());
    !escape_recovery && parse.errors.iter().all(|error| error.draw.is_some()) && certified_integer_unit(source)
}

pub fn render_error_list(errors: &[String]) -> String {
    if errors.is_empty() { return String::new(); }
    format!("{}\n{} {}\n", errors.join("\n"), errors.len(), if errors.len() == 1 { "error" } else { "errors" })
}

// This small numeric envelope proves that conversion cannot add a floating
// overflow/underflow diagnostic. Other floating literals remain uncertified.
fn bounded_float(text: &str) -> bool {
    let ascii = crate::lexer::java_digits::ascii_text(text);
    let clean = ascii.trim_end_matches(['f', 'F', 'd', 'D']).replace('_', "");
    let hex = clean.starts_with("0x") || clean.starts_with("0X");
    let body = if hex { &clean[2..] } else { clean.as_str() };
    let mut parts = body.split(if hex { &['p', 'P'][..] } else { &['e', 'E'][..] });
    let mantissa = parts.next().unwrap_or_default();
    let exponent = parts.next();
    if parts.next().is_some() || (hex && exponent.is_none()) { return false; }
    if let Some(exponent) = exponent {
        let digits = exponent.trim_start_matches(['+', '-']);
        if digits.is_empty() || !digits.bytes().all(|ch| ch.is_ascii_digit()) || exponent.parse::<i32>().ok().is_none_or(|value| !(-10..=10).contains(&value)) { return false; }
    }
    let mut digits = 0;
    let mut dots = 0;
    for ch in mantissa.chars() {
        if ch == '.' { dots += 1; }
        else if ch.is_ascii() && ch.is_digit(if hex { 16 } else { 10 }) { digits += 1; }
        else { return false; }
    }
    (1..=10).contains(&digits) && dots <= 1
}

fn supported_character(text: &str) -> bool {
    let scan = crate::lexer::character::scan(&text[1..]);
    // Newline and illegal-escape scanner recovery may consume or expose more
    // syntax. Recognize their diagnostics, but do not certify that recovery.
    !scan.illegal_line_end && scan.illegal_escape.is_none() && (scan.closed || !text.contains('\\'))
}

// Parser::errors is not yet a complete implementation of javac's parser
// diagnostics. Certify only this ordinary class/member/statement grammar.
// Uncertified syntax, numeric formats, and ambiguous Unicode translations
// remain incomplete.
fn certified_integer_unit(source: &str) -> bool {
    let translated = source.contains("\\u").then(|| crate::lexer::unicode_esc::translate_unicode(source));
    if translated.as_ref().is_some_and(|translated| !translated.precise) { return false; }
    let source = translated.as_ref().map_or(source, |translated| translated.text.as_str());
    let tokens: Vec<_> = Lexer::new(source).collect();
    if tokens.iter().enumerate().any(|(index, token)| match token.kind {
        K::IntLiteral | K::LongLiteral => integer_parts(&token.text.replace('_', "")).is_none()
            && (token.text.contains('_') || malformed_integer(&token.text, 0).is_none()),
        K::Ident => matches!(token.text.as_str(), "_" | "const" | "goto") || !token.text.is_ascii(),
        K::FloatLiteral | K::DoubleLiteral => !bounded_float(&token.text)
            && !(token.text.is_ascii() && !token.text.contains('_') && malformed_decimal_fp(&token.text, 0).is_some()),
        K::StringLiteral | K::TextBlockLiteral => match string_escape_diagnostics(&token.text, token.kind, 0) {
            None => true,
            Some(errors) => !errors.is_empty() && (!tokens.get(index + 1).is_some_and(|next|
                matches!(next.kind, K::Semi | K::Comma | K::RParen))
                || (tokens.get(index + 1).is_some_and(|next| next.kind == K::Comma)
                    && index.checked_sub(1).and_then(|previous| tokens.get(previous)).is_some_and(|previous| previous.kind == K::Eq))),
        },
        K::CharLiteral => {
            let scan = crate::lexer::character::scan(&token.text[1..]);
            let next = tokens.get(index + 1);
            let recovery = (scan.closed && !scan.empty) || next.is_some_and(|next| next.kind == K::Semi)
                || (scan.empty && next.is_some_and(|next| next.kind == K::CharLiteral && next.text == "';"))
                || (token.text == "';" && index.checked_sub(1).and_then(|previous| tokens.get(previous))
                    .is_some_and(|previous| previous.kind == K::CharLiteral && previous.text == "''"));
            !supported_character(&token.text) || !recovery
        },
        K::Error => true,
        _ => false,
    }) { return false; }
    struct Certificate { kinds: Vec<K>, texts: Vec<String>, pos: usize }
    impl Certificate {
        fn at(&self, kind: K) -> bool { self.kinds.get(self.pos) == Some(&kind) }
        fn eat(&mut self, kind: K) -> bool { if self.at(kind) { self.pos += 1; true } else { false } }
        fn at_name(&self) -> bool { self.kinds.get(self.pos).is_some_and(|kind| Parser::is_identifier(*kind)) }
        fn name(&mut self) -> bool { if self.at_name() { self.pos += 1; true } else { false } }
        fn modifiers(&mut self, class: bool) -> bool {
            while let Some(kind) = self.kinds.get(self.pos).copied() {
                if kind == K::At && self.kinds.get(self.pos + 1) != Some(&K::InterfaceKw) {
                    if !self.annotation() { return false; }
                    continue;
                }
                let allowed = if class { matches!(kind, K::PublicKw | K::AbstractKw | K::FinalKw | K::StrictfpKw) }
                    else { matches!(kind, K::PublicKw | K::ProtectedKw | K::PrivateKw | K::StaticKw | K::FinalKw | K::TransientKw | K::VolatileKw | K::AbstractKw | K::NativeKw | K::SynchronizedKw | K::StrictfpKw) };
                if !allowed { break; }
                self.pos += 1;
            }
            true
        }
        fn atom(&mut self) -> bool {
            while self.kinds.get(self.pos).is_some_and(|kind| matches!(kind, K::Plus | K::Minus | K::Bang | K::Tilde)) { self.pos += 1; }
            // An absent initializer or right operand leaves its semicolon for
            // the enclosing declaration/statement to consume during recovery.
            if self.at(K::Semi) { return true; }
            let name_base = self.at_name();
            let mut callable = name_base && !self.at(K::YieldKw);
            let mut annotatable = name_base;
            let mut class_literal_safe = !name_base || self.at(K::Ident);
            let hex_integral = self.kinds.get(self.pos).is_some_and(|kind| matches!(kind, K::IntLiteral | K::LongLiteral))
                && self.texts.get(self.pos).is_some_and(|text| text.starts_with("0x") || text.starts_with("0X"));
            let start = self.pos;
            if self.class_literal() {
                callable = false; annotatable = false; class_literal_safe = false;
            } else if { self.pos = start; self.eat(K::LParen) } {
                if self.at(K::At) {
                    let start = self.pos;
                    if self.class_literal() { return self.eat(K::RParen); }
                    self.pos = start;
                    while self.at(K::At) { if !self.annotation() { return false; } }
                    if !self.eat(K::RParen) || !self.kinds.get(self.pos).is_some_and(|kind| matches!(kind,
                        K::Tilde | K::Bang | K::LParen | K::Ident | K::IntLiteral | K::LongLiteral |
                        K::FloatLiteral | K::DoubleLiteral | K::CharLiteral | K::StringLiteral |
                        K::TextBlockLiteral | K::TrueKw | K::FalseKw | K::NullKw | K::ThisKw)) { return false; }
                    return self.atom();
                }
                if !self.expr() || !self.eat(K::RParen) { return false; }
            } else if self.eat(K::NewKw) {
                if !self.qualified_type_name() || !self.at(K::LParen) || !self.arguments() { return false; }
                callable = false; annotatable = false; class_literal_safe = false;
            } else if self.kinds.get(self.pos).is_some_and(|kind| matches!(kind,
                K::IntLiteral | K::LongLiteral | K::FloatLiteral | K::DoubleLiteral | K::Ident |
                K::TrueKw | K::FalseKw | K::NullKw | K::StringLiteral | K::TextBlockLiteral | K::CharLiteral | K::ThisKw)) || name_base { self.pos += 1; }
            else { return false; }
            loop {
                // A dot can belong to a malformed hexadecimal float rather
                // than a selector. Leave that scanner family uncertified.
                if hex_integral && self.at(K::Dot) { return false; }
                if self.at(K::At) {
                    if !annotatable { return false; }
                    while self.at(K::At) { if !self.annotation() { return false; } }
                    if !self.eat(K::LBrack) || self.at(K::RBrack) || !self.expr() || !self.eat(K::RBrack) { return false; }
                    annotatable = false; callable = false; class_literal_safe = false;
                } else if self.eat(K::Dot) {
                    annotatable = false;
                    if self.eat(K::ClassKw) { if !class_literal_safe { return false; } callable = false; }
                    else if self.at_name() { class_literal_safe &= self.at(K::Ident); self.pos += 1; callable = true; }
                    else { return false; }
                } else if callable && self.at(K::LParen) {
                    let start = self.pos;
                    if !self.arguments() { return false; }
                    let bad_string = self.kinds[start..self.pos].iter().zip(&self.texts[start..self.pos]).any(|(kind, text)|
                        matches!(kind, K::StringLiteral | K::TextBlockLiteral)
                            && string_escape_diagnostics(text, *kind, 0).is_some_and(|errors| !errors.is_empty()));
                    if bad_string && !self.kinds.get(self.pos).is_some_and(|kind| matches!(kind, K::Semi | K::Comma | K::RParen)) { return false; }
                    callable = false; annotatable = false;
                } else { return true; }
            }
        }
        fn expr(&mut self) -> bool {
            if self.at(K::LParen) && self.kinds.get(self.pos + 1) == Some(&K::RParen) && self.kinds.get(self.pos + 2) == Some(&K::Arrow) {
                self.pos += 3;
                return self.block(false);
            }
            if !self.atom() { return false; }
            while self.kinds.get(self.pos).is_some_and(|kind| matches!(kind,
                K::Plus | K::Minus | K::Star | K::Slash | K::Percent | K::LtLt | K::GtGt | K::GtGtGt |
                K::Amp | K::Pipe | K::Caret | K::AmpAmp | K::PipePipe | K::EqEq | K::Neq | K::Lt | K::Gt | K::Le | K::Ge)) {
                self.pos += 1;
                if !self.atom() { return false; }
            }
            if self.kinds.get(self.pos).is_some_and(|kind| matches!(kind, K::Eq | K::PlusEq | K::MinusEq |
                K::StarEq | K::SlashEq | K::PercentEq | K::AmpEq | K::PipeEq | K::CaretEq | K::LtLtEq | K::GtGtEq | K::GtGtGtEq)) {
                self.pos += 1;
                return self.expr();
            }
            true
        }
        fn class_literal(&mut self) -> bool {
            let mut annotated = false;
            while self.at(K::At) { annotated = true; if !self.annotation() { return false; } }
            let void = self.at(K::VoidKw);
            if self.eat(K::Ident) {
                while self.at(K::Dot) && self.kinds.get(self.pos + 1) == Some(&K::Ident) { self.pos += 2; }
            } else if self.kinds.get(self.pos).is_some_and(|kind| matches!(kind,
                K::VoidKw | K::BooleanKw | K::ByteKw | K::CharKw | K::ShortKw | K::IntKw | K::LongKw | K::FloatKw | K::DoubleKw)) { self.pos += 1; }
            else { return false; }
            if !void {
                loop {
                    let mut dimension_annotation = false;
                    while self.at(K::At) { dimension_annotation = true; annotated = true; if !self.annotation() { return false; } }
                    if !self.eat(K::LBrack) { if dimension_annotation { return false; } break; }
                    if !self.eat(K::RBrack) { return false; }
                }
            }
            self.eat(K::Dot) && self.eat(K::ClassKw)
                && (!annotated || !self.kinds.get(self.pos).is_some_and(|kind| matches!(kind,
                    K::Dot | K::LParen | K::LBrack | K::ColonColon | K::Inc | K::Dec)))
        }
        fn type_(&mut self) -> bool { self.type_with_trailing_annotations(false) }
        fn disjunctive_type_arguments(&mut self) -> bool {
            if !self.eat(K::Lt) { return false; }
            if self.eat(K::Question) {
                if (self.eat(K::ExtendsKw) || self.eat(K::SuperKw)) && !self.qualified_type_name() { return false; }
            } else if !self.qualified_type_name() { return false; }
            if !self.eat(K::Pipe) && !self.eat(K::Amp) { return false; }
            loop {
                if !self.qualified_type_name() { return false; }
                if !self.eat(K::Pipe) && !self.eat(K::Amp) { break; }
            }
            self.eat(K::Gt) && self.at_name() && self.kinds.get(self.pos + 1)
                .is_some_and(|kind| matches!(kind, K::Semi | K::Eq | K::Comma))
        }
        fn qualified_type_name(&mut self) -> bool {
            if !self.eat(K::Ident) { return false; }
            while self.eat(K::Dot) { if !self.eat(K::Ident) { return false; } }
            true
        }
        fn reference_type(&mut self) -> bool {
            while self.at(K::At) { if !self.annotation() { return false; } }
            if !self.eat(K::Ident) { return false; }
            if self.at(K::Lt) && !self.type_arguments() { return false; }
            while self.eat(K::Dot) {
                while self.at(K::At) { if !self.annotation() { return false; } }
                if !self.eat(K::Ident) || (self.at(K::Lt) && !self.type_arguments()) { return false; }
            }
            loop {
                let mut annotated = false;
                while self.at(K::At) { annotated = true; if !self.annotation() { return false; } }
                if !self.eat(K::LBrack) { return !annotated; }
                if !self.eat(K::RBrack) { return false; }
            }
        }
        fn type_arguments(&mut self) -> bool {
            if !self.eat(K::Lt) { return false; }
            loop {
                while self.at(K::At) { if !self.annotation() { return false; } }
                if self.eat(K::Question) {
                    if (self.eat(K::ExtendsKw) || self.eat(K::SuperKw)) && !self.reference_type() { return false; }
                } else if !self.reference_type() { return false; }
                if !self.eat(K::Comma) { return self.eat(K::Gt); }
            }
        }
        fn type_with_trailing_annotations(&mut self, field: bool) -> bool {
            while self.at(K::At) { if !self.annotation() { return false; } }
            let reference = self.at(K::Ident);
            if self.kinds.get(self.pos).is_some_and(|kind| matches!(kind,
                K::IntKw | K::LongKw | K::ByteKw | K::ShortKw | K::CharKw | K::BooleanKw | K::FloatKw | K::DoubleKw | K::Ident)) { self.pos += 1; }
            else { return false; }
            // This malformed field envelope has proven class-body recovery;
            // generic methods, local declarations and nested arguments do not.
            if self.at(K::Lt) {
                if !reference { return false; }
                let start = self.pos;
                if !field || !self.disjunctive_type_arguments() {
                    self.pos = start;
                    if !self.type_arguments() { return false; }
                }
            }
            loop {
                let mut annotated = false;
                while self.at(K::At) { annotated = true; if !self.annotation() { return false; } }
                if self.eat(K::LBrack) { if !self.eat(K::RBrack) { return false; } }
                else if annotated && !self.at(K::Ellipsis) {
                    // Only simple field declarators have proven recovery here.
                    return field && self.at_name() && self.kinds.get(self.pos + 1)
                        .is_some_and(|kind| matches!(kind, K::Semi | K::Eq | K::Comma));
                } else { return true; }
            }
        }

        fn field_terminator(&mut self) -> bool {
            if self.pos == self.kinds.len() { return true; }
            if self.eat(K::Semi) { return true; }
            while self.kinds.get(self.pos).is_some_and(|kind| matches!(kind, K::IntLiteral | K::LongLiteral | K::FloatLiteral | K::DoubleLiteral | K::CharLiteral)) { self.pos += 1; }
            if self.eat(K::Semi) { return true; }
            self.kinds.get(self.pos).is_some_and(|kind| matches!(kind, K::RBrace | K::Ident |
                K::PublicKw | K::ProtectedKw | K::PrivateKw | K::AbstractKw | K::FinalKw | K::StaticKw |
                K::TransientKw | K::NativeKw | K::VolatileKw | K::SynchronizedKw | K::StrictfpKw |
                K::ByteKw | K::ShortKw | K::CharKw | K::IntKw | K::LongKw | K::FloatKw | K::DoubleKw | K::BooleanKw | K::VoidKw))
        }
        fn declarators(&mut self, field: bool, require_initializer: bool) -> bool {
            loop {
                if !self.name() { return field && !require_initializer && self.eat(K::Semi); }
                if self.eat(K::Eq) { if !self.expr() { return false; } }
                else if require_initializer { return false; }
                if !self.eat(K::Comma) { return if field { self.field_terminator() } else { self.eat(K::Semi) }; }
            }
        }
        fn parameters(&mut self) -> bool {
            if !self.eat(K::LParen) { return false; }
            if self.eat(K::RParen) { return true; }
            loop {
                // A trailing comma attempts a type at ')', then the parser
                // leaves that delimiter for the parameter-list production.
                if self.eat(K::RParen) { return true; }
                while self.eat(K::FinalKw) {}
                if !self.type_() { return false; }
                self.eat(K::Ellipsis);
                if !self.name() { return false; }
                while self.eat(K::LBrack) {
                    if !self.eat(K::RBrack) { return self.eat(K::RParen); }
                }
                if self.eat(K::Comma) { continue; }
                // These isolated malformed suffixes recover to ')'. Other
                // punctuation and incomplete declarations remain uncertified.
                if self.eat(K::Ellipsis) || self.eat(K::Eq) { return self.eat(K::RParen); }
                return self.eat(K::RParen);
            }
        }
        fn arguments(&mut self) -> bool {
            if !self.eat(K::LParen) { return false; }
            if self.eat(K::RParen) { return true; }
            loop {
                if !self.expr() { return false; }
                if self.eat(K::Comma) { continue; }
                if self.eat(K::RParen) { return true; }
                // Recovery skips simple malformed argument tails rather than
                // parsing their range values or starting a nested declaration.
                while self.kinds.get(self.pos).is_some_and(|kind| matches!(kind,
                    K::Ellipsis | K::Comma | K::Question | K::Ident | K::IntLiteral | K::LongLiteral |
                    K::FloatLiteral | K::DoubleLiteral)) { self.pos += 1; }
                return self.eat(K::RParen);
            }
        }
        fn member(&mut self, class_name: &str, interface: bool, annotation: bool) -> bool {
            let start = self.pos;
            if !interface && !annotation && self.leading_comma_annotation_member() { return true; }
            self.pos = start;
            if !self.modifiers(false) { return false; }
            let modifiers = self.kinds[start..self.pos].to_vec();
            if self.at(K::ClassKw) || self.at(K::InterfaceKw) || (self.at(K::At) && self.kinds.get(self.pos + 1) == Some(&K::InterfaceKw)) { return self.type_body(); }
            if self.at(K::Ident) && self.kinds.get(self.pos + 1) == Some(&K::LParen) {
                if interface || self.texts[self.pos] != class_name || modifiers.iter().any(|kind| !matches!(kind, K::PublicKw | K::ProtectedKw | K::PrivateKw)) { return false; }
                self.pos += 1;
                return self.parameters() && self.block(true);
            }
            let void = self.eat(K::VoidKw);
            if !void && !self.type_with_trailing_annotations(true) { return false; }
            let name = self.pos;
            if !self.name() { return !void && !interface && (self.eat(K::Semi) || self.pos == self.kinds.len()); }
            if self.pos == self.kinds.len() { return !interface || void; }
            if self.at(K::LParen) {
                if modifiers.iter().any(|kind| matches!(kind, K::TransientKw | K::VolatileKw)) { return false; }
                if annotation {
                    if void || self.kinds.get(self.pos + 1) != Some(&K::RParen) { return false; }
                    return self.parameters() && self.eat(K::Semi);
                }
                return self.parameters() && (self.eat(K::Semi) || self.block(false));
            }
            if void || modifiers.iter().any(|kind| matches!(kind, K::AbstractKw | K::NativeKw | K::SynchronizedKw | K::StrictfpKw)) { return false; }
            self.pos = name;
            self.declarators(true, interface)
        }
        fn leading_comma_annotation_member(&mut self) -> bool {
            let start = self.pos;
            if !self.eat(K::At) || !self.qualified_name(false) || !self.eat(K::LParen)
                || !self.eat(K::LBrace) || !self.eat(K::Comma) { return false; }
            if !self.at(K::IntLiteral) || !self.texts[self.pos].bytes().all(|ch| ch.is_ascii_digit()) { return false; }
            self.pos += 1;
            if !self.eat(K::RBrace) || !self.eat(K::RParen) || !self.eat(K::VoidKw)
                || !self.eat(K::Ident) || !self.eat(K::LParen) || !self.eat(K::RParen)
                || !self.eat(K::LBrace) || !self.eat(K::RBrace) || !self.at(K::RBrace) { return false; }
            // The annotation's '}' closes the class during recovery, then the
            // compilation-unit production skips the empty method and outer
            // '}'. Nested types and subsequent members need separate proofs.
            self.kinds[..start].iter().fold(0isize, |depth, kind| match kind {
                K::LBrace => depth + 1, K::RBrace => depth - 1, _ => depth,
            }) == 1
        }
        fn block(&mut self, constructor: bool) -> bool {
            if !self.eat(K::LBrace) { return self.pos == self.kinds.len(); }
            if constructor && self.kinds.get(self.pos).is_some_and(|kind| matches!(kind, K::ThisKw | K::SuperKw))
                && self.kinds.get(self.pos + 1) == Some(&K::LParen) {
                self.pos += 1;
                if !self.arguments() || !self.eat(K::Semi) { return false; }
            }
            while !self.eat(K::RBrace) {
                if self.pos == self.kinds.len() { return true; }
                if self.kinds.get(self.pos).is_some_and(|kind| Parser::starts_member_only(*kind)) { return true; }
                let start = self.pos;
                while self.eat(K::FinalKw) {}
                if self.type_() && self.at_name() {
                    if !self.declarators(false, false) { return false; }
                } else {
                    self.pos = start;
                    if !self.statement() { return false; }
                }
            }
            true
        }
        fn condition(&mut self) -> bool { self.eat(K::LParen) && self.expr() && self.eat(K::RParen) }
        fn statement(&mut self) -> bool {
            let start = self.pos;
            if self.ordinary_statement() { return true; }
            self.pos = start;
            if !self.expr() || self.pos == start || not_statement_position(&self.kinds[start..self.pos]).is_none() { return false; }
            self.eat(K::Colon);
            self.eat(K::Semi)
        }
        fn catcher(&mut self) -> bool {
            if !self.eat(K::CatchKw) || !self.eat(K::LParen) { return false; }
            while self.eat(K::FinalKw) {}
            if !self.type_() { return false; }
            while self.eat(K::Pipe) { if !self.type_() { return false; } }
            self.name() && self.eat(K::RParen) && self.block(false)
        }
        fn ordinary_statement(&mut self) -> bool {
            if self.at(K::CatchKw) { return self.catcher(); }
            if self.eat(K::ElseKw) || self.eat(K::FinallyKw) { return self.statement(); }
            if self.eat(K::TryKw) {
                // Resources have additional declaration and recovery rules.
                if !self.block(false) { return false; }
                while self.at(K::CatchKw) { if !self.catcher() { return false; } }
                return !self.eat(K::FinallyKw) || self.block(false);
            }
            if self.at(K::LBrace) { return self.block(false); }
            if self.eat(K::Semi) { return true; }
            if self.eat(K::ReturnKw) { return self.eat(K::Semi) || (self.expr() && self.eat(K::Semi)); }
            if self.eat(K::ThrowKw) { return self.expr() && self.eat(K::Semi); }
            if self.eat(K::BreakKw) || self.eat(K::ContinueKw) { return self.eat(K::Semi); }
            if self.eat(K::IfKw) {
                return self.condition() && self.statement() && (!self.eat(K::ElseKw) || self.statement());
            }
            if self.eat(K::WhileKw) { return self.condition() && self.statement(); }
            if self.eat(K::DoKw) { return self.statement() && self.eat(K::WhileKw) && self.condition() && self.eat(K::Semi); }
            let prefix_update = self.eat(K::Inc) || self.eat(K::Dec);
            if self.eat(K::ThisKw) || self.eat(K::SuperKw) {
                if !self.eat(K::Dot) || !self.eat(K::Ident) { return false; }
            } else if !self.eat(K::Ident) { return false; }
            while self.eat(K::Dot) { if !self.eat(K::Ident) { return false; } }
            if prefix_update || self.eat(K::Inc) || self.eat(K::Dec) { return self.eat(K::Semi); }
            if self.at(K::LParen) { return self.arguments() && self.eat(K::Semi); }
            if self.kinds.get(self.pos).is_some_and(|kind| matches!(kind, K::Eq | K::PlusEq | K::MinusEq |
                K::StarEq | K::SlashEq | K::PercentEq | K::AmpEq | K::PipeEq | K::CaretEq | K::LtLtEq | K::GtGtEq | K::GtGtGtEq)) {
                self.pos += 1;
                return self.expr() && self.eat(K::Semi);
            }
            false
        }
        fn type_body(&mut self) -> bool {
            let annotation = self.eat(K::At);
            let interface = self.eat(K::InterfaceKw);
            if annotation && !interface { return false; }
            if !interface && !self.eat(K::ClassKw) { return false; }
            let name = self.texts.get(self.pos).cloned().unwrap_or_default();
            if !self.eat(K::Ident) { return false; }
            if !self.eat(K::LBrace) { return self.pos == self.kinds.len(); }
            while !self.at(K::RBrace) {
                if self.pos == self.kinds.len() { return true; }
                if self.eat(K::Semi) { continue; }
                if !self.member(&name, interface, annotation) { return false; }
            }
            self.pos += 1;
            true
        }
        fn qualified_name(&mut self, star: bool) -> bool {
            if !self.eat(K::Ident) { return false; }
            while self.eat(K::Dot) {
                if star && self.eat(K::Star) { return true; }
                if !self.eat(K::Ident) { return false; }
            }
            true
        }
        fn annotation(&mut self) -> bool {
            if !self.eat(K::At) || !self.qualified_name(false) { return false; }
            if !self.eat(K::LParen) { return true; }
            if self.eat(K::RParen) { return true; }
            loop {
                if self.at_name() && self.kinds.get(self.pos + 1) == Some(&K::Eq) { self.pos += 2; }
                if !self.annotation_value() { return false; }
                if !self.eat(K::Comma) { return self.eat(K::RParen); }
                // The parser reports an absent annotation argument here and
                // leaves the delimiter for its enclosing annotation to close.
                if self.eat(K::RParen) { return true; }
            }
        }
        fn annotation_value(&mut self) -> bool {
            if self.at(K::At) { return self.annotation(); }
            if !self.eat(K::LBrace) { return self.expr(); }
            if self.eat(K::RBrace) { return true; }
            loop {
                if !self.annotation_value() { return false; }
                if !self.eat(K::Comma) || self.at(K::RBrace) { return self.eat(K::RBrace); }
            }
        }
        fn annotation_start(&self) -> bool { self.at(K::At) && self.kinds.get(self.pos + 1) == Some(&K::Ident) }
        fn header_name(&mut self, star: bool) -> bool {
            if !self.eat(K::Ident) { return self.annotation_start(); }
            while self.eat(K::Dot) {
                if star && self.eat(K::Star) { return true; }
                if !self.eat(K::Ident) { return self.annotation_start(); }
            }
            true
        }
        fn recover_header_declaration(&mut self) -> bool {
            if self.eat(K::ImportKw) {
                self.eat(K::StaticKw);
                return self.header_name(true) && (self.annotation_start() || self.eat(K::Semi));
            }
            // Adjacent type/name pairs could be preview unnamed-class fields;
            // module/open have special compilation-unit grammar. Do not certify.
            if self.texts.get(self.pos).is_some_and(|text| matches!(text.as_str(), "module" | "open")) { return false; }
            self.qualified_name(false) && self.eat(K::Semi)
        }
        fn unit(&mut self) -> bool {
            let mut recover_headers = false;
            if self.eat(K::PackageKw) {
                if !self.header_name(false) { return false; }
                if self.annotation_start() { recover_headers = true; }
                else if !self.eat(K::Semi) { return false; }
            }
            while !recover_headers && self.eat(K::ImportKw) {
                self.eat(K::StaticKw);
                if !self.header_name(true) { return false; }
                if self.annotation_start() { recover_headers = true; }
                else if !self.eat(K::Semi) { return false; }
            }
            while self.pos < self.kinds.len() {
                if self.eat(K::Semi) { continue; }
                if !self.modifiers(true) { return false; }
                if self.at(K::ClassKw) || self.at(K::InterfaceKw) || self.at(K::At) {
                    if !self.type_body() { return false; }
                } else if !recover_headers || !self.recover_header_declaration() { return false; }
            }
            true
        }
    }
    let (kinds, texts) = tokens.into_iter().map(|token| (token.kind, token.text)).unzip();
    Certificate { kinds, texts, pos: 0 }.unit()
}
