//! Valve KeyValues: the text format (`.vdf`, `.acf`) and the binary format (`shortcuts.vdf`).

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kv {
    Str(String),
    Map(Vec<(String, Kv)>),
}

impl Kv {
    pub fn get(&self, key: &str) -> Option<&Kv> {
        self.entries()
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Kv::Str(s) => Some(s),
            Kv::Map(_) => None,
        }
    }

    pub fn entries(&self) -> &[(String, Kv)] {
        match self {
            Kv::Map(entries) => entries,
            Kv::Str(_) => &[],
        }
    }

    pub fn path(&self, keys: &[&str]) -> Option<&Kv> {
        keys.iter().try_fold(self, |node, key| node.get(key))
    }
}

/// Parses text KeyValues. Returns the root as a map of its top-level entries.
pub fn parse_text(text: &str) -> Result<Kv, String> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '/' {
            chars.next();
            if chars.next_if_eq(&'/').is_some() {
                chars.by_ref().take_while(|&c| c != '\n').for_each(drop);
            }
        } else if matches!(c, '{' | '}') {
            tokens.push(c.to_string());
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut s = String::from("\"");
            loop {
                match chars.next() {
                    Some('\\') => s.push(match chars.next() {
                        Some('n') => '\n',
                        Some('t') => '\t',
                        Some(other) => other,
                        None => return Err("unterminated escape".into()),
                    }),
                    Some('"') => break,
                    Some(c) => s.push(c),
                    None => return Err("unterminated string".into()),
                }
            }
            tokens.push(s);
        } else {
            let mut s = String::from("\"");
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || matches!(c, '{' | '}' | '"') {
                    break;
                }
                s.push(c);
                chars.next();
            }
            tokens.push(s);
        }
    }
    Ok(Kv::Map(parse_entries(&tokens, &mut 0, true)?))
}

fn parse_entries(
    tokens: &[String],
    pos: &mut usize,
    top: bool,
) -> Result<Vec<(String, Kv)>, String> {
    let mut entries = Vec::new();
    while let Some(tok) = tokens.get(*pos) {
        if tok == "}" {
            if top {
                return Err("unexpected '}'".into());
            }
            *pos += 1;
            return Ok(entries);
        }
        let key = tok.strip_prefix('"').ok_or("expected a key")?.to_string();
        let val = tokens.get(*pos + 1).ok_or("missing value")?;
        *pos += 2;
        let kv = if val == "{" {
            Kv::Map(parse_entries(tokens, pos, false)?)
        } else if let Some(s) = val.strip_prefix('"') {
            Kv::Str(s.into())
        } else {
            return Err(format!("unexpected token {val:?}"));
        };
        entries.push((key, kv));
    }
    if top {
        Ok(entries)
    } else {
        Err("unterminated block".into())
    }
}

/// A node of the binary KeyValues format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bin {
    Map(Vec<(String, Bin)>),
    Str(String),
    Int(u32),
    Float(u32),
    Ptr(u32),
    WStr(String),
    Color(u32),
    U64(u64),
    I64(i64),
}

