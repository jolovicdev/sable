//! Compiler from Lutris installer scripts (YAML files or lutris.net API JSON)
//! to [`InstallerPlan`].

use std::collections::BTreeMap;

use crate::plan::{
    ArchiveFormat, ConfigFormat, FileSource, FileSpec, GameEntry, InstallerPlan, RegValueData, Step,
};
use crate::template::{Scope, Template};
use crate::yaml::{self, Node, Value};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct CompileError {
    pub line: usize,
    pub message: String,
}

fn err(node: &Node, msg: impl Into<String>) -> CompileError {
    CompileError {
        line: node.line,
        message: msg.into(),
    }
}

/// Maps a Lutris runner name to a Sable runner string.
pub fn map_runner(lutris: &str) -> Option<String> {
    const MAP: &str = "wine=proton-umu linux=linux-native steam=steam flatpak=flatpak \
        dosbox=emulator:dosbox-staging scummvm=emulator:scummvm \
        libretro=emulator:retroarch retroarch=emulator:retroarch \
        dolphin=emulator:dolphin pcsx2=emulator:pcsx2 rpcs3=emulator:rpcs3 \
        duckstation=emulator:duckstation ryujinx=emulator:ryujinx \
        citra=emulator:azahar azahar=emulator:azahar cemu=emulator:cemu \
        xemu=emulator:xemu vita3k=emulator:vita3k mame=emulator:mame \
        zdoom=emulator:gzdoom gzdoom=emulator:gzdoom";
    MAP.split_whitespace()
        .filter_map(|p| p.split_once('='))
        .find_map(|(k, v)| (k == lutris).then(|| v.to_string()))
}

/// Splits an argument string on whitespace, honouring single and double quotes.
pub fn split_args(text: &str) -> Result<Vec<String>, String> {
    let (mut args, mut cur, mut quote, mut started) = (Vec::new(), String::new(), None, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\\', None | Some('"'))
                if chars
                    .peek()
                    .is_some_and(|n| n.is_whitespace() || matches!(n, '"' | '\'' | '\\')) =>
            {
                cur.extend(chars.next());
                started = true;
            }
            (q @ ('"' | '\''), None) => {
                quote = Some(q);
                started = true;
            }
            (q, Some(open)) if q == open => quote = None,
            (c, None) if c.is_whitespace() => {
                if std::mem::take(&mut started) {
                    args.push(std::mem::take(&mut cur));
                }
            }
            (c, _) => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("unbalanced quotes in arguments".into());
    }
    if started {
        args.push(cur);
    }
    Ok(args)
}

struct Compiler {
    files: Vec<String>,
    inputs: Vec<String>,
}

impl Compiler {
    fn scope(&self) -> Scope<'_> {
        Scope {
            files: &self.files,
            inputs: &self.inputs,
        }
    }

    fn tmpl(&self, node: &Node) -> Result<Template, CompileError> {
        Template::parse(scalar(node)?, &self.scope()).map_err(|m| err(node, m))
    }

    fn req_tmpl(&self, node: &Node, key: &str, dir: &str) -> Result<Template, CompileError> {
        self.tmpl(req(node, key, dir)?)
    }

    fn opt(&self, node: Option<&Node>) -> Result<Option<Template>, CompileError> {
        node.filter(|n| !n.is_null())
            .map(|n| self.tmpl(n))
            .transpose()
    }

    fn prefix(&self, node: &Node) -> Result<Template, CompileError> {
        Ok(self
            .opt(node.get("prefix"))?
            .unwrap_or_else(Template::game_dir))
    }

    fn args(&self, node: Option<&Node>) -> Result<Vec<Template>, CompileError> {
        let Some(node) = node.filter(|n| !n.is_null()) else {
            return Ok(Vec::new());
        };
        let parts = match &node.value {
            Value::Seq(items) => items
                .iter()
                .map(|i| scalar(i).map(str::to_string))
                .collect::<Result<_, _>>()?,
            Value::Str(s) => split_args(s).map_err(|m| err(node, m))?,
            _ => return Err(err(node, "args must be a string or a list")),
        };
        parts
            .iter()
            .map(|p| Template::parse(p, &self.scope()).map_err(|m| err(node, m)))
            .collect()
    }

    fn env(&self, node: Option<&Node>) -> Result<BTreeMap<String, Template>, CompileError> {
        node.map(Node::entries)
            .unwrap_or_default()
            .iter()
            .map(|(k, v)| {
                Ok((
                    k.clone(),
                    if v.is_null() {
                        Template::literal("")
                    } else {
                        self.tmpl(v)?
                    },
                ))
            })
            .collect()
    }
}

