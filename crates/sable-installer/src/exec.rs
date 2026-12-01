//! Plan execution inside a staging directory.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::{SableError, TxId};

use crate::cache::DownloadCache;
use crate::plan::{ConfigFormat, FileSource, InstallerPlan, RegValueData, Step};
use crate::setup;
use crate::staging::{self, Staging};
use crate::template::{Template, Vars};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WineAction {
    Boot,
    Exec {
        executable: Utf8PathBuf,
        args: Vec<String>,
        working_dir: Option<Utf8PathBuf>,
    },
    Winetricks {
        verbs: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WineInvocation {
    pub prefix: Utf8PathBuf,
    pub win32: bool,
    pub action: WineAction,
    pub env: BTreeMap<String, String>,
}

pub trait InstallHost: Send + Sync {
    fn step_started(
        &self,
        index: usize,
        total: usize,
        label: &str,
    ) -> BoxFuture<'_, Result<(), SableError>>;
    fn download_progress(&self, file: &str, done: u64, total: Option<u64>);
    fn choose(
        &self,
        id: &str,
        desc: &str,
        opts: &[(String, String)],
        pre: Option<&str>,
    ) -> BoxFuture<'_, Result<String, SableError>>;
    fn provide_file(
        &self,
        id: &str,
        prompt: &str,
    ) -> BoxFuture<'_, Result<Utf8PathBuf, SableError>>;
    fn provide_disc(
        &self,
        prompt: &str,
        req: Option<&str>,
    ) -> BoxFuture<'_, Result<Utf8PathBuf, SableError>>;
    fn ensure_runtime(&self, runtime: &str) -> BoxFuture<'_, Result<(), SableError>>;
    fn run_wine(&self, inv: WineInvocation) -> BoxFuture<'_, Result<(), SableError>>;
    /// Whether the install was cancelled. Polled while programs run and checked once
    /// more before the result is moved into place.
    fn cancelled(&self) -> bool {
        false
    }
}

pub struct ExecContext<'a> {
    pub tx: TxId,
    pub library: &'a Utf8Path,
    pub target: &'a Utf8Path,
    pub cache: &'a DownloadCache,
    pub home: &'a Utf8Path,
    pub resolution: (u32, u32),
    pub inputs: BTreeMap<String, String>,
    pub provided_files: BTreeMap<String, Utf8PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub game_dir: Utf8PathBuf,
    pub executable: Option<Utf8PathBuf>,
    pub args: Vec<String>,
    pub working_dir: Option<Utf8PathBuf>,
    pub prefix: Option<Utf8PathBuf>,
    pub inputs: BTreeMap<String, String>,
}

fn ensure_parent(path: &Utf8Path) -> std::io::Result<()> {
    path.parent().map_or(Ok(()), std::fs::create_dir_all)
}

fn render_args(args: &[Template], vars: &Vars) -> Result<Vec<String>, String> {
    args.iter().map(|a| a.render(vars)).collect()
}

fn merge_env(
    base: &BTreeMap<String, String>,
    extra: &BTreeMap<String, Template>,
    vars: &Vars,
) -> Result<BTreeMap<String, String>, String> {
    let mut full = base.clone();
    for (k, v) in extra {
        full.insert(k.clone(), v.render(vars)?);
    }
    Ok(full)
}

fn render_wine_exec(
    exe: &Template,
    args: &[Template],
    wd: Option<&Template>,
    vars: &Vars,
) -> Result<WineAction, String> {
    Ok(WineAction::Exec {
        executable: exe.render_path(vars)?,
        args: render_args(args, vars)?,
        working_dir: wd.map(|w| w.render_path(vars)).transpose()?,
    })
}

fn write_ini(path: &Utf8Path, data: &serde_json::Value, merge: bool) -> Result<(), SableError> {
    let existing = merge
        .then(|| std::fs::read_to_string(path).ok())
        .flatten()
        .unwrap_or_default();
    let mut sections: Vec<(String, Vec<String>)> = vec![(String::new(), Vec::new())];
    for line in existing.lines() {
        let t = line.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            sections.push((name.into(), Vec::new()));
        } else if let Some((_, lines)) = sections.last_mut() {
            lines.push(line.into());
        }
    }
    let map = data
        .as_object()
        .ok_or_else(|| SableError::invalid("INI data must be a table of sections"))?;
    for (sec, vals) in map {
        let vals = vals
            .as_object()
            .ok_or_else(|| SableError::invalid(format!("INI section {sec} must be a table")))?;
        let idx = sections
            .iter()
            .position(|(s, _)| s == sec)
            .unwrap_or_else(|| {
                sections.push((sec.clone(), Vec::new()));
                sections.len() - 1
            });
        let lines = &mut sections[idx].1;
        for (key, value) in vals {
            let val = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_string);
            let line = format!("{key}={val}");
            let hit = lines.iter().position(|l| {
                l.split_once('=')
                    .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
            });
            match hit {
                Some(p) => lines[p] = line,
                None => {
                    let at = lines
                        .iter()
                        .rposition(|l| !l.trim().is_empty())
                        .map_or(0, |p| p + 1);
                    lines.insert(at, line);
                }
            }
        }
    }
    let mut out = String::new();
    for (name, lines) in &sections {
        if !name.is_empty() {
            out.push_str(&format!("[{name}]\n"));
        }
        for line in lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    ensure_parent(path)?;
    Ok(std::fs::write(path, out)?)
}

