use crate::ast::JavaSyntaxKind;
use crate::diagnostics::Diagnostic;
use crate::lexer::Lexer;
use crate::parser::display::token_display;
use rowan::GreenNodeBuilder;
use text_size::{TextRange, TextSize};

#[derive(Clone)]
pub struct Parse {
    pub green_node: rowan::GreenNode,
    pub errors: Vec<ParseError>,
    pub integer_overflows: Vec<crate::diagnostics::javac::IntegerOverflow>,
    pub literal_errors: Vec<crate::diagnostics::javac::LiteralDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct ParseError {
    pub message: String,
    pub offset: usize,
    pub len: usize,
    pub label: String,
    pub help: Option<String>,
    pub draw: Option<crate::diagnostics::javac::LiteralDiagnostic>,
    /// Direct Log.error calls bypass JavacParser's syntax-position suppression.
    pub draw_direct: bool,
}

impl ParseError {
    pub fn diagnostic(&self) -> Diagnostic {
        Diagnostic::error(self.message.clone(), self.range())
            .with_code("P0001")
            .with_primary_label(self.label.clone())
            .with_help(
                self.help
                    .clone()
                    .unwrap_or_else(|| "check the token at the highlighted position".to_string()),
            )
    }

    fn range(&self) -> TextRange {
        let start = TextSize::from(self.offset.min(u32::MAX as usize) as u32);
        let end = TextSize::from((self.offset + self.len).min(u32::MAX as usize) as u32);
        TextRange::new(start, end)
    }
}

pub(crate) struct Token {
    pub(crate) kind: JavaSyntaxKind,
    pub(crate) text: String,
    pub(crate) offset: usize,
}

pub struct Parser {
    pub(crate) source: String,
    pub(crate) tokens: Vec<Token>,
    pub(crate) pos: usize,
    pub(crate) guard_terminator: Option<usize>,
    trivia_end: usize,
    pub(crate) builder: GreenNodeBuilder<'static>,
    pub(crate) errors: Vec<ParseError>,
    pub(crate) negative_integer_offsets: Vec<usize>,
    pub(crate) integer_overflows: Vec<crate::diagnostics::javac::IntegerOverflow>,
}

impl Parser {
    pub(crate) fn starts_member_only(kind: JavaSyntaxKind) -> bool {
        matches!(kind, JavaSyntaxKind::PublicKw | JavaSyntaxKind::ProtectedKw | JavaSyntaxKind::PrivateKw |
            JavaSyntaxKind::StaticKw | JavaSyntaxKind::TransientKw | JavaSyntaxKind::NativeKw | JavaSyntaxKind::VolatileKw)
    }

    pub(crate) fn is_identifier(kind: JavaSyntaxKind) -> bool {
        matches!(
            kind,
            JavaSyntaxKind::Ident
                | JavaSyntaxKind::VarKw
                | JavaSyntaxKind::YieldKw
                | JavaSyntaxKind::RecordKw
                | JavaSyntaxKind::SealedKw
                | JavaSyntaxKind::PermitsKw
        )
    }
    pub fn parse(source: &str) -> Parse {
        Self::parse_with_source_version(source, 21)
    }

    /// Parse using the contextual keywords of the selected source release.
    pub fn parse_with_source_version(source: &str, source_version: u32) -> Parse {
        Self::parse_internal(source, source_version, &[])
    }

    /// Reparse a synthetic wrapper without losing identifier classifications
    /// already established by the original source parser.
    pub(crate) fn parse_with_identifier_offsets(source: &str, identifiers: &[usize]) -> Parse {
        Self::parse_internal(source, 21, identifiers)
    }