fn scalar(node: &Node) -> Result<&str, CompileError> {
    node.as_str().ok_or_else(|| err(node, "expected a string"))
}

fn req<'a>(node: &'a Node, key: &str, dir: &str) -> Result<&'a Node, CompileError> {
    node.get(key)
        .filter(|n| !n.is_null())
        .ok_or_else(|| err(node, format!("{dir} requires \"{key}\"")))
}

fn req_str<'a>(node: &'a Node, key: &str, dir: &str) -> Result<&'a str, CompileError> {
    scalar(req(node, key, dir)?)
}

fn truthy(node: Option<&Node>, default: bool) -> bool {
    node.and_then(Node::as_str)
        .map_or(default, |s| matches!(s, "true" | "True" | "yes" | "1"))
}

fn parse_files(script: &Node) -> Result<Vec<FileSpec>, CompileError> {
    let mut files = Vec::new();
    for item in script.get("files").map(Node::items).unwrap_or_default() {
        let [(id, value)] = item.entries() else {
            return Err(err(
                item,
                "each file entry must be a single `id: source` pair",
            ));
        };
        let (url, filename) = match &value.value {
            Value::Str(s) => (s.clone(), None),
            Value::Map(_) => (
                req_str(value, "url", "file")?.into(),
                value.str_at("filename").map(str::to_string),
            ),
            _ => return Err(err(value, "file source must be a URL or a mapping")),
        };
        let source = if let Some(prompt) = url.strip_prefix("N/A") {
            FileSource::UserProvided {
                prompt: prompt.trim_start_matches(':').trim().into(),
            }
        } else if url.starts_with("http://") || url.starts_with("https://") {
            let fname = filename.unwrap_or_else(|| {
                url.rsplit('/')
                    .next()
                    .and_then(|n| n.split('?').next())
                    .filter(|n| !n.is_empty())
                    .unwrap_or(id)
                    .into()
            });
            FileSource::Url {
                url,
                filename: fname,
                sha256: None,
            }
        } else if url.starts_with('$') {
            return Err(err(
                value,
                format!(
                    "file source {url} needs a store integration and is not supported in scripts"
                ),
            ));
        } else {
            return Err(err(value, format!("unsupported file source {url:?}")));
        };
        if files.iter().any(|f: &FileSpec| f.id == *id) {
            return Err(err(item, format!("file id {id} is declared twice")));
        }
        files.push(FileSpec {
            id: id.clone(),
            source,
        });
    }
    Ok(files)
}

fn compile_task(c: &Compiler, node: &Node) -> Result<Step, CompileError> {
    let name = req_str(node, "name", "task")?;
    let prefix = c.prefix(node)?;
    Ok(match name {
        "create_prefix" | "wineboot" => Step::InitWinePrefix {
            prefix,
            win32: node.str_at("arch") == Some("win32"),
        },
        "wineexec" => Step::WineExec {
            prefix,
            executable: c.req_tmpl(node, "executable", "wineexec")?,
            args: c.args(node.get("args"))?,
            working_dir: c.opt(node.get("working_dir"))?,
            env: c.env(node.get("env"))?,
        },
        "winetricks" => Step::Winetricks {
            prefix,
            verbs: req_str(node, "app", "winetricks")?
                .split_whitespace()
                .map(str::to_string)
                .collect(),
        },
        "set_regedit" => {
            let val = req_str(node, "value", "set_regedit")?;
            let value = match node.str_at("type") {
                Some("REG_DWORD") => {
                    let parsed = val
                        .strip_prefix("0x")
                        .map_or_else(|| val.parse(), |h| u32::from_str_radix(h, 16));
                    RegValueData::Dword(
                        parsed.map_err(|_| err(node, format!("invalid REG_DWORD {val:?}")))?,
                    )
                }
                None | Some("REG_SZ") => RegValueData::String(val.into()),
                Some(other) => return Err(err(node, format!("unsupported registry type {other}"))),
            };
            Step::PatchWineRegistry {
                prefix,
                key: req_str(node, "path", "set_regedit")?.into(),
                name: req_str(node, "key", "set_regedit")?.into(),
                value,
            }
        }
        "winekill" => Step::RunProgram {
            program: Template::literal("wineserver"),
            args: vec![Template::literal("-k")],
            working_dir: None,
            env: BTreeMap::from([("WINEPREFIX".into(), prefix)]),
        },
        other => return Err(err(node, format!("unsupported task {other:?}"))),
    })
}