fn merge_json(base: &mut serde_json::Value, patch: &serde_json::Value) {
    match (base, patch) {
        (serde_json::Value::Object(b), serde_json::Value::Object(p)) => {
            for (k, v) in p {
                merge_json(b.entry(k.clone()).or_insert(serde_json::Value::Null), v);
            }
        }
        (b, p) => *b = p.clone(),
    }
}

fn write_json(path: &Utf8Path, data: &serde_json::Value, merge: bool) -> Result<(), SableError> {
    let mut doc = if merge {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| serde_json::Value::Object(Default::default()))
    } else {
        serde_json::Value::Null
    };
    merge_json(&mut doc, data);
    ensure_parent(path)?;
    let bytes = serde_json::to_vec_pretty(&doc).map_err(SableError::internal)?;
    Ok(std::fs::write(path, bytes)?)
}

fn patch_registry(
    prefix: &Utf8Path,
    key: &str,
    name: &str,
    value: &RegValueData,
) -> Result<(), SableError> {
    use sable_wine::reg::{RegData, RegFile};
    const HIVES: &[(&str, &str)] = &[
        ("HKEY_CURRENT_USER\\", "user.reg"),
        ("HKCU\\", "user.reg"),
        ("HKEY_LOCAL_MACHINE\\", "system.reg"),
        ("HKLM\\", "system.reg"),
    ];
    let (hive, rel) = HIVES
        .iter()
        .find_map(|(p, h)| key.strip_prefix(p).map(|rest| (*h, rest)))
        .ok_or_else(|| SableError::invalid(format!("unsupported registry root in {key}")))?;
    let path = prefix.join(hive);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| SableError::invalid(format!("{path}: {e}; create the prefix first")))?;
    let mut reg = RegFile::parse(&text).map_err(|e| SableError::invalid(e.to_string()))?;
    let data = match value {
        RegValueData::String(s) => RegData::String(s.clone()),
        RegValueData::Dword(d) => RegData::Dword(*d),
    };
    reg.set(rel, Some(name), data, sable_core::time::unix_now());
    Ok(std::fs::write(&path, reg.serialize())?)
}

async fn run_wine_step(
    host: &dyn InstallHost,
    prefix: Utf8PathBuf,
    win32: bool,
    action: WineAction,
    env: BTreeMap<String, String>,
) -> Result<(), SableError> {
    host.run_wine(WineInvocation {
        prefix,
        win32,
        action,
        env,
    })
    .await
}

