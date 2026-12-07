use ustr::Ustr;

pub(super) fn integer_literal_in_range(text: &str, is_long: bool) -> bool {
    let cleaned = text.trim_end_matches(['l', 'L']).replace('_', "");
    let (digits, radix) = if let Some(digits) = cleaned.strip_prefix("0x").or_else(|| cleaned.strip_prefix("0X")) {
        (digits, 16)
    } else if let Some(digits) = cleaned.strip_prefix("0b").or_else(|| cleaned.strip_prefix("0B")) {
        (digits, 2)
    } else if cleaned.starts_with('0') && cleaned.len() > 1 { (cleaned.as_str(), 8) }
    else { (cleaned.as_str(), 10) };
    let limit = match (is_long, radix == 10) {
        (true, true) => i64::MAX as u128,
        (true, false) => u64::MAX as u128,
        (false, true) => i32::MAX as u128,
        (false, false) => u32::MAX as u128,
    };
    u128::from_str_radix(digits, radix).is_ok_and(|value| value <= limit)
}

pub(super) fn negative_decimal_boundary(text: &str, is_long: bool) -> Option<i64> {
    let cleaned = text.trim_end_matches(['l', 'L']).replace('_', "");
    match (is_long, cleaned.as_str()) {
        (false, "2147483648") => Some(i32::MIN as i64),
        (true, "9223372036854775808") => Some(i64::MIN),
        _ => None,
    }
}

pub(super) fn parse_int_literal(text: &str) -> i64 {
    parse_integer_digits(text.trim_end_matches(['l', 'L']))
}

pub(super) fn parse_long_literal(text: &str) -> i64 {
    parse_integer_digits(text.trim_end_matches(['l', 'L']))
}

pub(super) fn parse_float_literal(text: &str) -> f32 {
    let cleaned = text.trim_end_matches(['f', 'F', 'd', 'D']).replace('_', "");
    if cleaned.starts_with("0x") || cleaned.starts_with("0X") {
        return parse_hex_float(&cleaned).unwrap_or(0.0) as f32;
    }
    cleaned.parse().unwrap_or(0.0)
}

pub(super) fn parse_double_literal(text: &str) -> f64 {
    let cleaned = text.trim_end_matches(['f', 'F', 'd', 'D']).replace('_', "");
    if cleaned.starts_with("0x") || cleaned.starts_with("0X") {
        return parse_hex_float(&cleaned).unwrap_or(0.0);
    }
    cleaned.parse().unwrap_or(0.0)
}

fn parse_hex_float(cleaned: &str) -> Option<f64> {
    let body = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))?;
    let (mantissa_str, exp_str) = body.split_once(['p', 'P'])?;
    let exp: i32 = exp_str.parse().ok()?;
    let (int_part, frac_part) = mantissa_str.split_once('.').unwrap_or((mantissa_str, ""));
    let mut all_hex = String::with_capacity(int_part.len() + frac_part.len());
    all_hex.push_str(int_part);
    all_hex.push_str(frac_part);
    let Some(first_nz) = all_hex.find(|c| c != '0') else {
        return Some(0.0);
    };
    let sig = &all_hex[first_nz..];
    let used_len = sig.len().min(15);
    let mut top: u64 = 0;
    for ch in sig[..used_len].chars() {
        top = top * 16 + ch.to_digit(16)? as u64;
    }
    if sig[used_len..].chars().any(|c| c != '0') {
        top |= 1;
    }
    let shift = exp + (int_part.len() as i32 - (first_nz + used_len) as i32) * 4;
    if shift > 1050 {
        return Some(f64::INFINITY);
    }
    if shift < -1200 {
        return Some(0.0);
    }
    let s1 = shift / 2;
    let s2 = shift - s1;
    Some(((top as f64) * (s1 as f64).exp2()) * (s2 as f64).exp2())
}

pub(super) fn has_float_suffix(text: &str) -> bool {
    text.ends_with(['f', 'F'])
}

pub(super) enum StringLiteralValue {
    Utf8(Ustr),
    Utf16(Box<[u16]>),
}

pub(super) fn parse_char_literal(text: &str) -> u16 {
    let value = text
        .strip_prefix('\'')
        .and_then(|value| value.strip_suffix('\''))
        .unwrap_or(text);
    if let Some((code, len)) = crate::lexer::character::parse_lone_surrogate_escape(value) {
        if len == value.len() {
            return code;
        }
    }
    match decode_escapes(value) {
        Ok(s) => s.chars().next().map_or(0, |ch| ch as u16),
        Err(units) => units.first().copied().unwrap_or(0),
    }
}

pub(super) fn string_literal_value(text: &str) -> StringLiteralValue {
    let unquoted = text
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(text);
    match decode_escapes(unquoted) {
        Ok(s) => StringLiteralValue::Utf8(Ustr::from(&s)),
        Err(units) => StringLiteralValue::Utf16(units.into_boxed_slice()),
    }
}

