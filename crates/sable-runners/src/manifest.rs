//! Declarative emulator runners.
//!
//! Each manifest names the emulator, how to find it on the host, the options it
//! exposes, and an ordered argument template. Building a command from a
//! manifest is a pure function of the manifest, the ROM path and the option values.

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::SableError;
use serde::Deserialize;

macro_rules! builtins {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../../assets/runners/", $name, ".toml")))),*]
    };
}

/// Manifests shipped with Sable, embedded at build time.
pub const BUILTIN: &[(&str, &str)] = builtins![
    "azahar",
    "cemu",
    "dolphin",
    "dosbox-staging",
    "duckstation",
    "gzdoom",
    "mame",
    "pcsx2",
    "retroarch",
    "rpcs3",
    "ryujinx",
    "scummvm",
    "shadps4",
    "vita3k",
    "xemu",
];

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Discovery {
    #[serde(default)]
    pub binaries: Vec<String>,
    pub flatpak: Option<String>,
    #[serde(default)]
    pub appimage: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OptionKind {
    Bool,
    String,
    Path,
    Int,
    Choice,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OptionSpec {
    pub key: String,
    pub label: String,
    pub kind: OptionKind,
    pub default: Option<toml::Value>,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub option: String,
    /// Applies when the option equals this value.
    pub equals: Option<toml::Value>,
    /// Applies when the option has (`true`) or lacks (`false`) a value.
    pub set: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ArgSpec {
    pub value: Vec<String>,
    pub when: Option<Condition>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EmulatorManifest {
    pub id: String,
    pub display_name: String,
    pub platforms: Vec<String>,
    pub rom_extensions: Vec<String>,
    #[serde(default)]
    pub discovery: Discovery,
    #[serde(default)]
    pub options: Vec<OptionSpec>,
    pub args: Vec<ArgSpec>,
}

/// How an emulator was found on the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installation {
    Binary(Utf8PathBuf),
    Flatpak(String),
    AppImage(Utf8PathBuf),
}

impl Installation {
    /// Program and leading arguments that start the emulator.
    pub fn command(&self) -> (String, Vec<String>) {
        match self {
            Self::Binary(path) | Self::AppImage(path) => (path.to_string(), Vec::new()),
            Self::Flatpak(id) => (
                "flatpak".into(),
                vec!["run".into(), "--filesystem=host".into(), id.clone()],
            ),
        }
    }
}

fn json_from_toml(value: &toml::Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

fn value_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl EmulatorManifest {
    pub fn parse(text: &str) -> Result<Self, SableError> {
        let manifest: Self =
            toml::from_str(text).map_err(|e| SableError::invalid(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<(), SableError> {
        let bad = |msg: String| Err(SableError::invalid(format!("runner {}: {msg}", self.id)));
        if self.id.is_empty() || self.args.is_empty() {
            return bad("id and args are required".into());
        }
        for opt in &self.options {
            if opt.kind == OptionKind::Choice && opt.choices.is_empty() {
                return bad(format!("choice option {} has no choices", opt.key));
            }
        }
        let known = |key: &str| self.options.iter().any(|o| o.key == key);
        for arg in &self.args {
            if let Some(cond) = &arg.when {
                if !known(&cond.option) {
                    return bad(format!(
                        "condition refers to unknown option {}",
                        cond.option
                    ));
                }
                if cond.equals.is_some() == cond.set.is_some() {
                    return bad("conditions need exactly one of equals or set".into());
                }
            }
            for token in &arg.value {
                let mut rest = token.as_str();
                while let Some(start) = rest.find('{') {
                    let Some(end) = rest[start..].find('}') else {
                        return bad(format!("unclosed placeholder in {token:?}"));
                    };
                    let name = &rest[start + 1..start + end];
                    let ok = matches!(name, "rom" | "rom_dir" | "rom_stem")
                        || name.strip_prefix("option.").is_some_and(known);
                    if !ok {
                        return bad(format!("unknown placeholder {{{name}}}"));
                    }
                    rest = &rest[start + end + 1..];
                }
            }
        }
        Ok(())
    }

    /// Option values after applying manifest defaults.
    pub fn effective_options(
        &self,
        values: &BTreeMap<String, serde_json::Value>,
    ) -> Result<BTreeMap<String, serde_json::Value>, SableError> {
        let mut out = BTreeMap::new();
        for opt in &self.options {
            let value = values
                .get(&opt.key)
                .cloned()
                .or_else(|| opt.default.as_ref().map(json_from_toml));
            match value {
                Some(serde_json::Value::Null) | None if opt.required => {
                    return Err(SableError::invalid(format!(
                        "{} requires the option \"{}\"",
                        self.display_name, opt.label
                    )));
                }
                Some(serde_json::Value::Null) | None => {}
                Some(value) => {
                    if opt.kind == OptionKind::Choice && !opt.choices.contains(&value_text(&value))
                    {
                        return Err(SableError::invalid(format!(
                            "{} is not a valid value for {}",
                            value, opt.label
                        )));
                    }
                    out.insert(opt.key.clone(), value);
                }
            }
        }
        Ok(out)
    }

    /// Argument list for `rom` with the given option values. Deterministic.
    pub fn build_args(
        &self,
        rom: &Utf8Path,
        values: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<String>, SableError> {
        let options = self.effective_options(values)?;
        let rom_dir = rom.parent().map(Utf8Path::as_str).unwrap_or("");
        let rom_stem = rom.file_stem().unwrap_or("");
        let mut args = Vec::new();
        for arg in &self.args {
            if let Some(cond) = &arg.when {
                let current = options.get(&cond.option);
                let applies = match (&cond.equals, cond.set) {
                    (Some(expected), _) => current == Some(&json_from_toml(expected)),
                    (None, Some(set)) => current.is_some() == set,
                    (None, None) => true,
                };
                if !applies {
                    continue;
                }
            }
            for token in &arg.value {
                let mut text = token
                    .replace("{rom}", rom.as_str())
                    .replace("{rom_dir}", rom_dir)
                    .replace("{rom_stem}", rom_stem);
                for (key, value) in &options {
                    text = text.replace(&format!("{{option.{key}}}"), &value_text(value));
                }
                args.push(text);
            }
        }
        Ok(args)
    }

    /// Finds the emulator: native binaries on `PATH`, then Flatpak, then AppImages.
    pub fn locate(&self, home: &Utf8Path) -> Option<Installation> {
        for name in &self.discovery.binaries {
            if let Some(path) = sable_wine::which(name) {
                return Some(Installation::Binary(path));
            }
        }
        if let Some(app) = &self.discovery.flatpak {
            let installed = [
                home.join(".local/share/flatpak/app").join(app),
                Utf8PathBuf::from("/var/lib/flatpak/app").join(app),
            ];
            if installed.iter().any(|p| p.is_dir()) {
                return Some(Installation::Flatpak(app.clone()));
            }
        }
        for dir in [
            home.join("Applications"),
            home.join(".local/bin"),
            home.join("AppImages"),
        ] {
            let Ok(entries) = dir.read_dir_utf8() else {
                continue;
            };
            let mut names: Vec<Utf8PathBuf> =
                entries.flatten().map(|e| e.path().to_path_buf()).collect();
            names.sort();
            for path in names {
                let name = path.file_name().unwrap_or_default();
                if self.discovery.appimage.iter().any(|p| glob_match(p, name)) {
                    return Some(Installation::AppImage(path));
                }
            }
        }
        None
    }
}

/// Case-insensitive glob supporting `*` only.
fn glob_match(pattern: &str, name: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut pos = 0;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        match name[pos..].find(part) {
            Some(found) if i > 0 || found == 0 => pos += found + part.len(),
            _ => return false,
        }
    }
    parts
        .last()
        .is_none_or(|last| last.is_empty() || name.ends_with(last))
}

/// All known emulator manifests: built-ins plus user manifests from a directory.
#[derive(Clone, Debug, Default)]
pub struct EmulatorRegistry {
    manifests: BTreeMap<String, EmulatorManifest>,
}

impl EmulatorRegistry {
    pub fn builtin() -> Result<Self, SableError> {
        let mut manifests = BTreeMap::new();
        for (name, text) in BUILTIN {
            let manifest = EmulatorManifest::parse(text)
                .map_err(|e| SableError::internal(format!("built-in runner {name}: {e}")))?;
            manifests.insert(manifest.id.clone(), manifest);
        }
        Ok(Self { manifests })
    }

    /// Adds `*.toml` manifests from `dir`; user manifests replace built-ins with the same id.
    pub fn load_dir(&mut self, dir: &Utf8Path) -> Vec<(Utf8PathBuf, SableError)> {
        let mut errors = Vec::new();
        let Ok(entries) = dir.read_dir_utf8() else {
            return errors;
        };
        for entry in entries.flatten() {
            let path = entry.path().to_path_buf();
            if path.extension() != Some("toml") {
                continue;
            }
            match std::fs::read_to_string(&path)
                .map_err(SableError::from)
                .and_then(|t| EmulatorManifest::parse(&t))
            {
                Ok(m) => {
                    self.manifests.insert(m.id.clone(), m);
                }
                Err(err) => errors.push((path, err)),
            }
        }
        errors
    }

    pub fn get(&self, id: &str) -> Option<&EmulatorManifest> {
        self.manifests.get(id)
    }

    pub fn all(&self) -> impl Iterator<Item = &EmulatorManifest> {
        self.manifests.values()
    }

    /// Emulators that handle `platform`.
    pub fn for_platform(&self, platform: &str) -> Vec<&EmulatorManifest> {
        self.manifests
            .values()
            .filter(|m| m.platforms.iter().any(|p| p == platform))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matching() {
        assert!(glob_match(
            "Dolphin*.AppImage",
            "dolphin-2506-x86_64.AppImage"
        ));
        assert!(!glob_match("Dolphin*.AppImage", "xdolphin.AppImage"));
        assert!(!glob_match("Dolphin*.AppImage", "Dolphin.AppImage.zs"));
    }

    #[test]
    fn invalid_manifests_are_rejected() {
        let missing_option = "id='x'\ndisplay_name='X'\nplatforms=[]\nrom_extensions=[]\n[[args]]\nvalue=['{option.nope}']\n";
        assert!(EmulatorManifest::parse(missing_option).is_err());
        let typo = "id='x'\ndisplay_name='X'\nplatforms=[]\nrom_extensions=[]\nbinaries=['x']\n[[args]]\nvalue=['{rom}']\n";
        assert!(EmulatorManifest::parse(typo).is_err());
    }
}
