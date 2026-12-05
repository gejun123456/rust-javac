mod token;
pub(crate) mod character;
pub(crate) mod java_digits;
pub(crate) mod unicode_esc;

use crate::ast::JavaSyntaxKind;
use text_size::{TextRange, TextSize};
use token::TextualToken;
pub use token::raw_to_syntax;

pub use token::TextualToken as RawToken;

pub struct Lexer<'src> {
    inner: logos::Lexer<'src, TextualToken>,
    has_nonascii: bool,
}

impl<'src> Lexer<'src> {
    pub fn new(source: &'src str) -> Self {
        Self {
            inner: logos::Lexer::new(source),
            has_nonascii: !source.is_ascii(),
        }
    }
}

pub struct LexedToken {
    pub kind: JavaSyntaxKind,
    pub range: TextRange,
    pub text: String,
}

impl<'src> Iterator for Lexer<'src> {
    type Item = LexedToken;

    fn next(&mut self) -> Option<Self::Item> {
        let token = self.inner.next()?;
        let span = self.inner.span();
        let kind = match token {
            Ok(t) => raw_to_syntax(t),
            Err(()) => JavaSyntaxKind::Error,
        };
        let (kind, span) = self.unicode_number(kind, span);
        let start = TextSize::new(span.start as u32);
        let end = TextSize::new(span.end as u32);
        Some(LexedToken {
            kind,
            range: TextRange::new(start, end),
            text: self.inner.slice().to_string(),
        })
    }
}

impl Lexer<'_> {
    fn unicode_number(&mut self, kind: JavaSyntaxKind, span: std::ops::Range<usize>) -> (JavaSyntaxKind, std::ops::Range<usize>) {
        use JavaSyntaxKind::*;
        if !self.has_nonascii || !matches!(kind, IntLiteral | LongLiteral | FloatLiteral | DoubleLiteral | Dot | Error) { return (kind, span); }
        let tail = &self.inner.source()[span.start..];
        let mut ascii = String::new();
        let mut ends = vec![0];
        let mut nonascii = false;
        for (offset, ch) in tail.char_indices() {
            if matches!(ch, '+' | '-') {
                let hex = ascii.starts_with("0x") || ascii.starts_with("0X");
                if !(ascii.ends_with(['p', 'P']) && hex || ascii.ends_with(['e', 'E']) && !hex) { break; }
            }
            let mapped = if ch.is_ascii() && (ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '+' | '-')) { ch }
                else if !ch.is_ascii() {
                    let Some(digit) = java_digits::value(ch, 16) else { break; };
                    let hex_mantissa = (ascii.starts_with("0x") || ascii.starts_with("0X")) && !ascii.contains(['p', 'P']);
                    if digit >= 10 && !hex_mantissa { break; }
                    nonascii = true;
                    char::from_digit(digit, 16).unwrap()
                } else { break; };
            ascii.push(mapped);
            ends.push(offset + ch.len_utf8());
        }
        if !nonascii || ascii.is_empty() { return (kind, span); }
        // A non-ASCII zero starts scanNumber(radix=10), bypassing the ASCII
        // zero branch that recognizes hexadecimal/binary prefixes and octal.
        if tail.chars().next().is_some_and(|ch| !ch.is_ascii() && java_digits::value(ch, 10) == Some(0)) {
            ascii.replace_range(..1, "1");
        }
        let mut shadow = logos::Lexer::<TextualToken>::new(&ascii);
        let Some(Ok(token)) = shadow.next() else { return (kind, span); };
        let normalized_kind = raw_to_syntax(token);
        if !matches!(normalized_kind, IntLiteral | LongLiteral | FloatLiteral | DoubleLiteral) { return (kind, span); }
        let end = span.start + ends[shadow.span().end];
        if end < span.end { return (kind, span); }
        self.inner.bump(end - span.end);
        (normalized_kind, span.start..end)
    }
}
