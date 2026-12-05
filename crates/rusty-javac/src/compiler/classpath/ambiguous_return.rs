//! A closed binary envelope for return-only overloads. It proves that loading
//! the class and its two methods cannot produce an independent diagnostic.
use super::{
    Cursor, PlainPool, plain_class, plain_constructor_code, plain_identifier, plain_name,
    plain_object_constructor,
};

fn line_numbers(
    cursor: &mut Cursor<'_>,
    cp: &[PlainPool<'_>],
    code_length: usize,
) -> Result<bool, String> {
    match cursor.read_u16()? {
        0 => Ok(true),
        1 => {
            if plain_name(cp, cursor.read_u16()?) != Some("LineNumberTable") {
                return Ok(false);
            }
            let size = cursor.read_u32()?;
            let count = cursor.read_u16()?;
            if count > 16 || size != 2 + u32::from(count) * 4 {
                return Ok(false);
            }
            for _ in 0..count {
                if usize::from(cursor.read_u16()?) >= code_length || cursor.read_u16()? == 0 {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn constant_code(
    data: &[u8],
    cp: &[PlainPool<'_>],
    result: &str,
    is_static: bool,
) -> Result<bool, String> {
    let mut cursor = Cursor::new(data);
    let stack = cursor.read_u16()?;
    if cursor.read_u16()? != u16::from(!is_static) {
        return Ok(false);
    }
    let size = cursor.read_u32()? as usize;
    let code = cursor.read_bytes(size)?;
    let correct = match (result, code) {
        ("V", [0xb1]) => stack == 0,
        ("B" | "C" | "I" | "S" | "Z", [0x03 | 0x04, 0xac]) => stack == 1,
        ("J", [0x09, 0xad]) => stack == 2,
        ("F", [0x0b, 0xae]) => stack == 1,
        ("D", [0x0e, 0xaf]) => stack == 2,
        ("Ljava/lang/Object;" | "Ljava/lang/String;", [0x01, 0xb0]) => stack == 1,
        ("Ljava/lang/Object;" | "Ljava/lang/String;", [0x12, index, 0xb0]) => {
            stack == 1 && matches!(cp.get(usize::from(*index)), Some(PlainPool::String(_)))
        }
        ("Ljava/lang/Object;" | "Ljava/lang/String;", [0x13, hi, lo, 0xb0]) => {
            stack == 1
                && matches!(
                    cp.get(usize::from(u16::from_be_bytes([*hi, *lo]))),
                    Some(PlainPool::String(_))
                )
        }
        _ => false,
    };
    Ok(correct
        && cursor.read_u16()? == 0
        && line_numbers(&mut cursor, cp, size)?
        && cursor.pos == data.len())
}

/// Returns (class name, method name, static). No inheritance, bridges, generic
/// signatures, checked exceptions, annotations, or arbitrary bytecode occurs.
pub(crate) fn ambiguous_return_class(bytes: &[u8]) -> Option<(String, String, bool)> {
    fn inspect(bytes: &[u8]) -> Result<Option<(String, String, bool)>, String> {
        let mut cursor = Cursor::new(bytes);
        if cursor.read_u32()? != 0xcafebabe
            || cursor.read_u16()? != 0
            || !(52..=65).contains(&cursor.read_u16()?)
        {
            return Ok(None);
        }
        let count = cursor.read_u16()?;
        if !(1..=512).contains(&count) {
            return Ok(None);
        }
        let mut cp = vec![PlainPool::Empty; usize::from(count)];
        for index in 1..usize::from(count) {
            cp[index] = match cursor.read_u8()? {
                1 => {
                    let length = cursor.read_u16()? as usize;
                    let text = cursor.read_bytes(length)?;
                    if text.len() > 1024 || !text.iter().all(|b| (0x20..=0x7e).contains(b)) {
                        return Ok(None);
                    }
                    PlainPool::Utf8(text)
                }
                7 => PlainPool::Class(cursor.read_u16()?),
                8 => PlainPool::String(cursor.read_u16()?),
                10 => PlainPool::Method(cursor.read_u16()?, cursor.read_u16()?),
                12 => PlainPool::NameType(cursor.read_u16()?, cursor.read_u16()?),
                _ => return Ok(None),
            };
        }
        if !matches!(cursor.read_u16()?, 0x20 | 0x21) {
            return Ok(None);
        }
        let Some(owner) = plain_class(&cp, cursor.read_u16()?)
            .filter(|n| plain_identifier(n) && n.len() <= 128 && !["Object", "String"].contains(n))
        else {
            return Ok(None);
        };
        if plain_class(&cp, cursor.read_u16()?) != Some("java/lang/Object")
            || cursor.read_u16()? != 0
            || cursor.read_u16()? != 0
        {
            return Ok(None);
        }
        for (index, entry) in cp.iter().enumerate() {
            match entry {
                PlainPool::Class(i)
                    if !matches!(
                        plain_name(&cp, *i),
                        Some("java/lang/Object" | "java/lang/String")
                    ) && plain_name(&cp, *i) != Some(owner) =>
                {
                    return Ok(None);
                }
                PlainPool::String(i) if plain_name(&cp, *i).is_none() => return Ok(None),
                PlainPool::NameType(n, d)
                    if plain_name(&cp, *n) != Some("<init>")
                        || plain_name(&cp, *d) != Some("()V") =>
                {
                    return Ok(None);
                }
                PlainPool::Method(..) if !plain_object_constructor(&cp, index as u16) => {
                    return Ok(None);
                }
                _ => {}
            }
        }
        let method_count = cursor.read_u16()?;
        if !(2..=3).contains(&method_count) {
            return Ok(None);
        }
        let mut constructor = false;
        let mut methods = Vec::new();
        for _ in 0..method_count {
            let flags = cursor.read_u16()?;
            let Some(name) = plain_name(&cp, cursor.read_u16()?) else {
                return Ok(None);
            };
            let Some(desc) = plain_name(&cp, cursor.read_u16()?) else {
                return Ok(None);
            };
            let attributes = cursor.read_u16()?;
            if name == "<init>" {
                if constructor
                    || !matches!(flags, 0 | 1)
                    || desc != "()V"
                    || attributes != 1
                    || plain_name(&cp, cursor.read_u16()?) != Some("Code")
                {
                    return Ok(None);
                }
                constructor = true;
                let length = cursor.read_u32()? as usize;
                if !plain_constructor_code(cursor.read_bytes(length)?, &cp)? {
                    return Ok(None);
                }
            } else {
                if !plain_identifier(name)
                    || name.len() > 128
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
                    .contains(&name)
                    || !matches!(flags, 0 | 1 | 8 | 9 | 0x100 | 0x101 | 0x108 | 0x109)
                {
                    return Ok(None);
                }
                let Some(result) = desc.strip_prefix("()") else {
                    return Ok(None);
                };
                if !matches!(
                    result,
                    "V" | "B"
                        | "C"
                        | "D"
                        | "F"
                        | "I"
                        | "J"
                        | "S"
                        | "Z"
                        | "Ljava/lang/Object;"
                        | "Ljava/lang/String;"
                ) {
                    return Ok(None);
                }
                if flags & 0x100 != 0 {
                    if attributes != 0 {
                        return Ok(None);
                    }
                } else {
                    if attributes != 1 || plain_name(&cp, cursor.read_u16()?) != Some("Code") {
                        return Ok(None);
                    }
                    let length = cursor.read_u32()? as usize;
                    if !constant_code(cursor.read_bytes(length)?, &cp, result, flags & 8 != 0)? {
                        return Ok(None);
                    }
                }
                methods.push((name, desc, flags & !0x100));
            }
        }
        if methods.len() != 2
            || methods[0].0 != methods[1].0
            || methods[0].1 == methods[1].1
            || methods[0].2 != methods[1].2
        {
            return Ok(None);
        }
        match cursor.read_u16()? {
            0 => {}
            1 => {
                if plain_name(&cp, cursor.read_u16()?) != Some("SourceFile")
                    || cursor.read_u32()? != 2
                    || plain_name(&cp, cursor.read_u16()?).is_none()
                {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
        if cursor.pos != bytes.len() {
            return Ok(None);
        }
        Ok(Some((
            owner.to_owned(),
            methods[0].0.to_owned(),
            methods[0].2 & 8 != 0,
        )))
    }
    inspect(bytes).ok().flatten()
}