impl Bin {
    pub fn get(&self, key: &str) -> Option<&Bin> {
        match self {
            Bin::Map(entries) => entries
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }
}

fn read_cstr(data: &[u8], pos: &mut usize) -> Result<String, String> {
    let end = data[*pos..]
        .iter()
        .position(|&b| b == 0)
        .ok_or("unterminated string")?
        + *pos;
    let s = String::from_utf8_lossy(&data[*pos..end]).into_owned();
    *pos = end + 1;
    Ok(s)
}

fn read_u32(data: &[u8], pos: &mut usize) -> Result<u32, String> {
    let end = pos.checked_add(4).ok_or("integer offset overflow")?;
    let b: [u8; 4] = data
        .get(*pos..end)
        .and_then(|s| s.try_into().ok())
        .ok_or("truncated integer")?;
    *pos = end;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let end = pos.checked_add(8).ok_or("u64 offset overflow")?;
    let b: [u8; 8] = data
        .get(*pos..end)
        .and_then(|s| s.try_into().ok())
        .ok_or("truncated u64")?;
    *pos = end;
    Ok(u64::from_le_bytes(b))
}

fn read_i64(data: &[u8], pos: &mut usize) -> Result<i64, String> {
    let end = pos.checked_add(8).ok_or("i64 offset overflow")?;
    let b: [u8; 8] = data
        .get(*pos..end)
        .and_then(|s| s.try_into().ok())
        .ok_or("truncated i64")?;
    *pos = end;
    Ok(i64::from_le_bytes(b))
}

fn read_wstr(data: &[u8], pos: &mut usize) -> Result<String, String> {
    let mut units = Vec::new();
    loop {
        let end = pos.checked_add(2).ok_or("wide string offset overflow")?;
        let b: [u8; 2] = data
            .get(*pos..end)
            .and_then(|s| s.try_into().ok())
            .ok_or("unterminated wide string")?;
        *pos = end;
        let unit = u16::from_le_bytes(b);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    Ok(String::from_utf16_lossy(&units))
}

const MAX_DEPTH: usize = 64;

fn read_map(data: &[u8], pos: &mut usize, depth: usize) -> Result<Vec<(String, Bin)>, String> {
    if depth >= MAX_DEPTH {
        return Err("binary vdf nesting exceeds maximum depth".into());
    }
    let mut entries = Vec::new();
    loop {
        let kind = *data.get(*pos).ok_or("truncated binary vdf")?;
        *pos += 1;
        if kind == 0x08 || kind == 0x0B {
            return Ok(entries);
        }
        let key = read_cstr(data, pos)?;
        let val = match kind {
            0x00 => Bin::Map(read_map(data, pos, depth + 1)?),
            0x01 => Bin::Str(read_cstr(data, pos)?),
            0x02 => Bin::Int(read_u32(data, pos)?),
            0x03 => Bin::Float(read_u32(data, pos)?),
            0x04 => Bin::Ptr(read_u32(data, pos)?),
            0x05 => Bin::WStr(read_wstr(data, pos)?),
            0x06 => Bin::Color(read_u32(data, pos)?),
            0x07 => Bin::U64(read_u64(data, pos)?),
            0x0A => Bin::I64(read_i64(data, pos)?),
            other => return Err(format!("unsupported binary vdf type {other:#x}")),
        };
        entries.push((key, val));
    }
}

pub fn parse_binary(data: &[u8]) -> Result<Bin, String> {
    Ok(Bin::Map(read_map(data, &mut 0, 0)?))
}

fn write_map(out: &mut Vec<u8>, entries: &[(String, Bin)]) {
    for (key, value) in entries {
        out.push(match value {
            Bin::Map(_) => 0x00,
            Bin::Str(_) => 0x01,
            Bin::Int(_) => 0x02,
            Bin::Float(_) => 0x03,
            Bin::Ptr(_) => 0x04,
            Bin::WStr(_) => 0x05,
            Bin::Color(_) => 0x06,
            Bin::U64(_) => 0x07,
            Bin::I64(_) => 0x0A,
        });
        out.extend_from_slice(key.as_bytes());
        out.push(0);
        match value {
            Bin::Map(children) => write_map(out, children),
            Bin::Str(s) => {
                out.extend_from_slice(s.as_bytes());
                out.push(0);
            }
            Bin::Int(v) | Bin::Float(v) | Bin::Ptr(v) | Bin::Color(v) => {
                out.extend_from_slice(&v.to_le_bytes());
            }
            Bin::WStr(s) => {
                for unit in s.encode_utf16() {
                    out.extend_from_slice(&unit.to_le_bytes());
                }
                out.extend_from_slice(&0u16.to_le_bytes());
            }
            Bin::U64(v) => out.extend_from_slice(&v.to_le_bytes()),
            Bin::I64(v) => out.extend_from_slice(&v.to_le_bytes()),
        }
    }
    out.push(0x08);
}

pub fn write_binary(root: &Bin) -> Vec<u8> {
    let mut out = Vec::new();
    if let Bin::Map(entries) = root {
        write_map(&mut out, entries);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_vdf_with_comments_and_escapes() {
        let kv = parse_text("\"AppState\"\n{\n\t\"appid\"\t\t\"292030\" // comment\n\t\"name\" \"The \\\"Witcher\\\" 3\"\n\t\"UserConfig\" { \"language\" \"english\" }\n}\n").unwrap();
        let app = kv.get("appstate").unwrap();
        assert_eq!(app.str("appid"), Some("292030"));
        assert_eq!(app.str("name"), Some("The \"Witcher\" 3"));
        assert_eq!(
            app.path(&["UserConfig", "language"]),
            Some(&Kv::Str("english".into()))
        );
        assert!(parse_text("\"a\" {").is_err());
    }

    #[test]
    fn binary_vdf_round_trips() {
        let root = Bin::Map(vec![(
            "shortcuts".into(),
            Bin::Map(vec![(
                "0".into(),
                Bin::Map(vec![
                    ("appid".into(), Bin::Int(0x8abc_def0)),
                    ("AppName".into(), Bin::Str("Sekiro".into())),
                    ("score".into(), Bin::Float(0x3f80_0000)),
                    ("ptr".into(), Bin::Ptr(0x1234_5678)),
                    ("wide".into(), Bin::WStr("Sekiro™".into())),
                    ("color".into(), Bin::Color(0xff11_2233)),
                    ("steamid".into(), Bin::U64(76_561_198_000_000_000)),
                    ("delta".into(), Bin::I64(-42)),
                    ("tags".into(), Bin::Map(vec![])),
                ]),
            )]),
        )]);
        let bytes = write_binary(&root);
        assert_eq!((bytes[0], bytes.last()), (0x00, Some(&0x08)));
        assert_eq!(parse_binary(&bytes).unwrap(), root);
    }
}