    fn parse_internal(source: &str, source_version: u32, identifiers: &[usize]) -> Parse {
        let translated = source.contains("\\u").then(|| crate::lexer::unicode_esc::translate_unicode(source));
        let effective = translated.as_ref().map_or(source, |translated| translated.text.as_str());
        let lexer = Lexer::new(effective);
        // Keep the modern parser's hot path unchanged. Older releases adapt
        // tokens during collection, without re-lexing or changing source text.
        let mut tokens: Vec<_> = if source_version >= 17 {
            lexer.map(|t| Token {
                kind: t.kind, text: t.text, offset: u32::from(t.range.start()) as usize,
            }).collect()
        } else {
            lexer.map(|t| Token {
                kind: match t.kind {
                    JavaSyntaxKind::Underscore if source_version < 9 => JavaSyntaxKind::Ident,
                    JavaSyntaxKind::VarKw if source_version < 10 => JavaSyntaxKind::Ident,
                    JavaSyntaxKind::YieldKw if source_version < 14 => JavaSyntaxKind::Ident,
                    JavaSyntaxKind::RecordKw if source_version < 16 => JavaSyntaxKind::Ident,
                    JavaSyntaxKind::SealedKw | JavaSyntaxKind::PermitsKw if source_version < 17 => JavaSyntaxKind::Ident,
                    kind => kind,
                },
                text: t.text, offset: u32::from(t.range.start()) as usize,
            }).collect()
        };
        if !identifiers.is_empty() {
            for token in &mut tokens {
                let offset = translated.as_ref().map_or(token.offset, |text| text.raw_offsets[token.offset]);
                if identifiers.binary_search(&offset).is_ok() { token.kind = JavaSyntaxKind::Ident; }
            }
        }
        let literal_errors = tokens.iter().flat_map(|token|
            crate::diagnostics::javac::literal_diagnostics(&token.text, token.kind, token.offset)).collect();

        let mut parser = Parser {
            source: effective.to_string(),
            tokens,
            pos: 0,
            guard_terminator: None,
            trivia_end: 0,
            builder: GreenNodeBuilder::new(),
            errors: Vec::new(),
            negative_integer_offsets: Vec::new(),
            integer_overflows: Vec::new(),
        };

        crate::parser::top_level::compilation_unit(&mut parser);
        let green_node = parser.builder.finish();

        let mut result = Parse {
            green_node,
            errors: parser.errors,
            integer_overflows: parser.integer_overflows,
            literal_errors,
        };
        if let Some(translated) = translated {
            let raw = |offset: usize| translated.raw_offsets[offset.min(translated.raw_offsets.len() - 1)];
            for error in &mut result.integer_overflows { error.offset = raw(error.offset); }
            for error in &mut result.literal_errors { error.offset = raw(error.offset); error.token_offset = raw(error.token_offset); }
            for error in &mut result.errors {
                let end = raw(error.offset + error.len);
                error.offset = raw(error.offset);
                error.len = end.saturating_sub(error.offset);
                if let Some(draw) = &mut error.draw { draw.offset = raw(draw.offset); draw.token_offset = raw(draw.token_offset); }
            }
        }
        result
    }

    pub(crate) fn is_legacy_record_declaration(&self, position: usize) -> bool {
        self.legacy_keyword_at(position, "record")
            && self.tokens.get(position + 1).is_some_and(|token| Self::is_identifier(token.kind))
            && self.tokens.get(position + 2).is_some_and(|token|
                matches!(token.kind, JavaSyntaxKind::LParen | JavaSyntaxKind::Lt))
    }

    pub(crate) fn legacy_keyword_at(&self, position: usize, text: &str) -> bool {
        self.tokens.get(position).is_some_and(|token|
            token.kind == JavaSyntaxKind::Ident && token.text == text)
    }

    pub(crate) fn is_legacy_sealed_modifier(&self, position: usize) -> bool {
        use JavaSyntaxKind::*;
        if !self.legacy_keyword_at(position, "sealed") { return false; }
        let mut next = Lookahead { tokens: &self.tokens, pos: position + 1 };
        loop {
            if next.at_any(&[PublicKw, ProtectedKw, PrivateKw, AbstractKw, FinalKw,
                StaticKw, StrictfpKw, SealedKw, NonSealedKw])
                || self.legacy_keyword_at(next.position(), "sealed") {
                next.advance();
            } else if next.at(At) {
                let before = next.position();
                next.skip_annotations();
                if next.position() == before { return false; }
            } else {
                return next.at_any(&[ClassKw, InterfaceKw]);
            }
        }
    }

    pub(crate) fn start(&mut self) -> Marker {
        let _pos = self.pos;
        let checkpoint = self.builder.checkpoint();
        Marker { _pos, checkpoint }
    }

    pub(crate) fn kind(&self) -> JavaSyntaxKind {
        self.tokens
            .get(self.pos)
            .map(|t| t.kind)
            .unwrap_or(JavaSyntaxKind::Error)
    }

    pub(crate) fn look(&self, ahead: usize) -> JavaSyntaxKind {
        self.tokens
            .get(self.pos + ahead)
            .map(|t| t.kind)
            .unwrap_or(JavaSyntaxKind::Error)
    }

    pub(crate) fn at(&self, k: JavaSyntaxKind) -> bool {
        self.kind() == k || (k == JavaSyntaxKind::Ident && Self::is_identifier(self.kind()))
    }

    pub(crate) fn at_any(&self, ks: &[JavaSyntaxKind]) -> bool {
        ks.contains(&self.kind())
    }