fn compile_directive(c: &mut Compiler, item: &Node) -> Result<Step, CompileError> {
    let [(dir, body)] = item.entries() else {
        return Err(err(item, "each installer step must be a single directive"));
    };
    Ok(match dir.as_str() {
        "task" => compile_task(c, body)?,
        "extract" => {
            let src_n = body
                .get("file")
                .or_else(|| body.get("src"))
                .ok_or_else(|| err(body, "extract requires \"file\""))?;
            let src = c.tmpl(src_n)?;
            let dst = c.opt(body.get("dst"))?.unwrap_or_else(Template::game_dir);
            match body.str_at("format") {
                Some("innosetup" | "innoextract") => Step::ExtractInnoSetup {
                    src,
                    dst,
                    gog: false,
                },
                Some(f) => {
                    let fmt = ArchiveFormat::parse_hint(f)
                        .ok_or_else(|| err(body, format!("unsupported archive format {f:?}")))?;
                    Step::ExtractArchive {
                        src,
                        dst,
                        format: Some(fmt),
                    }
                }
                None => Step::ExtractArchive {
                    src,
                    dst,
                    format: None,
                },
            }
        }
        "merge" | "copy" => Step::CopyOrMerge {
            src: c.req_tmpl(body, "src", dir)?,
            dst: c.req_tmpl(body, "dst", dir)?,
            merge: true,
        },
        "move" | "rename" => Step::MovePath {
            src: c.req_tmpl(body, "src", dir)?,
            dst: c.req_tmpl(body, "dst", dir)?,
        },
        "mkdir" => Step::CreateDirectory {
            path: c.tmpl(body)?,
        },
        "chmodx" => Step::ChmodExecutable {
            path: c.tmpl(body)?,
        },
        "execute" => {
            if body.get("command").is_some() {
                return Err(err(
                    body,
                    "shell commands (execute.command) are not supported; use execute.file with args",
                ));
            }
            let program = match &body.value {
                Value::Str(_) => c.tmpl(body)?,
                _ => c.req_tmpl(body, "file", "execute")?,
            };
            Step::RunProgram {
                program,
                args: c.args(body.get("args"))?,
                working_dir: c.opt(body.get("working_dir"))?,
                env: c.env(body.get("env"))?,
            }
        }
        "write_file" => Step::WriteTextFile {
            path: c.req_tmpl(body, "file", "write_file")?,
            content: c.req_tmpl(body, "content", "write_file")?,
            append: false,
        },
        "write_json" | "write_config" => {
            let is_json = dir == "write_json";
            let (data_node, data) = match body.get("data") {
                Some(n) => (n, n.to_json()),
                None if is_json => {
                    let n = req(body, "data", "write_json")?;
                    (n, n.to_json())
                }
                None => {
                    let (sec, key) = (
                        req_str(body, "section", "write_config")?,
                        req_str(body, "key", "write_config")?,
                    );
                    (
                        body,
                        serde_json::json!({ sec: { key: body.str_at("value").unwrap_or_default() } }),
                    )
                }
            };
            crate::template::validate_json(&data, &c.scope()).map_err(|m| err(data_node, m))?;
            Step::WriteIniOrJson {
                path: c.req_tmpl(body, "file", dir)?,
                format: if is_json {
                    ConfigFormat::Json
                } else {
                    ConfigFormat::Ini
                },
                data,
                merge: truthy(body.get("merge"), true),
            }
        }
        "input_menu" => {
            let id = req_str(body, "id", "input_menu")?.to_string();
            let mut options = Vec::new();
            for opt in req(body, "options", "input_menu")?.items() {
                let [(v, l)] = opt.entries() else {
                    return Err(err(opt, "each option must be a single `value: label` pair"));
                };
                options.push((v.clone(), scalar(l)?.into()));
            }
            if options.is_empty() {
                return Err(err(body, "input_menu needs at least one option"));
            }
            let preselect = body.str_at("preselect").map(str::to_string);
            if let Some(p) = &preselect
                && !options.iter().any(|(v, _)| v == p)
            {
                return Err(err(
                    body,
                    format!("preselect {p:?} is not one of the options"),
                ));
            }
            let description = body.str_at("description").unwrap_or_default().into();
            c.inputs.push(id.clone());
            Step::PromptChoice {
                id,
                description,
                options,
                preselect,
            }
        }
        "insert-disc" | "insert_disc" => Step::RequestDiscOrFile {
            prompt: body
                .str_at("message")
                .unwrap_or("Insert the game disc")
                .into(),
            requires: body.str_at("requires").map(str::to_string),
        },
        "autosetup_gog_game" => {
            let file_node = match &body.value {
                Value::Str(_) => body,
                _ => req(body, "file", "autosetup_gog_game")?,
            };
            let (src, dst) = (c.tmpl(file_node)?, Template::game_dir());
            if src.files().next().is_some_and(|f| f.ends_with(".sh"))
                || scalar(file_node)?.ends_with(".sh")
            {
                Step::ExtractArchive {
                    src,
                    dst,
                    format: Some(ArchiveFormat::GogShell),
                }
            } else {
                Step::ExtractInnoSetup {
                    src,
                    dst,
                    gog: true,
                }
            }
        }
        other => return Err(err(item, format!("unknown installer directive {other:?}"))),
    })
}

