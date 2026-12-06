//! Java character literals consume exactly one character or escape before
//! checking their closing quote, including during scanner error recovery.
pub(crate) struct CharacterScan {
    pub end: usize,
    pub empty: bool,
    pub closed: bool,
    pub illegal_escape: Option<usize>,
    pub illegal_line_end: bool,
}

pub(crate) fn parse_lone_surrogate_escape(value: &str) -> Option<(u16, usize)> {
    let bytes = value.as_bytes();
    if bytes.first() != Some(&b'\\') || bytes.get(1) != Some(&b'u') {
        return None;
    }
    let mut i = 1;
    while bytes.get(i) == Some(&b'u') {
        i += 1;
    }
    let hex = value.get(i..i + 4)?;
    let code = u16::from_str_radix(hex, 16).ok()?;
    (0xD800..=0xDFFF).contains(&code).then_some((code, i + 4))
}

pub(crate) fn scan(rest: &str) -> CharacterScan {
    if rest.starts_with('\'') {
        return CharacterScan { end: 1, empty: true, closed: true, illegal_escape: None, illegal_line_end: false };
    }
    let illegal_line_end = rest.starts_with(['\r', '\n']);
    let mut illegal_escape = None;
    let mut end = rest.chars().next().map_or(0, char::len_utf8);
    if rest.starts_with('\\') {
        let escaped = rest.as_bytes().get(1).copied();
        if let Some((_, len)) = parse_lone_surrogate_escape(rest) {
            end = len;
        } else if escaped.is_some_and(|ch| matches!(ch, b'0'..=b'7')) {
            end = 2;
            let max = if escaped.unwrap() <= b'3' { 4 } else { 3 };
            while end < max && rest.as_bytes().get(end).is_some_and(|ch| matches!(ch, b'0'..=b'7')) { end += 1; }
        } else if escaped.is_some_and(|ch| matches!(ch, b'b' | b't' | b'n' | b'f' | b'r' | b's' | b'\'' | b'"' | b'\\')) {
            end = 2;
        } else { illegal_escape = Some(1); }
    }
    let closed = rest[end..].starts_with('\'');
    if closed { end += 1; }
    CharacterScan { end, empty: false, closed, illegal_escape, illegal_line_end }
}