async fn run_steps(
    plan: &InstallerPlan,
    ctx: &ExecContext<'_>,
    host: &dyn InstallHost,
    staging: &Staging,
    vars: &mut Vars,
) -> Result<(), SableError> {
    for file in &plan.files {
        if let FileSource::UserProvided { prompt } = &file.source {
            let path = match ctx.provided_files.get(&file.id) {
                Some(p) => p.clone(),
                None => host.provide_file(&file.id, prompt).await?,
            };
            if !path.exists() {
                return Err(SableError::ExecutableMissing {
                    path: path.to_string(),
                });
            }
            vars.files.insert(file.id.clone(), path);
        }
    }
    let total = plan.steps.len();
    for (index, step) in plan.steps.iter().enumerate() {
        host.step_started(index, total, step.label()).await?;
        let f = |m: String| SableError::InstallStepFailed {
            step: index + 1,
            label: step.label().to_lowercase(),
            message: m,
        };
        let fe = |e: SableError| match e {
            SableError::Cancelled => SableError::Cancelled,
            other => f(other.to_string()),
        };
        let p = |t: &Template, v: &Vars| t.render_path(v).map_err(&f);
        match step {
            Step::PromptChoice {
                id,
                description,
                options,
                preselect,
            } => {
                let ans = match ctx.inputs.get(id) {
                    Some(a) => a.clone(),
                    None => {
                        host.choose(id, description, options, preselect.as_deref())
                            .await?
                    }
                };
                if !options.iter().any(|(v, _)| *v == ans) {
                    return Err(f(format!("{ans:?} is not a valid choice for {id}")));
                }
                vars.inputs.insert(id.clone(), ans);
            }
            Step::RequestDiscOrFile { prompt, requires } => {
                let disc = host.provide_disc(prompt, requires.as_deref()).await?;
                if let Some(req) = requires
                    && !disc.join(req).exists()
                {
                    return Err(f(format!("{req} was not found on {disc}")));
                }
                vars.disc = Some(disc);
            }
            Step::EnsureRuntime { runtime } => host.ensure_runtime(runtime).await?,
            Step::FetchUrl { file } => {
                let spec = plan.files.iter().find(|s| s.id == *file);
                let spec = spec.ok_or_else(|| f(format!("unknown file {file}")))?;
                let FileSource::Url {
                    url,
                    sha256,
                    filename,
                } = &spec.source
                else {
                    return Err(f(format!("{file} is not a download")));
                };
                let cb = |d, t| host.download_progress(file, d, t);
                let (blob, _) = ctx.cache.fetch(url, sha256.as_deref(), &cb).await?;
                let named_dir = staging.root.join("files").join(file);
                std::fs::create_dir_all(&named_dir)?;
                let named = named_dir.join(filename);
                if !named.exists() {
                    std::fs::hard_link(&blob, &named)
                        .or_else(|_| std::fs::copy(&blob, &named).map(drop))?;
                }
                vars.files.insert(file.clone(), named);
            }
            Step::VerifyHash { file, sha256 } => {
                let path = vars
                    .files
                    .get(file)
                    .ok_or_else(|| f(format!("{file} has not been fetched")))?;
                let actual = DownloadCache::hash_file(path)?;
                if !actual.eq_ignore_ascii_case(sha256) {
                    return Err(f(format!("{file} has SHA-256 {actual}, expected {sha256}")));
                }
            }
            Step::ExtractArchive { src, dst, format } => {
                let (src, dst) = (p(src, vars)?, p(dst, vars)?);
                crate::extract::extract(&src, &dst, *format)
                    .await
                    .map_err(fe)?;
            }
            Step::ExtractInnoSetup { src, dst, gog } => {
                let (src, dst) = (p(src, vars)?, p(dst, vars)?);
                crate::extract::extract_inno(&src, &dst, *gog)
                    .await
                    .map_err(fe)?;
            }
            Step::InitWinePrefix { prefix, win32 } => {
                run_wine_step(
                    host,
                    p(prefix, vars)?,
                    *win32,
                    WineAction::Boot,
                    plan.env.clone(),
                )
                .await
                .map_err(fe)?;
            }
            Step::Winetricks { prefix, verbs } => {
                let act = WineAction::Winetricks {
                    verbs: verbs.clone(),
                };
                run_wine_step(
                    host,
                    p(prefix, vars)?,
                    plan.game.win32,
                    act,
                    plan.env.clone(),
                )
                .await
                .map_err(fe)?;
            }
            Step::WineExec {
                prefix,
                executable,
                args,
                working_dir,
                env,
            } => {
                let act =
                    render_wine_exec(executable, args, working_dir.as_ref(), vars).map_err(&f)?;
                let env = merge_env(&plan.env, env, vars).map_err(&f)?;
                run_wine_step(host, p(prefix, vars)?, plan.game.win32, act, env)
                    .await
                    .map_err(fe)?;
            }
            Step::RunWindowsSetup {
                prefix,
                executable,
                args,
                working_dir,
                title,
            } => {
                let prefix = p(prefix, vars)?;
                let drive_c = prefix.join("drive_c");
                let before = setup::executables(&drive_c);
                let mut env = plan.env.clone();
                // Keep shortcuts inside the prefix instead of host desktop menus.
                env.insert("WINEDLLOVERRIDES".into(), "winemenubuilder.exe=d".into());
                let act =
                    render_wine_exec(executable, args, working_dir.as_ref(), vars).map_err(&f)?;
                run_wine_step(host, prefix.clone(), plan.game.win32, act, env)
                    .await
                    .map_err(fe)?;
                let chosen =
                    pick_setup_candidate(&drive_c, &before, title, host, index, step).await?;
                let rel = prefix
                    .strip_prefix(&vars.game_dir)
                    .map_err(|_| f("the prefix must be inside the game directory".into()))?;
                vars.inputs.insert(
                    setup::EXE_INPUT.into(),
                    rel.join("drive_c").join(&chosen.path).to_string(),
                );
                if let Some(a) = chosen.arguments {
                    vars.inputs.insert(setup::ARGS_INPUT.into(), a);
                }
            }
            Step::PatchWineRegistry {
                prefix,
                key,
                name,
                value,
            } => {
                patch_registry(&p(prefix, vars)?, key, name, value).map_err(fe)?;
            }
            Step::CopyOrMerge { src, dst, merge } => {
                let (src, dst) = (p(src, vars)?, p(dst, vars)?);
                if !src.exists() {
                    return Err(f(format!("{src} does not exist")));
                }
                if !merge && dst.exists() {
                    return Err(f(format!("{dst} already exists")));
                }
                staging::merge_tree(&src, &dst).map_err(fe)?;
            }
            Step::MovePath { src, dst } => {
                let (src, mut dst) = (p(src, vars)?, p(dst, vars)?);
                if !src.exists() {
                    return Err(f(format!("{src} does not exist")));
                }
                if dst.is_dir() && src.is_file() {
                    dst = dst.join(src.file_name().unwrap_or("file"));
                }
                ensure_parent(&dst)?;
                // Fetched files are hard links to the download cache; renaming one into
                // the game would let the game's writes change the cached blob.
                let linked = std::fs::symlink_metadata(&src)
                    .is_ok_and(|m| m.is_file() && std::os::unix::fs::MetadataExt::nlink(&m) > 1);
                if linked || std::fs::rename(&src, &dst).is_err() {
                    staging::merge_tree(&src, &dst).map_err(fe)?;
                    if src.is_dir() {
                        std::fs::remove_dir_all(&src)?;
                    } else {
                        std::fs::remove_file(&src)?;
                    }
                }
            }
            Step::CreateDirectory { path } => std::fs::create_dir_all(p(path, vars)?)?,
            Step::WriteTextFile {
                path,
                content,
                append,
            } => {
                let (path, content) = (p(path, vars)?, content.render(vars).map_err(&f)?);
                ensure_parent(&path)?;
                if *append {
                    use std::io::Write;
                    let mut fh = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&path)?;
                    fh.write_all(content.as_bytes())?;
                } else {
                    std::fs::write(&path, content)?;
                }
            }
            Step::WriteIniOrJson {
                path,
                format,
                data,
                merge,
            } => {
                let path = p(path, vars)?;
                let files: Vec<String> = plan.files.iter().map(|x| x.id.clone()).collect();
                let inputs: Vec<String> = plan.inputs().iter().map(|x| x.to_string()).collect();
                let scope = crate::template::Scope {
                    files: &files,
                    inputs: &inputs,
                };
                let data = crate::template::render_json(data, &scope, vars).map_err(&f)?;
                match format {
                    ConfigFormat::Ini => write_ini(&path, &data, *merge)?,
                    ConfigFormat::Json => write_json(&path, &data, *merge)?,
                }
            }
            Step::ChmodExecutable { path } => {
                use std::os::unix::fs::PermissionsExt;
                let path = p(path, vars)?;
                let mode = std::fs::metadata(&path)
                    .map_err(|e| f(format!("{path}: {e}")))?
                    .permissions()
                    .mode();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode | 0o111))?;
            }
            Step::RunProgram {
                program,
                args,
                working_dir,
                env,
            } => {
                let prog = p(program, vars)?;
                let cwd = match working_dir {
                    Some(w) => p(w, vars)?,
                    None => vars.game_dir.clone(),
                };
                let mut child = tokio::process::Command::new(&prog)
                    .args(render_args(args, vars).map_err(&f)?)
                    .envs(merge_env(&plan.env, env, vars).map_err(&f)?)
                    .current_dir(&cwd)
                    .stdin(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| f(e.to_string()))?;
                let status = loop {
                    tokio::select! {
                        status = child.wait() => break status.map_err(|e| f(e.to_string()))?,
                        () = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                            if host.cancelled() {
                                let _ = child.kill().await;
                                return Err(SableError::Cancelled);
                            }
                        }
                    }
                };
                if !status.success() {
                    return Err(f(format!("{prog} exited with {status}")));
                }
            }
        }
    }
    Ok(())
}

