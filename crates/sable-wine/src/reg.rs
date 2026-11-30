//! Reader and patcher for Wine registry hive files (`user.reg`, `system.reg`, `userdef.reg`).
//!
//! Untouched keys and values are written back byte for byte. Edits must only be
//! made while no `wineserver` is running for the prefix.

use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegError {
    #[error("line {line}: {message}")]
    Parse { line: usize, message: String },
}

fn perr(line: usize, msg: impl Into<String>) -> RegError {
    RegError::Parse {
        line,
        message: msg.into(),
    }
}

/// Typed value data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegData {
    String(String),
    ExpandString(String),
    MultiString(Vec<String>),
    Dword(u32),
    Hex { kind: Option<u32>, bytes: Vec<u8> },
}

impl RegData {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) | Self::ExpandString(s) => Some(s),
            _ => None,
        }
    }

    fn write_to(&self, out: &mut String) {
        match self {
            Self::String(s) => write_quoted(out, s),
            Self::ExpandString(s) => {
                out.push_str("str(2):");
                write_quoted(out, s);
            }
            Self::MultiString(items) => {
                out.push_str("str(7):\"");
                for s in items {
                    write_escaped(out, s);
                    out.push_str("\\0");
                }
                out.push('"');
            }
            Self::Dword(v) => _ = write!(out, "dword:{v:08x}"),
            Self::Hex { kind, bytes } => {
                _ = match kind {
                    None => out.write_str("hex:"),
                    Some(k) => write!(out, "hex({k:x}):"),
                };
                for (i, b) in bytes.iter().enumerate() {
                    _ = write!(out, "{}{b:02x}", if i > 0 { "," } else { "" });
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Value(Option<String>, RegData, String),
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    path: String,
    header: String,
    entries: Vec<Entry>,
}

/// A parsed hive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegFile {
    preamble: Vec<String>,
    keys: Vec<Key>,
    trailing_newline: bool,
}

fn names_eq(a: Option<&str>, b: Option<&str>) -> bool {
    a.zip(b).map_or(a.is_none() && b.is_none(), |(a, b)| {
        a.eq_ignore_ascii_case(b)
    })
}

fn is_blank(e: &Entry) -> bool {
    matches!(e, Entry::Other(l) if l.is_empty())
}

fn write_escaped(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => _ = write!(out, "\\x{:04x}", c as u32),
            c => out.push(c),
        }
    }
}

fn write_quoted(out: &mut String, s: &str) {
    out.push('"');
    write_escaped(out, s);
    out.push('"');
}

fn format_value(name: Option<&str>, data: &RegData) -> String {
    let mut out = String::new();
    match name {
        None => out.push('@'),
        Some(n) => write_quoted(&mut out, n),
    }
    out.push('=');
    data.write_to(&mut out);
    out
}

fn parse_quoted(s: &str) -> Option<(String, &str)> {
    let mut rest = s.strip_prefix('"')?;
    let mut out = String::new();
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c == '"' {
            return Some((out, rest));
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let e = rest.chars().next()?;
        rest = &rest[e.len_utf8()..];
        out.push(match e {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '0' => '\0',
            'x' => {
                let n = rest
                    .bytes()
                    .take(4)
                    .take_while(u8::is_ascii_hexdigit)
                    .count();
                let code = u32::from_str_radix(&rest[..n], 16).unwrap_or(0);
                rest = &rest[n..];
                char::from_u32(code).unwrap_or('\u{fffd}')
            }
            other => other,
        });
    }
    None
}