    pub(crate) fn bump(&mut self) {
        if self.pos < self.tokens.len() {
            let tok = &self.tokens[self.pos];
            if self.trivia_end < tok.offset {
                self.builder.token(
                    JavaSyntaxKind::Whitespace.into(),
                    &self.source[self.trivia_end..tok.offset],
                );
            }
            self.builder.token(tok.kind.into(), tok.text.as_str());
            self.trivia_end = tok.offset + tok.text.len();
            self.pos += 1;
        }
    }

    pub(crate) fn expect(&mut self, k: JavaSyntaxKind) {
        if self.at(k) {
            if k == JavaSyntaxKind::Ident {
                self.tokens[self.pos].kind = k;
            }
            self.bump();
        } else {
            self.err_expected(k);
        }
    }

    pub(crate) fn expect_type_identifier(&mut self) {
        if self.kind() != JavaSyntaxKind::Ident {
            self.err_expected(JavaSyntaxKind::Ident);
            if Self::is_identifier(self.kind()) {
                self.bump();
            }
        } else {
            self.bump();
        }
    }

    /// A recovery production must consume input or return to its caller.
    pub(crate) fn ensure_progress(&mut self, before: usize) {
        if self.pos == before && self.pos < self.tokens.len() {
            self.err_and_bump("unexpected token; skipping to recover");
        }
    }

    pub(crate) fn expect_type_gt(&mut self) {
        use JavaSyntaxKind::*;
        if matches!(self.kind(), GtGt | GtGtGt) {
            let token = &mut self.tokens[self.pos];
            if self.trivia_end < token.offset {
                self.builder.token(
                    Whitespace.into(),
                    &self.source[self.trivia_end..token.offset],
                );
            }
            self.builder.token(Gt.into(), ">");
            token.offset += 1;
            token.text.remove(0);
            token.kind = if token.kind == GtGtGt { GtGt } else { Gt };
            self.trivia_end = token.offset;
        } else {
            self.expect(Gt);
        }
    }

    pub(crate) fn eat(&mut self, k: JavaSyntaxKind) -> bool {
        if self.at(k) {
            if k == JavaSyntaxKind::Ident {
                self.tokens[self.pos].kind = k;
            }
            self.bump();
            true
        } else {
            false
        }
    }

    pub(crate) fn err(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        let (offset, len) = self.current_span();
        let found = token_display(self.kind());
        self.errors.push(ParseError {
            message: msg,
            offset,
            len,
            label: format!("found {found}"),
            help: None,
            draw: None,
            draw_direct: false,
        });
    }

    pub(crate) fn err_and_bump(&mut self, msg: impl Into<String>) {
        self.err(msg);
        self.bump();
    }