fn compile_node(doc: &Node, fallback_slug: &str) -> Result<InstallerPlan, CompileError> {
    let script = doc.get("script").unwrap_or(doc);
    let files = parse_files(script)?;
    let mut c = Compiler {
        files: files.iter().map(|f| f.id.clone()).collect(),
        inputs: Vec::new(),
    };
    let runner_name = doc
        .str_at("runner")
        .ok_or_else(|| err(doc, "installer has no runner"))?;
    let runner = map_runner(runner_name).ok_or_else(|| {
        err(
            doc.get("runner").unwrap_or(doc),
            format!("unsupported runner {runner_name:?}"),
        )
    })?;

    let mut steps: Vec<Step> = files
        .iter()
        .filter(|f| matches!(f.source, FileSource::Url { .. }))
        .map(|f| Step::FetchUrl { file: f.id.clone() })
        .collect();
    if let Some(installer) = script.get("installer") {
        if !matches!(installer.value, Value::Seq(_) | Value::Null) {
            return Err(err(installer, "installer must be a list of directives"));
        }
        for item in installer.items() {
            steps.push(compile_directive(&mut c, item)?);
        }
    }

    let mut game = GameEntry::default();
    if let Some(g) = script.get("game") {
        let exe_n = ["exe", "main_file", "iso", "path"]
            .into_iter()
            .find_map(|k| g.get(k));
        game.exe = c.opt(exe_n)?;
        if let Some(args) = g.str_at("args") {
            game.args = split_args(args).map_err(|m| err(g, m))?;
        }
        game.working_dir = c.opt(g.get("working_dir"))?;
        game.prefix = c.opt(g.get("prefix"))?;
        game.win32 = g.str_at("arch") == Some("win32");
        const KNOWN: &[&str] = &[
            "exe",
            "main_file",
            "iso",
            "path",
            "args",
            "working_dir",
            "prefix",
            "arch",
        ];
        for (k, v) in g.entries() {
            if !KNOWN.contains(&k.as_str())
                && let Some(s) = v.as_str()
            {
                game.options.insert(k.clone(), s.into());
            }
        }
    }

    let env = script
        .get("system")
        .and_then(|s| s.get("env"))
        .map(Node::entries)
        .unwrap_or_default()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().into()))
        .collect();

    let name = doc.str_at("name").unwrap_or(fallback_slug).to_string();
    // The slug becomes a directory name under the library, so script-provided
    // values are normalized the same way as titles.
    let slug = sable_core::text::slugify(
        doc.str_at("game_slug")
            .or_else(|| doc.str_at("slug"))
            .unwrap_or(&name),
    );
    Ok(InstallerPlan {
        name,
        slug,
        version: doc.str_at("version").unwrap_or_default().into(),
        runner,
        files,
        steps,
        game,
        env,
    })
}

/// Compiles a Lutris YAML installer.
pub fn compile_yaml(text: &str) -> Result<InstallerPlan, CompileError> {
    let doc = yaml::parse(text).map_err(|(line, message)| CompileError { line, message })?;
    if !matches!(doc.value, Value::Map(_)) {
        return Err(err(&doc, "installer must be a mapping"));
    }
    compile_node(&doc, "game")
}

/// Compiles every installer in a `lutris.net/api/installers/<slug>` response.
pub fn compile_api_response(json: &serde_json::Value) -> Vec<Result<InstallerPlan, CompileError>> {
    match json.get("results").and_then(|r| r.as_array()) {
        Some(list) => list
            .iter()
            .map(|e| compile_node(&Node::from_json(e), "game"))
            .collect(),
        None => vec![compile_node(&Node::from_json(json), "game")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_splitting() {
        let got = split_args(r#"/S /D="C:\Games\x" 'a b' c\ d"#).unwrap();
        assert_eq!(got, ["/S", r"/D=C:\Games\x", "a b", "c d"]);
        assert!(split_args("\"open").is_err());
        assert!(split_args("   ").unwrap().is_empty());
    }
}