async fn pick_setup_candidate(
    drive_c: &Utf8Path,
    before: &BTreeSet<Utf8PathBuf>,
    title: &str,
    host: &dyn InstallHost,
    index: usize,
    step: &Step,
) -> Result<setup::Candidate, SableError> {
    let fail = |message: String| SableError::InstallStepFailed {
        step: index + 1,
        label: step.label().to_lowercase(),
        message,
    };
    let found = setup::candidates(drive_c, before, title);
    if let Some(c) = setup::obvious(&found) {
        return Ok(c.clone());
    }
    if found.is_empty() {
        let msg =
            "the setup finished without installing a program; if it was closed early, run it again";
        return Err(fail(msg.into()));
    }
    let options: Vec<(String, String)> = found
        .iter()
        .take(8)
        .map(|c| {
            let name = c.path.file_name().unwrap_or_default();
            let dir = setup::windows_path(c.path.parent().unwrap_or(&c.path));
            let label = format!("{name} ({dir}, {} MB)", c.size / (1024 * 1024));
            (c.path.to_string(), label)
        })
        .collect();
    let pre = options.first().map(|(v, _)| v.as_str());
    let ans = host
        .choose(
            setup::EXE_INPUT,
            "Which program starts the game?",
            &options,
            pre,
        )
        .await?;
    found
        .into_iter()
        .find(|c| c.path.as_str() == ans)
        .ok_or_else(|| fail(format!("{ans} is not one of the offered programs")))
}