pub(super) fn text_block_literal_value(text: &str) -> StringLiteralValue {
    let unquoted = text.strip_prefix("\"\"\"")
        .and_then(|value| value.strip_suffix("\"\"\""))
        .unwrap_or(text);
    let Some(opening_end) = unquoted.find(['\r', '\n']) else {
        return StringLiteralValue::Utf8(Ustr::from(""));
    };
    let after_opening = opening_end + if unquoted[opening_end..].starts_with("\r\n") { 2 } else { 1 };
    // JLS 3.10.6 performs line normalization, incidental whitespace removal,
    // and then escape translation, in that order.
    let normalized = unquoted[after_opening..].replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<_> = normalized.split('\n').collect();
    let leading = |line: &str| line.chars().take_while(|ch| java_whitespace(*ch)).count();
    let outdent = if normalized.ends_with('\n') { 0 } else {
        let content_indent = lines.iter().filter(|line| !line.chars().all(java_whitespace))
            .map(|line| leading(line)).min().unwrap_or(usize::MAX);
        let closing_indent = lines.last().filter(|line| line.chars().all(java_whitespace))
            .map_or(usize::MAX, |line| leading(line));
        content_indent.min(closing_indent)
    };
    let stripped = lines.iter().map(|line| {
        let trimmed = line.trim_end_matches(java_whitespace);
        if trimmed.is_empty() { return ""; }
        let drop = outdent.min(leading(line));
        let start = trimmed.char_indices().nth(drop).map_or(trimmed.len(), |(offset, _)| offset);
        &trimmed[start..]
    }).collect::<Vec<_>>().join("\n");
    match decode_escapes_with_lines(&stripped, true) {
        Ok(s) => StringLiteralValue::Utf8(Ustr::from(&s)),
        Err(units) => StringLiteralValue::Utf16(units.into_boxed_slice()),
    }
}

// Character.isWhitespace, used by String.stripIndent; unlike Rust's Unicode
// White_Space property this excludes NBSP, figure space, and narrow NBSP.
fn java_whitespace(ch: char) -> bool {
    matches!(ch, '\u{0009}'..='\u{000d}' | '\u{001c}'..='\u{0020}' |
        '\u{1680}' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200a}' |
        '\u{2028}' | '\u{2029}' | '\u{205f}' | '\u{3000}')
}

// Decode once from left to right, preserving escaped backslashes before n/t
// and preserving lone UTF-16 surrogates from `\uXXXX` escapes.
fn decode_escapes(value: &str) -> Result<String, Vec<u16>> {
    decode_escapes_with_lines(value, false)
}

fn decode_escapes_with_lines(value: &str, text_block: bool) -> Result<String, Vec<u16>> {
    let mut units = Vec::with_capacity(value.len());
    let mut buf = [0u16; 2];
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            units.extend_from_slice(c.encode_utf16(&mut buf));
            continue;
        }
        let Some(escape) = chars.next() else { break };
        if text_block && matches!(escape, '\r' | '\n') {
            if escape == '\r' && chars.peek() == Some(&'\n') { chars.next(); }
            continue;
        }
        match escape {
            'b' => units.push(0x0008),
            't' => units.push(b'\t' as u16),
            'n' => units.push(b'\n' as u16),
            'f' => units.push(0x000C),
            'r' => units.push(b'\r' as u16),
            's' => units.push(b' ' as u16),
            '\'' => units.push(b'\'' as u16),
            '"' => units.push(b'"' as u16),
            '\\' => units.push(b'\\' as u16),
            '0'..='7' => {
                let mut number = escape.to_digit(8).unwrap();
                let limit = if escape <= '3' { 2 } else { 1 };
                for _ in 0..limit {
                    let Some(next) = chars.peek().and_then(|c| c.to_digit(8)) else {
                        break;
                    };
                    chars.next();
                    number = number * 8 + next;
                }
                units.push(number as u16);
            }
            'u' => {
                while chars.peek() == Some(&'u') {
                    chars.next();
                }
                let digits = chars.by_ref().take(4).collect::<String>();
                let code = u16::from_str_radix(&digits, 16).unwrap_or(0xFFFD);
                units.push(code);
            }
            other => units.extend_from_slice(other.encode_utf16(&mut buf)),
        }
    }
    String::from_utf16(&units).map_err(|_| units)
}

fn parse_integer_digits(text: &str) -> i64 {
    let cleaned = text.replace('_', "");
    if let Some(hex) = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).unwrap_or(0) as i64
    } else if let Some(binary) = cleaned
        .strip_prefix("0b")
        .or_else(|| cleaned.strip_prefix("0B"))
    {
        u64::from_str_radix(binary, 2).unwrap_or(0) as i64
    } else if cleaned.starts_with('0') && cleaned.len() > 1 {
        u64::from_str_radix(&cleaned, 8).unwrap_or(0) as i64
    } else {
        cleaned.parse::<u64>().unwrap_or(0) as i64
    }
}
