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

fn read_map(data: &[u8], pos: &mut usize) -> Result<Vec<(String, Bin)>, String> {
    let mut entries = Vec::new();
    loop {
        let kind = *data.get(*pos).ok_or("truncated binary vdf")?;
        *pos += 1;
        if kind == 0x08 {
            return Ok(entries);
        }
        let key = read_cstr(data, pos)?;
        let val = match kind {
            0x00 => Bin::Map(read_map(data, pos)?),
            0x01 => Bin::Str(read_cstr(data, pos)?),
            0x02 => {
                let b: [u8; 4] = data
                    .get(*pos..*pos + 4)
                    .and_then(|s| s.try_into().ok())
                    .ok_or("truncated integer")?;
                *pos += 4;
                Bin::Int(u32::from_le_bytes(b))
            }
            other => return Err(format!("unsupported binary vdf type {other:#x}")),
        };
        entries.push((key, val));
    }
}

pub fn parse_binary(data: &[u8]) -> Result<Bin, String> {
    Ok(Bin::Map(read_map(data, &mut 0)?))
}

fn write_map(out: &mut Vec<u8>, entries: &[(String, Bin)]) {
    for (key, value) in entries {
        out.push(match value {
            Bin::Map(_) => 0x00,
            Bin::Str(_) => 0x01,
            Bin::Int(_) => 0x02,
        });
        out.extend_from_slice(key.as_bytes());
        out.push(0);
        match value {
            Bin::Map(children) => write_map(out, children),
            Bin::Str(s) => {
                out.extend_from_slice(s.as_bytes());
                out.push(0);
            }
            Bin::Int(v) => out.extend_from_slice(&v.to_le_bytes()),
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
                    ("tags".into(), Bin::Map(vec![])),
                ]),
            )]),
        )]);
        let bytes = write_binary(&root);
        assert_eq!((bytes[0], bytes.last()), (0x00, Some(&0x08)));
        assert_eq!(parse_binary(&bytes).unwrap(), root);
    }
}
