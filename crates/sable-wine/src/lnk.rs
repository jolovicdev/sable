//! Windows shell links (`.lnk`) per [MS-SHLLINK].

const HEADER_SIZE: usize = 0x4C;

/// What a shortcut starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shortcut {
    pub target: Option<String>,
    pub arguments: Option<String>,
    pub working_dir: Option<String>,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn u16(&self, at: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.0.get(at..at + 2)?.try_into().ok()?))
    }

    fn u32(&self, at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.0.get(at..at + 4)?.try_into().ok()?))
    }

    fn ansi(&self, at: usize) -> Option<String> {
        let rest = self.0.get(at..)?;
        let end = rest.iter().position(|&b| b == 0)?;
        Some(rest[..end].iter().map(|&b| char::from(b)).collect())
    }

    fn wide(&self, at: usize) -> Option<String> {
        let mut units = Vec::new();
        for &c in self.0.get(at..)?.as_chunks::<2>().0 {
            let u = u16::from_le_bytes(c);
            if u == 0 {
                return String::from_utf16(&units).ok();
            }
            units.push(u);
        }
        None
    }
}

/// Reads the target, arguments and working directory of a shell link.
pub fn parse(data: &[u8]) -> Option<Shortcut> {
    let r = Reader(data);
    if r.u32(0)? as usize != HEADER_SIZE {
        return None;
    }
    let flags = r.u32(0x14)?;
    let mut pos = HEADER_SIZE;
    if flags & 0x01 != 0 {
        pos += 2 + r.u16(pos)? as usize;
    }
    let mut shortcut = Shortcut::default();
    if flags & 0x02 != 0 {
        let (info, size, hdr, iflags) = (
            pos,
            r.u32(pos)? as usize,
            r.u32(pos + 4)? as usize,
            r.u32(pos + 8)?,
        );
        if iflags & 0x01 != 0 {
            let link_str = |uni: usize, ansi: usize| -> Option<String> {
                (hdr >= 0x24)
                    .then(|| {
                        r.u32(info + uni)
                            .filter(|&o| o != 0)
                            .and_then(|o| r.wide(info + o as usize))
                    })
                    .flatten()
                    .or_else(|| r.ansi(info + r.u32(info + ansi)? as usize))
            };
            let suffix = link_str(0x20, 0x18).unwrap_or_default();
            shortcut.target = link_str(0x1C, 0x10).map(|b| match suffix.is_empty() {
                true => b,
                false if b.ends_with('\\') => format!("{b}{suffix}"),
                false => format!("{b}\\{suffix}"),
            });
        }
        pos = info + size;
    }

    let unicode = flags & 0x80 != 0;
    let mut string = |flag: u32| -> Option<Option<String>> {
        if flags & flag == 0 {
            return Some(None);
        }
        let n = r.u16(pos)? as usize;
        pos += 2;
        let text = if unicode {
            let bytes = data.get(pos..pos + n * 2)?;
            pos += n * 2;
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            String::from_utf16(&units).ok()?
        } else {
            let bytes = data.get(pos..pos + n)?;
            pos += n;
            bytes.iter().map(|&b| char::from(b)).collect()
        };
        // Wine counts the terminating NUL as part of the string.
        Some(Some(text.trim_end_matches('\0').into()))
    };
    let _name = string(0x04)?;
    let relative = string(0x08)?;
    shortcut.working_dir = string(0x10)?;
    shortcut.arguments = string(0x20)?.filter(|a| !a.trim().is_empty());
    if shortcut.target.is_none() {
        shortcut.target = relative;
    }
    Some(shortcut)
}