    pub(crate) fn err_illegal_expression(&mut self) {
        self.err(format!("unexpected token in expression: {:?}", self.kind()));
        if self.pos < self.tokens.len() {
            let (offset, _) = self.current_span();
            self.errors.last_mut().unwrap().draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
                offset, token_offset: offset, key: "compiler.err.illegal.start.of.expr", arguments: Vec::new() });
        }
    }

    pub(crate) fn err_repeated_modifier(&mut self) {
        self.err("repeated modifier");
        let (offset, _) = self.current_span();
        self.errors.last_mut().unwrap().draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
            offset, token_offset: offset, key: "compiler.err.repeated.modifier", arguments: Vec::new() });
    }

    pub(crate) fn err_illegal_type(&mut self) {
        self.err("illegal start of type");
        let (offset, _) = self.current_span();
        self.errors.last_mut().unwrap().draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
            offset, token_offset: offset, key: "compiler.err.illegal.start.of.type", arguments: Vec::new() });
    }

    pub(crate) fn err_argument_terminator(&mut self) {
        self.err("expected argument separator or closing parenthesis");
        let (token_offset, _) = self.current_span();
        self.errors.last_mut().unwrap().draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
            offset: self.trivia_end, token_offset, key: "compiler.err.expected2",
            arguments: ["')'", "','"].into_iter().map(str::to_owned).collect() });
    }

    pub(crate) fn err_type_argument_terminator(&mut self) {
        self.err("expected type argument separator or closing angle bracket");
        let (offset, _) = self.current_span();
        self.errors.last_mut().unwrap().draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
            offset, token_offset: offset, key: "compiler.err.expected2",
            arguments: [">", "','"].into_iter().map(str::to_owned).collect() });
    }

    pub(crate) fn err_class_literal_annotations(&mut self, direct: bool) {
        self.err("annotations are not allowed on class literals");
        let (offset, _) = self.current_span();
        let error = self.errors.last_mut().unwrap();
        error.draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
            offset, token_offset: offset, key: "compiler.err.no.annotations.on.dot.class", arguments: Vec::new() });
        error.draw_direct = direct;
    }

    pub(crate) fn err_annotation_array_terminator(&mut self) {
        self.err("missing annotation array element value");
        let (token_offset, _) = self.current_span();
        self.errors.last_mut().unwrap().draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
            offset: self.trivia_end, token_offset,
            key: "compiler.err.annotation.missing.element.value", arguments: Vec::new() });
    }

    pub(crate) fn err_parameter_terminator(&mut self) {
        self.err("expected parameter separator, closing parenthesis, or array dimension");
        let (token_offset, _) = self.current_span();
        self.errors.last_mut().unwrap().draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
            offset: self.trivia_end, token_offset, key: "compiler.err.expected3",
            arguments: ["','", "')'", "'['"].into_iter().map(str::to_owned).collect() });
    }

    pub(crate) fn err_statement_keyword(&mut self, offset: usize, key: &'static str) {
        let (token_offset, _) = self.current_span();
        self.errors.push(ParseError {
            message: key.to_owned(), offset, len: 1,
            label: "invalid statement keyword".to_owned(), help: None,
            draw_direct: false,
            draw: Some(crate::diagnostics::javac::LiteralDiagnostic {
                offset, token_offset, key, arguments: Vec::new() }),
        });
    }

    pub(crate) fn err_not_statement(&mut self, offset: usize) {
        let (token_offset, _) = self.current_span();
        self.errors.push(ParseError {
            message: "not a statement".to_owned(), offset, len: 1,
            label: "invalid statement expression".to_owned(), help: None,
            draw_direct: false,
            draw: Some(crate::diagnostics::javac::LiteralDiagnostic {
                offset, token_offset, key: "compiler.err.not.stmt", arguments: Vec::new() }),
        });
    }

    pub(crate) fn err_index_annotation(&mut self, offset: usize) {
        let (token_offset, _) = self.current_span();
        self.errors.push(ParseError {
            message: "type annotations are not allowed on array access".to_owned(),
            offset, len: 1, label: "illegal type annotation".to_owned(), help: None,
            draw_direct: false,
            draw: (self.pos < self.tokens.len()).then_some(crate::diagnostics::javac::LiteralDiagnostic {
                offset, token_offset, key: "compiler.err.illegal.start.of.expr", arguments: Vec::new() }),
        });
    }

    pub(crate) fn err_type_declaration(&mut self) {
        self.err("expected type declaration");
        if self.pos < self.tokens.len() {
            let (offset, _) = self.current_span();
            self.errors.last_mut().unwrap().draw = Some(crate::diagnostics::javac::LiteralDiagnostic {
                offset, token_offset: offset, key: "compiler.err.expected4",
                arguments: ["class", "interface", "enum", "record"].into_iter().map(str::to_owned).collect() });
        }
    }

    fn err_expected(&mut self, expected: JavaSyntaxKind) {
        let (offset, len) = self.current_span();
        let argument = match expected {
            JavaSyntaxKind::Semi => Some("';'"),
            JavaSyntaxKind::Dot => Some("'.'"),
            JavaSyntaxKind::Ident => Some("token.identifier"),
            JavaSyntaxKind::RBrack => Some("']'"),
            JavaSyntaxKind::RParen => Some("')'"),
            _ => None,
        };
        let draw = if self.pos == self.tokens.len() {
            Some(crate::diagnostics::javac::LiteralDiagnostic { offset: self.trivia_end,
                token_offset: offset, key: "compiler.err.premature.eof", arguments: Vec::new() })
        } else {
            argument.map(|argument| crate::diagnostics::javac::LiteralDiagnostic { offset: self.trivia_end,
                token_offset: offset, key: "compiler.err.expected", arguments: vec![argument.to_owned()] })
        };
        let expected = token_display(expected);
        let found = token_display(self.kind());
        self.errors.push(ParseError {
            message: format!("expected {expected}, found {found}"),
            offset,
            len,
            label: format!("expected {expected} here"),
            help: Some(format!("insert {expected} or remove {found}")),
            draw_direct: false,
            draw,
        });
    }

    fn current_span(&self) -> (usize, usize) {
        self.tokens
            .get(self.pos)
            .map(|token| (token.offset, token.text.len().max(1)))
            .unwrap_or_else(|| (self.source.len(), 0))
    }

    pub(crate) fn lookahead(&self) -> Lookahead<'_> {
        Lookahead {
            tokens: &self.tokens,
            pos: self.pos,
        }
    }
}

