#[allow(dead_code)]
pub fn unescape_unicode(src: &str) -> String {
    translate_unicode(src).text
}

pub(crate) struct UnicodeTranslation {
    pub text: String,
    pub raw_offsets: Vec<usize>,
    pub precise: bool,
}

pub(crate) fn translate_unicode(src: &str) -> UnicodeTranslation {
    let mut result = String::with_capacity(src.len());
    let mut raw_offsets = vec![0];
    let mut precise = true;
    fn push(result: &mut String, offsets: &mut Vec<usize>, ch: char, start: usize, end: usize, identity: bool) {
        *offsets.last_mut().unwrap() = start;
        result.push(ch);
        for index in 1..ch.len_utf8() { offsets.push(if identity { start + index } else { start }); }
        offsets.push(end);
    }
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut trailing_slashes = 0usize;
    let mut last_from_unicode = false;

    while i < bytes.len() {
        let raw_start = i;
        if bytes[i] == b'\\' {
            // Eligibility counts backslashes in the translated result, with
            // a special rule for a preceding Unicode escape (JLS 3.3).
            // Grouping only raw input slashes loses that distinction.
            let eligible = last_from_unicode || trailing_slashes % 2 == 0;
            if eligible && bytes.get(i + 1) == Some(&b'u') {
                if let Some((code, next_i)) = parse_unicode_unit(bytes, i + 1) {
                    i = next_i;
                    if (0xD800..=0xDBFF).contains(&code)
                        && i + 1 < bytes.len()
                        && bytes[i] == b'\\'
                        && bytes[i + 1] == b'u'
                        && let Some((low, after_low)) = parse_unicode_unit(bytes, i + 1)
                        && (0xDC00..=0xDFFF).contains(&low)
                    {
                        let combined = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                        if let Some(ch) = char::from_u32(combined) {
                            push(&mut result, &mut raw_offsets, ch, raw_start, after_low, false);
                            i = after_low;
                            trailing_slashes = 0;
                            last_from_unicode = true;
                            continue;
                        }
                    }
                    if let Some(ch) = char::from_u32(code) {
                        precise &= !matches!(ch, '\\' | '\r' | '\n');
                        push(&mut result, &mut raw_offsets, ch, raw_start, i, false);
                        trailing_slashes = if ch == '\\' { trailing_slashes + 1 } else { 0 };
                        last_from_unicode = true;
                        continue;
                    }
                    precise = false;
                    // Lone UTF-16 surrogates (0xD800..=0xDFFF) cannot be represented in UTF-8.
                    // Keep them as `\uXXXX` so character/string scanning decodes the u16 code unit.
                    for ch in format!("\\u{code:04X}").chars() {
                        push(&mut result, &mut raw_offsets, ch, raw_start, i, false);
                    }
                    trailing_slashes = 0;
                    last_from_unicode = true;
                    continue;
                }
            }
            precise = false;
            push(&mut result, &mut raw_offsets, '\\', raw_start, i + 1, true);
            i += 1;
            trailing_slashes += 1;
            last_from_unicode = false;
            continue;
        }

        let ch = src[i..].chars().next().unwrap();
        push(&mut result, &mut raw_offsets, ch, raw_start, i + ch.len_utf8(), true);
        i += ch.len_utf8();
        trailing_slashes = 0;
        last_from_unicode = false;
    }

    UnicodeTranslation { text: result, raw_offsets, precise }
}

fn parse_unicode_unit(bytes: &[u8], mut i: usize) -> Option<(u32, usize)> {
    while i < bytes.len() && bytes[i] == b'u' {
        i += 1;
    }
    if i + 4 > bytes.len() {
        return None;
    }
    let hex = std::str::from_utf8(&bytes[i..i + 4]).ok()?;
    let code = u32::from_str_radix(hex, 16).ok()?;
    Some((code, i + 4))
}
