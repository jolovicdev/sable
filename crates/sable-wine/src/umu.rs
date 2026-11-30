//! umu game id resolution from the umu-database CSV.

use std::collections::HashMap;

use camino::Utf8Path;
use sable_core::SableError;

pub const DATABASE_URL: &str =
    "https://raw.githubusercontent.com/Open-Wine-Components/umu-database/main/umu-database.csv";
pub const DEFAULT_ID: &str = "umu-default";

/// `(store, codename)` to umu id, both keys lowercased.
#[derive(Debug, Default, Clone)]
pub struct UmuDatabase {
    entries: HashMap<(String, String), String>,
}

fn split_csv(line: &str) -> Vec<String> {
    let (mut fields, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => fields.push(std::mem::take(&mut field)),
            (c, _) => field.push(c),
        }
    }
    fields.push(field);
    fields
}

impl UmuDatabase {
    pub fn parse(csv: &str) -> Self {
        let mut lines = csv.lines();
        let header = lines.next().map(split_csv).unwrap_or_default();
        let col = |name: &str| {
            header
                .iter()
                .position(|h| h.trim().eq_ignore_ascii_case(name))
        };
        let (Some(store), Some(code), Some(id)) = (col("STORE"), col("CODENAME"), col("UMU_ID"))
        else {
            return Self::default();
        };
        let entries = lines
            .filter_map(|line| {
                let f = split_csv(line);
                let get = |i: usize| f.get(i).map_or("", |s| s.trim());
                let (s, c, u) = (get(store), get(code), get(id));
                (!u.is_empty() && !c.is_empty())
                    .then(|| ((s.to_ascii_lowercase(), c.to_ascii_lowercase()), u.into()))
            })
            .collect();
        Self { entries }
    }

    pub fn load(path: &Utf8Path) -> Result<Self, SableError> {
        Ok(Self::parse(&std::fs::read_to_string(path)?))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The umu id for a store title. Steam titles without an entry use `umu-<appid>`.
    pub fn lookup(&self, store: &str, external_id: &str) -> String {
        let key = (store.to_ascii_lowercase(), external_id.to_ascii_lowercase());
        if let Some(id) = self.entries.get(&key) {
            return id.clone();
        }
        if store.eq_ignore_ascii_case("steam") && external_id.chars().all(|c| c.is_ascii_digit()) {
            return format!("umu-{external_id}");
        }
        DEFAULT_ID.into()
    }
}

/// Downloads the database to `dest` unless a copy younger than `max_age` exists.
pub async fn refresh(
    client: &reqwest::Client,
    url: &str,
    dest: &Utf8Path,
    max_age: std::time::Duration,
) -> Result<(), SableError> {
    let fresh = std::fs::metadata(dest)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < max_age);
    if fresh {
        return Ok(());
    }
    let resp = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(SableError::network)?;
    let body = resp.text().await.map_err(SableError::network)?;
    if UmuDatabase::parse(&body).is_empty() {
        return Err(SableError::network(
            "umu database download was empty or malformed",
        ));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = camino::Utf8PathBuf::from(format!("{dest}.tmp"));
    std::fs::write(&tmp, body)?;
    std::fs::rename(tmp, dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "TITLE,STORE,CODENAME,UMU_ID,COMMON ACRONYM (Optional),NOTE (Optional)\n\
        \"Grand Theft Auto V\",egs,9d2d0eb64d5c44529cece33fe2a46482,umu-271590,GTA V,\n\
        \"Disco Elysium, Final Cut\",gog,1771589310,umu-632470,,\"note, with comma\"\n";

    #[test]
    fn looks_up_store_entries_and_falls_back() {
        let db = UmuDatabase::parse(SAMPLE);
        assert_eq!(db.len(), 2);
        assert_eq!(db.lookup("GOG", "1771589310"), "umu-632470");
        assert_eq!(
            db.lookup("egs", "9D2D0EB64D5C44529CECE33FE2A46482"),
            "umu-271590"
        );
        assert_eq!(db.lookup("steam", "1091500"), "umu-1091500");
        assert_eq!(db.lookup("gog", "nope"), "umu-default");
    }

    #[test]
    fn csv_quotes_are_handled() {
        assert_eq!(split_csv(r#"a,"b, c","d ""e""""#), ["a", "b, c", "d \"e\""]);
    }
}