fn parse_data(s: &str, ln: usize) -> Result<RegData, RegError> {
    let err = |m: &str| perr(ln, m);
    if s.starts_with('"') {
        return Ok(RegData::String(
            parse_quoted(s).ok_or_else(|| err("unterminated string"))?.0,
        ));
    }
    if let Some(r) = s.strip_prefix("dword:") {
        return Ok(RegData::Dword(
            u32::from_str_radix(r.trim(), 16).map_err(|_| err("invalid dword"))?,
        ));
    }
    if let Some(r) = s.strip_prefix("str(") {
        let (kind, r) = r
            .split_once("):")
            .ok_or_else(|| err("invalid str() value"))?;
        let (t, _) = parse_quoted(r).ok_or_else(|| err("unterminated string"))?;
        return Ok(match kind {
            "2" => RegData::ExpandString(t),
            "7" => {
                let parts = t
                    .trim_end_matches('\0')
                    .split('\0')
                    .filter(|_| !t.is_empty());
                RegData::MultiString(parts.map(Into::into).collect())
            }
            _ => RegData::String(t),
        });
    }
    if let Some(r) = s.strip_prefix("hex") {
        let (kind, r) = if let Some(r) = r.strip_prefix(':') {
            (None, r)
        } else {
            let (k, r) = r
                .strip_prefix('(')
                .and_then(|r| r.split_once("):"))
                .ok_or_else(|| err("invalid hex() value"))?;
            (
                Some(u32::from_str_radix(k, 16).map_err(|_| err("invalid hex() type"))?),
                r,
            )
        };
        let mut bytes = Vec::new();
        for p in r.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            bytes.push(
                u8::from_str_radix(p, 16)
                    .map_err(|_| perr(ln, format!("invalid hex byte {p:?}")))?,
            );
        }
        return Ok(RegData::Hex { kind, bytes });
    }
    Err(err("unrecognised value data"))
}

impl RegFile {
    pub fn parse(text: &str) -> Result<Self, RegError> {
        let (mut preamble, mut keys) = (Vec::new(), Vec::<Key>::new());
        let lines: Vec<&str> = text.split('\n').collect();
        let trailing_newline = text.ends_with('\n');
        let count = lines.len() - usize::from(trailing_newline);
        let mut i = 0;
        while i < count {
            let line = lines[i].trim_end_matches('\r');
            let err = |m: &str| perr(i + 1, m);
            if let Some(inner) = line.strip_prefix('[') {
                let end = inner.rfind(']').ok_or_else(|| err("invalid key header"))?;
                let path = inner[..end].replace("\\\\", "\\");
                keys.push(Key {
                    path,
                    header: lines[i].into(),
                    entries: Vec::new(),
                });
            } else if let Some(key) = keys.last_mut()
                && (line.starts_with('"') || line.starts_with('@'))
            {
                let ln = i + 1;
                let (mut raw, mut joined) = (lines[i].to_string(), line.to_string());
                while joined.ends_with('\\') && i + 1 < count {
                    joined.pop();
                    i += 1;
                    raw.push('\n');
                    raw.push_str(lines[i]);
                    joined.push_str(lines[i].trim_end_matches('\r').trim_start());
                }
                let (name, rest) = match joined.strip_prefix('@') {
                    Some(r) => (None, r),
                    None => {
                        let (n, r) = parse_quoted(&joined)
                            .ok_or_else(|| perr(ln, "unterminated value name"))?;
                        (Some(n), r)
                    }
                };
                let rest = rest
                    .strip_prefix('=')
                    .ok_or_else(|| perr(ln, "expected '=' after value name"))?;
                key.entries
                    .push(Entry::Value(name, parse_data(rest, ln)?, raw));
            } else if let Some(key) = keys.last_mut() {
                key.entries.push(Entry::Other(lines[i].into()));
            } else {
                preamble.push(lines[i].into());
            }
            i += 1;
        }
        Ok(Self {
            preamble,
            keys,
            trailing_newline,
        })
    }

    /// Empty hive with the standard Wine header.
    pub fn new(relative_to: &str) -> Self {
        let rel = relative_to.replace('\\', "\\\\");
        let preamble = vec![
            "WINE REGISTRY Version 2".into(),
            format!(";; All keys relative to {rel}"),
            String::new(),
        ];
        Self {
            preamble,
            keys: Vec::new(),
            trailing_newline: true,
        }
    }

