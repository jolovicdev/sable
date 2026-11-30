//! Installer string templates.
//!
//! Variables are substituted into structured values (paths, argument lists),
//! never into shell command lines, so user input cannot inject commands.

use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Var {
    GameDir,
    Cache,
    Home,
    Disc,
    Resolution,
    ResolutionWidth,
    ResolutionHeight,
    Input(String),
    File(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Part {
    Text(String),
    Var(Var),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Template(pub Vec<Part>);

pub struct Scope<'a> {
    pub files: &'a [String],
    pub inputs: &'a [String],
}

impl Template {
    pub fn literal(text: impl Into<String>) -> Self {
        Self(vec![Part::Text(text.into())])
    }

    pub fn game_dir() -> Self {
        Self(vec![Part::Var(Var::GameDir)])
    }

    /// Parses `$NAME` and `${NAME}` references. A bare value equal to a file id
    /// also refers to that file, as in Lutris scripts.
    pub fn parse(text: &str, scope: &Scope<'_>) -> Result<Self, String> {
        if scope.files.iter().any(|f| f == text) {
            return Ok(Self(vec![Part::Var(Var::File(text.into()))]));
        }
        let (mut parts, mut lit) = (Vec::new(), String::new());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '$' {
                lit.push(c);
                continue;
            }
            let braced = chars.next_if_eq(&'{').is_some();
            let mut name = String::new();
            while let Some(&n) = chars.peek() {
                if (braced && n == '}')
                    || (!braced && !(n.is_ascii_alphanumeric() || matches!(n, '_' | '-')))
                {
                    break;
                }
                name.push(n);
                chars.next();
            }
            if braced && chars.next().is_none() {
                return Err(format!("unterminated ${{ in {text:?}"));
            }
            if name.is_empty() {
                lit.push('$');
                continue;
            }
            let var = match name.as_str() {
                "GAMEDIR" => Var::GameDir,
                "CACHE" => Var::Cache,
                "HOME" => Var::Home,
                "DISC" => Var::Disc,
                "RESOLUTION" => Var::Resolution,
                "RESOLUTION_WIDTH" => Var::ResolutionWidth,
                "RESOLUTION_HEIGHT" => Var::ResolutionHeight,
                other => {
                    if let Some(id) = other.strip_prefix("INPUT_") {
                        let known = scope.inputs.iter().find(|i| i.eq_ignore_ascii_case(id));
                        Var::Input(
                            known
                                .ok_or_else(|| {
                                    format!("${other} refers to an undefined input menu")
                                })?
                                .clone(),
                        )
                    } else if let Some(file) = scope.files.iter().find(|f| *f == other) {
                        Var::File(file.clone())
                    } else {
                        return Err(format!("unknown variable ${other}"));
                    }
                }
            };
            if !lit.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut lit)));
            }
            parts.push(Part::Var(var));
        }
        if !lit.is_empty() || parts.is_empty() {
            parts.push(Part::Text(lit));
        }
        Ok(Self(parts))
    }

    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|p| match p {
            Part::Var(Var::File(f)) => Some(f.as_str()),
            _ => None,
        })
    }

    pub fn render(&self, vars: &Vars) -> Result<String, String> {
        let mut out = String::new();
        for part in &self.0 {
            match part {
                Part::Text(t) => out.push_str(t),
                Part::Var(var) => out.push_str(&vars.get(var)?),
            }
        }
        Ok(out)
    }

    pub fn render_path(&self, vars: &Vars) -> Result<Utf8PathBuf, String> {
        self.render(vars).map(Utf8PathBuf::from)
    }
}

pub fn validate_json(value: &serde_json::Value, scope: &Scope<'_>) -> Result<(), String> {
    use serde_json::Value as J;
    match value {
        J::String(s) => Template::parse(s, scope).map(drop),
        J::Array(items) => items.iter().try_for_each(|v| validate_json(v, scope)),
        J::Object(map) => map.values().try_for_each(|v| validate_json(v, scope)),
        _ => Ok(()),
    }
}

pub fn render_json(
    value: &serde_json::Value,
    scope: &Scope<'_>,
    vars: &Vars,
) -> Result<serde_json::Value, String> {
    use serde_json::Value as J;
    Ok(match value {
        J::String(s) => J::String(Template::parse(s, scope)?.render(vars)?),
        J::Array(items) => J::Array(
            items
                .iter()
                .map(|v| render_json(v, scope, vars))
                .collect::<Result<_, _>>()?,
        ),
        J::Object(map) => J::Object(
            map.iter()
                .map(|(k, v)| render_json(v, scope, vars).map(|v| (k.clone(), v)))
                .collect::<Result<_, _>>()?,
        ),
        other => other.clone(),
    })
}

#[derive(Clone, Debug, Default)]
pub struct Vars {
    pub game_dir: Utf8PathBuf,
    pub cache: Utf8PathBuf,
    pub home: Utf8PathBuf,
    pub disc: Option<Utf8PathBuf>,
    pub resolution: (u32, u32),
    pub inputs: BTreeMap<String, String>,
    pub files: BTreeMap<String, Utf8PathBuf>,
}

impl Vars {
    fn get(&self, var: &Var) -> Result<String, String> {
        Ok(match var {
            Var::GameDir => self.game_dir.to_string(),
            Var::Cache => self.cache.to_string(),
            Var::Home => self.home.to_string(),
            Var::Disc => self
                .disc
                .as_ref()
                .ok_or("$DISC used before a disc was provided")?
                .to_string(),
            Var::Resolution => format!("{}x{}", self.resolution.0, self.resolution.1),
            Var::ResolutionWidth => self.resolution.0.to_string(),
            Var::ResolutionHeight => self.resolution.1.to_string(),
            Var::Input(id) => self
                .inputs
                .get(id)
                .cloned()
                .ok_or_else(|| format!("input {id} has not been answered"))?,
            Var::File(id) => self
                .files
                .get(id)
                .ok_or_else(|| format!("file {id} is not available yet"))?
                .to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_renders_variables() {
        let (files, inputs) = (vec!["setup".to_string()], vec!["lang".to_string()]);
        let scope = Scope {
            files: &files,
            inputs: &inputs,
        };
        let t = Template::parse("$GAMEDIR/${RESOLUTION}/x-$INPUT_LANG.cfg", &scope).unwrap();
        let mut vars = Vars {
            game_dir: "/g".into(),
            resolution: (1920, 1080),
            ..Vars::default()
        };
        vars.inputs.insert("lang".into(), "en; rm -rf /".into());
        assert_eq!(t.render(&vars).unwrap(), "/g/1920x1080/x-en; rm -rf /.cfg");
        let bare = Template::parse("setup", &scope).unwrap();
        assert_eq!(bare.files().collect::<Vec<_>>(), ["setup"]);
        assert_eq!(
            Template::parse("price: 5$", &scope)
                .unwrap()
                .render(&vars)
                .unwrap(),
            "price: 5$"
        );
        assert!(Template::parse("$INPUT_NOPE", &scope).is_err());
        assert!(Template::parse("$BOGUS/x", &scope).is_err());
    }
}