pub(crate) struct Marker {
    _pos: usize,
    checkpoint: rowan::Checkpoint,
}

impl Marker {
    pub(crate) fn complete(self, p: &mut Parser, kind: JavaSyntaxKind) {
        p.builder.start_node_at(self.checkpoint, kind.into());
        p.builder.finish_node();
    }

    pub(crate) fn abandon(self, _p: &mut Parser) {}
}

#[derive(Clone)]
pub(crate) struct Lookahead<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Lookahead<'a> {
    pub(crate) fn position(&self) -> usize { self.pos }
    pub(crate) fn at(&self, kind: JavaSyntaxKind) -> bool {
        self.kind() == kind || (kind == JavaSyntaxKind::Ident && Parser::is_identifier(self.kind()))
    }

    pub(crate) fn kind(&self) -> JavaSyntaxKind {
        self.tokens
            .get(self.pos)
            .map(|t| t.kind)
            .unwrap_or(JavaSyntaxKind::Error)
    }

    pub(crate) fn at_any(&self, ks: &[JavaSyntaxKind]) -> bool {
        ks.contains(&self.kind())
    }

    pub(crate) fn advance(&mut self) {
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
    }

    pub(crate) fn eat(&mut self, kind: JavaSyntaxKind) -> bool {
        if self.at(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    pub(crate) fn skip_balanced(&mut self, open: JavaSyntaxKind, close: JavaSyntaxKind) {
        if !self.eat(open) {
            return;
        }
        let mut depth = 1usize;
        while depth > 0 && self.pos < self.tokens.len() {
            if self.at(open) {
                depth += 1;
            } else if self.at(close) {
                depth -= 1;
            } else if close == JavaSyntaxKind::Gt {
                match self.kind() {
                    JavaSyntaxKind::GtGt => depth = depth.saturating_sub(2),
                    JavaSyntaxKind::GtGtGt => depth = depth.saturating_sub(3),
                    _ => {}
                }
            }
            self.advance();
        }
    }

    pub(crate) fn skip_annotations(&mut self) {
        use JavaSyntaxKind::*;
        while self.at(At)
            && self
                .tokens
                .get(self.pos + 1)
                .is_some_and(|t| t.kind != InterfaceKw)
        {
            self.advance();
            while self.eat(Ident) {
                if !self.eat(Dot) {
                    break;
                }
            }
            self.skip_balanced(LParen, RParen);
        }
    }

    pub(crate) fn skip_trivia(&mut self) {
        use JavaSyntaxKind::*;
        while self.pos < self.tokens.len()
            && matches!(self.tokens[self.pos].kind, Whitespace | Comment)
        {
            self.pos += 1;
        }
    }

    pub(crate) fn skip_type(&mut self) -> bool {
        use JavaSyntaxKind::*;
        let primitives = [
            IntKw, LongKw, ShortKw, ByteKw, CharKw, FloatKw, DoubleKw, BooleanKw, VoidKw, VarKw,
        ];
        self.skip_annotations();
        if self.at_any(&primitives) {
            self.advance();
            true
        } else if self.at(Ident) {
            while self.eat(Ident) {
                self.skip_balanced(Lt, Gt);
                if !self.eat(Dot) {
                    break;
                }
                self.skip_annotations();
            }
            true
        } else {
            false
        }
    }

    pub(crate) fn skip_array_dims(&mut self) -> bool {
        use JavaSyntaxKind::*;
        let mut any = false;
        loop {
            let saved = self.pos;
            self.skip_annotations();
            if self.at(LBrack)
                && self
                    .tokens
                    .get(self.pos + 1)
                    .is_some_and(|t| t.kind == RBrack)
            {
                self.pos += 2;
                any = true;
            } else {
                self.pos = saved;
                break;
            }
        }
        any
    }

    pub(crate) fn skip_cast_type(&mut self) -> Option<(bool, bool)> {
        use JavaSyntaxKind::*;
        let primitives = [
            IntKw, LongKw, ShortKw, ByteKw, CharKw, FloatKw, DoubleKw, BooleanKw, VoidKw,
        ];
        self.skip_annotations();
        let is_primitive = self.at_any(&primitives);
        if !self.skip_type() {
            return None;
        }
        let has_dims = self.skip_array_dims();
        let mut has_amp = false;
        while self.eat(Amp) {
            has_amp = true;
            if !self.skip_type() {
                return None;
            }
            self.skip_array_dims();
        }
        Some((is_primitive && !has_dims && !has_amp, has_dims || has_amp))
    }
}