fn finalize_entry(plan: &InstallerPlan, vars: &Vars) -> Result<Installed, SableError> {
    let r = |t: &Option<Template>| {
        t.as_ref()
            .map(|t| t.render_path(vars).map_err(SableError::invalid))
            .transpose()
    };
    let mut args = plan.game.args.clone();
    if args.is_empty()
        && let Some(found) = vars.inputs.get(setup::ARGS_INPUT)
    {
        args = crate::lutris::split_args(found).map_err(SableError::invalid)?;
    }
    Ok(Installed {
        game_dir: vars.game_dir.clone(),
        executable: r(&plan.game.exe)?,
        args,
        working_dir: r(&plan.game.working_dir)?,
        prefix: r(&plan.game.prefix)?,
        inputs: vars.inputs.clone(),
    })
}

pub async fn execute(
    plan: &InstallerPlan,
    ctx: &ExecContext<'_>,
    host: &dyn InstallHost,
) -> Result<Installed, SableError> {
    if ctx.target.exists() {
        return Err(SableError::AlreadyExists {
            kind: "install directory".into(),
            id: ctx.target.to_string(),
        });
    }
    let staging = Staging::create(ctx.library, ctx.tx)?;
    let mut vars = Vars {
        game_dir: staging.game_dir.clone(),
        cache: staging.root.join("cache"),
        home: ctx.home.to_path_buf(),
        resolution: ctx.resolution,
        ..Vars::default()
    };
    std::fs::create_dir_all(&vars.cache)?;

    let outcome = async {
        run_steps(plan, ctx, host, &staging, &mut vars).await?;
        if host.cancelled() {
            return Err(SableError::Cancelled);
        }
        let staged = finalize_entry(plan, &vars)?;
        if let Some(exe) = &staged.executable
            && exe.starts_with(&staging.game_dir)
            && !exe.exists()
        {
            return Err(SableError::ExecutableMissing {
                path: exe.to_string(),
            });
        }
        ensure_parent(ctx.target)?;
        staging::rename_noreplace(&staging.game_dir, ctx.target)
    }
    .await;

    if let Err(err) = staging.remove() {
        tracing::warn!(%err, "cannot remove staging directory");
    }
    outcome?;
    vars.game_dir = ctx.target.to_path_buf();
    finalize_entry(plan, &vars)
}