    pub fn get(&self, path: &str, name: Option<&str>) -> Option<&RegData> {
        let key = self
            .keys
            .iter()
            .find(|k| k.path.eq_ignore_ascii_case(path))?;
        key.entries.iter().find_map(|e| match e {
            Entry::Value(n, data, _) if names_eq(n.as_deref(), name) => Some(data),
            _ => None,
        })
    }

    /// Sets a value, creating the key when needed.
    pub fn set(&mut self, path: &str, name: Option<&str>, data: RegData, now_unix: i64) {
        let header = format!("[{}] {now_unix}", path.replace('\\', "\\\\"));
        let idx = match self
            .keys
            .iter()
            .position(|k| k.path.eq_ignore_ascii_case(path))
        {
            Some(i) => {
                self.keys[i].header = header;
                i
            }
            None => {
                let ft = (now_unix + 11_644_473_600) * 10_000_000;
                if let Some(last) = self.keys.last_mut() {
                    if !last.entries.last().is_some_and(is_blank) {
                        last.entries.push(Entry::Other(String::new()));
                    }
                } else if self.preamble.last().is_some_and(|l| !l.is_empty()) {
                    self.preamble.push(String::new());
                }
                let entries = vec![Entry::Other(format!("#time={ft:x}"))];
                self.keys.push(Key {
                    path: path.into(),
                    header,
                    entries,
                });
                self.keys.len() - 1
            }
        };
        let entries = &mut self.keys[idx].entries;
        for entry in entries.iter_mut() {
            if let Entry::Value(n, d, raw) = entry
                && names_eq(n.as_deref(), name)
            {
                if *d != data {
                    *raw = format_value(name, &data);
                    *d = data;
                }
                return;
            }
        }
        let at = entries
            .iter()
            .rposition(|e| !is_blank(e))
            .map_or(0, |p| p + 1);
        let raw = format_value(name, &data);
        entries.insert(at, Entry::Value(name.map(Into::into), data, raw));
    }

    /// Removes a value. Returns whether it existed.
    pub fn delete(&mut self, path: &str, name: Option<&str>) -> bool {
        let Some(key) = self
            .keys
            .iter_mut()
            .find(|k| k.path.eq_ignore_ascii_case(path))
        else {
            return false;
        };
        let before = key.entries.len();
        key.entries
            .retain(|e| !matches!(e, Entry::Value(n, _, _) if names_eq(n.as_deref(), name)));
        before != key.entries.len()
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for line in &self.preamble {
            out.push_str(line);
            out.push('\n');
        }
        for key in &self.keys {
            out.push_str(&key.header);
            out.push('\n');
            for entry in &key.entries {
                let (Entry::Other(l) | Entry::Value(_, _, l)) = entry;
                out.push_str(l);
                out.push('\n');
            }
        }
        if !self.trailing_newline {
            out.pop();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_round_trip() {
        let s = "C:\\Program Files\\\"x\"\n\ttab";
        let mut quoted = String::new();
        write_quoted(&mut quoted, s);
        assert_eq!(parse_quoted(&quoted).unwrap(), (s.into(), ""));
        assert_eq!(parse_quoted("\"a\\x00e9b\"").unwrap().0, "a\u{e9}b");
    }

    #[test]
    fn data_formats_parse() {
        assert_eq!(parse_data("dword:0000002a", 1).unwrap(), RegData::Dword(42));
        let hex = RegData::Hex {
            kind: Some(0xb),
            bytes: vec![1, 0, 0, 0, 0, 0, 0, 0],
        };
        assert_eq!(
            parse_data("hex(b):01,00,00,00,00,00,00,00", 1).unwrap(),
            hex
        );
        let multi = RegData::MultiString(vec!["a".into(), "b".into()]);
        assert_eq!(parse_data("str(7):\"a\\0b\\0\"", 1).unwrap(), multi);
        assert!(parse_data("bogus", 3).is_err());
    }
}
