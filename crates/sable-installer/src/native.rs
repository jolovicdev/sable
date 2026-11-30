//! Parser for Sable's own installer format, `sable.install.toml`.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::plan::{
    ArchiveFormat, ConfigFormat, FileSource, FileSpec, GameEntry, InstallerPlan, RegValueData, Step,
};
use crate::template::{Scope, Template};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct NativeError(pub String);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    id: String,
    url: Option<String>,
    filename: Option<String>,
    sha256: Option<String>,
    prompt: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawRegValue {
    Int(u32),
    Str(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOption {
    value: String,
    label: String,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawStep {
    action: String,
    id: Option<String>,
    description: String,
    options: Vec<RawOption>,
    preselect: Option<String>,
    prompt: Option<String>,
    requires: Option<String>,
    runtime: Option<String>,
    src: Option<String>,
    dst: Option<String>,
    format: Option<String>,
    gog: bool,
    prefix: Option<String>,
    win32: bool,
    executable: Option<String>,
    args: Vec<String>,
    working_dir: Option<String>,
    env: BTreeMap<String, String>,
    verbs: Vec<String>,
    key: Option<String>,
    name: Option<String>,
    value: Option<RawRegValue>,
    merge: Option<bool>,
    path: Option<String>,
    content: Option<String>,
    append: bool,
    data: Option<toml::Value>,
    program: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawGame {
    exe: Option<String>,
    args: Vec<String>,
    working_dir: Option<String>,
    prefix: Option<String>,
    win32: bool,
    options: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlan {
    name: String,
    slug: Option<String>,
    #[serde(default)]
    version: String,
    runner: String,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    files: Vec<RawFile>,
    #[serde(default)]
    steps: Vec<RawStep>,
    #[serde(default)]
    game: RawGame,
}

fn convert_step(s: RawStep, n: usize, scope: &Scope<'_>) -> Result<Step, NativeError> {
    let err = |m: String| NativeError(format!("step {n}: {m}"));
    let req = |v: Option<String>, k: &str| v.ok_or_else(|| err(format!("missing {k}")));
    let t = |v: &str| Template::parse(v, scope).map_err(&err);
    let rt = |v: Option<String>, k: &str| t(&req(v, k)?);
    let ot = |v: Option<String>| v.as_deref().map(t).transpose();
    let dir = |v: Option<String>| Ok(ot(v)?.unwrap_or_else(Template::game_dir));
    let list = |v: Vec<String>| v.iter().map(|a| t(a)).collect::<Result<Vec<_>, _>>();
    let env = |m: BTreeMap<String, String>| {
        m.into_iter()
            .map(|(k, v)| t(&v).map(|v| (k, v)))
            .collect::<Result<BTreeMap<_, _>, _>>()
    };
    let merge = s.merge.unwrap_or(true);
    Ok(match s.action.as_str() {
        "choice" => {
            let id = req(s.id, "id")?;
            if s.options.is_empty() {
                return Err(err(format!("choice {id} has no options")));
            }
            let options = s.options.into_iter().map(|o| (o.value, o.label)).collect();
            Step::PromptChoice {
                id,
                description: s.description,
                options,
                preselect: s.preselect,
            }
        }
        "request_disc" => Step::RequestDiscOrFile {
            prompt: req(s.prompt, "prompt")?,
            requires: s.requires,
        },
        "ensure_runtime" => Step::EnsureRuntime {
            runtime: req(s.runtime, "runtime")?,
        },
        "extract" => Step::ExtractArchive {
            src: rt(s.src, "src")?,
            dst: dir(s.dst)?,
            format: s
                .format
                .map(|f| {
                    ArchiveFormat::parse_hint(&f)
                        .ok_or_else(|| err(format!("unknown archive format {f:?}")))
                })
                .transpose()?,
        },
        "innoextract" => Step::ExtractInnoSetup {
            src: rt(s.src, "src")?,
            dst: dir(s.dst)?,
            gog: s.gog,
        },
        "create_prefix" => Step::InitWinePrefix {
            prefix: dir(s.prefix)?,
            win32: s.win32,
        },
        "wine_exec" => Step::WineExec {
            prefix: dir(s.prefix)?,
            executable: rt(s.executable, "executable")?,
            args: list(s.args)?,
            working_dir: ot(s.working_dir)?,
            env: env(s.env)?,
        },
        "winetricks" => Step::Winetricks {
            prefix: dir(s.prefix)?,
            verbs: s.verbs,
        },
        "registry" => {
            let value = match s.value.ok_or_else(|| err("missing value".into()))? {
                RawRegValue::Int(v) => RegValueData::Dword(v),
                RawRegValue::Str(s) => RegValueData::String(s),
            };
            Step::PatchWineRegistry {
                prefix: dir(s.prefix)?,
                key: req(s.key, "key")?,
                name: req(s.name, "name")?,
                value,
            }
        }
        "copy" => Step::CopyOrMerge {
            src: rt(s.src, "src")?,
            dst: rt(s.dst, "dst")?,
            merge,
        },
        "move" => Step::MovePath {
            src: rt(s.src, "src")?,
            dst: rt(s.dst, "dst")?,
        },
        "mkdir" => Step::CreateDirectory {
            path: rt(s.path, "path")?,
        },
        "write_file" => Step::WriteTextFile {
            path: rt(s.path, "path")?,
            content: rt(s.content, "content")?,
            append: s.append,
        },
        "write_ini" | "write_json" => {
            let raw_path = req(s.path, "path")?;
            let format = if raw_path.to_ascii_lowercase().ends_with(".json") {
                ConfigFormat::Json
            } else {
                ConfigFormat::Ini
            };
            let raw_data = s.data.ok_or_else(|| err("missing data".into()))?;
            let data = serde_json::to_value(&raw_data).map_err(|e| NativeError(e.to_string()))?;
            crate::template::validate_json(&data, scope).map_err(&err)?;
            Step::WriteIniOrJson {
                path: t(&raw_path)?,
                format,
                data,
                merge,
            }
        }
        "chmodx" => Step::ChmodExecutable {
            path: rt(s.path, "path")?,
        },
        "run" => Step::RunProgram {
            program: rt(s.program, "program")?,
            args: list(s.args)?,
            working_dir: ot(s.working_dir)?,
            env: env(s.env)?,
        },
        other => return Err(err(format!("unknown action {other:?}"))),
    })
}

/// Parses and validates a `sable.install.toml` document.
pub fn parse(text: &str) -> Result<InstallerPlan, NativeError> {
    let raw: RawPlan = toml::from_str(text).map_err(|e| NativeError(e.to_string()))?;
    raw.runner
        .parse::<sable_core::RunnerKind>()
        .map_err(|e| NativeError(e.to_string()))?;

    let mut files = Vec::new();
    for f in raw.files {
        let source = match (f.url, f.prompt) {
            (Some(url), None) => FileSource::Url {
                filename: f
                    .filename
                    .unwrap_or_else(|| url.rsplit('/').next().unwrap_or(&f.id).into()),
                url,
                sha256: f.sha256.map(|s| s.to_ascii_lowercase()),
            },
            (None, Some(prompt)) => FileSource::UserProvided { prompt },
            _ => {
                return Err(NativeError(format!(
                    "file {} needs exactly one of url or prompt",
                    f.id
                )));
            }
        };
        if files.iter().any(|x: &FileSpec| x.id == f.id) {
            return Err(NativeError(format!("file id {} is declared twice", f.id)));
        }
        files.push(FileSpec { id: f.id, source });
    }
    let file_ids: Vec<String> = files.iter().map(|f| f.id.clone()).collect();
    let input_ids: Vec<String> = raw
        .steps
        .iter()
        .filter(|s| s.action == "choice")
        .filter_map(|s| s.id.clone())
        .collect();
    let scope = Scope {
        files: &file_ids,
        inputs: &input_ids,
    };

    let mut steps = Vec::new();
    for f in &files {
        if let FileSource::Url { sha256, .. } = &f.source {
            steps.push(Step::FetchUrl { file: f.id.clone() });
            if let Some(sha) = sha256 {
                steps.push(Step::VerifyHash {
                    file: f.id.clone(),
                    sha256: sha.clone(),
                });
            }
        }
    }
    for (i, step) in raw.steps.into_iter().enumerate() {
        steps.push(convert_step(step, i + 1, &scope)?);
    }

    let gt = |s: Option<String>| {
        s.as_deref()
            .map(|s| Template::parse(s, &scope).map_err(|e| NativeError(format!("game: {e}"))))
            .transpose()
    };
    Ok(InstallerPlan {
        slug: raw
            .slug
            .unwrap_or_else(|| sable_core::text::slugify(&raw.name)),
        name: raw.name,
        version: raw.version,
        runner: raw.runner,
        files,
        steps,
        game: GameEntry {
            exe: gt(raw.game.exe)?,
            args: raw.game.args,
            working_dir: gt(raw.game.working_dir)?,
            prefix: gt(raw.game.prefix)?,
            win32: raw.game.win32,
            options: raw.game.options,
        },
        env: raw.env,
    })
}
