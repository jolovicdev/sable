//! Add-game and installer wizard state and update logic.

use std::future::Future;
use std::sync::Arc;

use iced::Task;
use sable_ipc::client::Client;
use sable_ipc::{
    AddLocalGame, ExecutableInfo, ImportSource, InstallPrompt, InstallRequest, InstallSource,
    PromptKind, Request, Response,
};

use crate::app::{App, Message, ack_task, err, import_task, load_detail_for, load_games};
use crate::panels::{call_resp, pick_file};

fn wiz_task<T: Send + 'static>(
    fut: impl Future<Output = T> + Send + 'static,
    f: fn(T) -> WizardMsg,
) -> Task<Message> {
    Task::perform(fut, move |r| Message::Wizard(f(r)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WizardKind {
    #[default]
    Choose,
    AddLocal,
    /// A Windows game's own setup program.
    Setup,
    InstallFile,
    Import,
}

#[derive(Default)]
pub struct WizardState {
    pub open: bool,
    pub kind: WizardKind,
    pub path: String,
    pub title: String,
    pub runner: String,
    pub args: String,
    pub detected: Option<ExecutableInfo>,
    pub task: Option<String>,
    pub progress: Option<String>,
    pub prompt: Option<InstallPrompt>,
    pub answer: String,
    pub error: Option<String>,
    pub done: Option<String>,
    /// Token identifying an in-flight import started from this wizard instance.
    pub import_token: Option<u64>,
    /// UAC-style "Lockout recommended" confirmation screen shown before running/adding a Windows `.exe`/`.msi`.
    pub lockout_prompt: bool,
    /// Defaults to `true` when the Lockout prompt opens; user must manually disable it to run unprotected.
    pub lockout_enabled: bool,
    /// Whether host X11 should be blocked inside Lockout (auto-enabled on Wayland sessions).
    pub lockout_block_x11: bool,
    /// Whether the game folder should be mounted read-only (defaults `false` for local `.exe`
    /// so portable games can save next to their executable, and `true` for setup installers).
    pub lockout_read_only_game_dir: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum WizardField {
    Path,
    Title,
    Runner,
    Args,
}

#[derive(Clone, Debug)]
pub enum WizardMsg {
    Open,
    Close,
    Cancel,
    Choose(WizardKind),
    Field(WizardField, String),
    Browse,
    Picked(Option<String>),
    Detected(Result<ExecutableInfo, String>),
    Submit,
    LockoutToggle(bool),
    LockoutBlockX11(bool),
    LockoutReadOnlyGameDir(bool),
    LockoutBack,
    LockoutConfirm,
    Started(Result<String, String>),
    Added(Result<String, String>),
    Answer(Option<String>),
    AnswerText(String),
    Import(ImportSource),
}

pub fn is_windows_executable(path: &str, runner: &str, detected: Option<&ExecutableInfo>) -> bool {
    if matches!(runner, "proton-umu" | "wine") {
        return true;
    }
    if detected.is_some_and(|i| i.kind.starts_with("windows") || i.installer.is_some()) {
        return true;
    }
    let lower = path.trim().to_ascii_lowercase();
    [".exe", ".msi", ".bat", ".cmd"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn wayland_available() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

fn client_display_env() -> std::collections::BTreeMap<String, String> {
    [
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "DISPLAY",
        "XAUTHORITY",
    ]
    .into_iter()
    .filter_map(|k| {
        std::env::var(k)
            .ok()
            .filter(|v| !v.is_empty())
            .map(|v| (k.to_string(), v))
    })
    .collect()
}

fn install_task(
    client: Arc<Client>,
    source: InstallSource,
    sandbox: Option<sable_core::config::SandboxSpec>,
) -> Task<Message> {
    let req = InstallRequest {
        source,
        version: None,
        target_dir: None,
        inputs: Default::default(),
        files: Default::default(),
        sandbox,
        display_env: client_display_env(),
    };
    wiz_task(
        async move { client.install(req).await.map_err(err) },
        WizardMsg::Started,
    )
}

fn submit_add_local(
    client: Arc<Client>,
    w: &WizardState,
    sandbox: Option<sable_core::config::SandboxSpec>,
) -> Task<Message> {
    let runner = if !w.runner.is_empty() {
        w.runner.clone()
    } else if is_windows_executable(&w.path, &w.runner, w.detected.as_ref()) {
        "proton-umu".into()
    } else {
        "linux-native".into()
    };
    let spec = AddLocalGame {
        title: w.title.trim().into(),
        executable: w.path.trim().into(),
        runner,
        platform: None,
        args: sable_installer_args(&w.args),
        working_dir: None,
        install_dir: None,
        sandbox,
    };
    wiz_task(
        async move {
            client
                .add_local_game(spec)
                .await
                .map(|d| d.game.slug)
                .map_err(err)
        },
        WizardMsg::Added,
    )
}

fn submit_setup(
    client: Arc<Client>,
    w: &WizardState,
    sandbox: Option<sable_core::config::SandboxSpec>,
) -> Task<Message> {
    let source = InstallSource::Setup {
        path: w.path.trim().into(),
        title: Some(w.title.trim().to_string()).filter(|t| !t.is_empty()),
        runner: Some(w.runner.clone()).filter(|r| r == "wine" || r == "proton-umu"),
    };
    install_task(client, source, sandbox)
}

pub fn update_wizard(app: &mut App, msg: WizardMsg) -> Task<Message> {
    use WizardMsg::*;
    let w = &mut app.wizard;
    match msg {
        // An install still running keeps its state: its prompts and progress come here.
        Open if w.task.is_some() && w.done.is_none() && w.error.is_none() => w.open = true,
        Open => {
            *w = WizardState {
                open: true,
                ..Default::default()
            }
        }
        Close => {
            w.open = false;
        }
        Cancel => {
            w.open = false;
            w.prompt = None;
            w.lockout_prompt = false;
            if let (Some(task_id), Some(c)) = (w.task.clone(), app.client.clone())
                && w.done.is_none()
                && w.error.is_none()
            {
                return ack_task(c, Request::CancelTask { task_id }, "Cancelling install");
            }
        }
        Choose(kind) => {
            w.open = true;
            w.kind = kind;
            w.error = None;
            w.lockout_prompt = false;
            if kind != WizardKind::Import {
                w.import_token = None;
                if w.task.is_none() {
                    w.progress = None;
                }
            }
        }
        Field(f, v) => match f {
            WizardField::Path => w.path = v,
            WizardField::Title => w.title = v,
            WizardField::Runner => w.runner = v,
            WizardField::Args => w.args = v,
        },
        Browse => {
            let title = match w.kind {
                WizardKind::AddLocal => "Choose the game executable",
                WizardKind::Setup => "Choose the setup program",
                _ => "Choose an installer script",
            };
            return wiz_task(pick_file(title), Picked);
        }
        // Browse in a file or disc prompt answers the prompt.
        Picked(Some(p)) if w.prompt.is_some() => w.answer = p,
        Picked(Some(p)) => {
            w.path = p.clone();
            if matches!(w.kind, WizardKind::AddLocal | WizardKind::Setup)
                && let Some(c) = app.client.clone()
            {
                return wiz_task(
                    async move {
                        call_resp!(
                            c,
                            Request::InspectExecutable { path: p.into() },
                            Response::Executable
                        )
                        .map_err(err)
                    },
                    Detected,
                );
            }
        }
        Picked(None) => {}
        Detected(Ok(info)) => {
            w.title = info.title.clone();
            w.runner = info.runner.clone();
            if info.installer.is_some() {
                w.kind = WizardKind::Setup;
            }
            w.detected = Some(info);
        }
        Detected(Err(e)) | Started(Err(e)) | Added(Err(e)) => w.error = Some(e),
        Submit => {
            w.error = None;
            match w.kind {
                WizardKind::AddLocal => {
                    if w.path.trim().is_empty() || w.title.trim().is_empty() {
                        w.error = Some("Choose an executable and give the game a title".into());
                        return Task::none();
                    }
                    if is_windows_executable(&w.path, &w.runner, w.detected.as_ref()) {
                        w.lockout_prompt = true;
                        w.lockout_enabled = true;
                        w.lockout_block_x11 = wayland_available();
                        // Default read_only_game_dir off for local .exe so portable games can save next to the exe.
                        w.lockout_read_only_game_dir = false;
                        return Task::none();
                    }
                    let Some(c) = app.client.clone() else {
                        return Task::none();
                    };
                    return submit_add_local(c, w, None);
                }
                WizardKind::Setup => {
                    if w.path.trim().is_empty() {
                        w.error = Some("Choose the setup program".into());
                        return Task::none();
                    }
                    w.lockout_prompt = true;
                    w.lockout_enabled = true;
                    w.lockout_block_x11 = wayland_available();
                    w.lockout_read_only_game_dir = true;
                    return Task::none();
                }
                WizardKind::InstallFile => {
                    let Some(c) = app.client.clone() else {
                        return Task::none();
                    };
                    let p = w.path.trim().to_string();
                    let source = match p.strip_prefix("lutris:") {
                        Some(slug) => InstallSource::Lutris(slug.into()),
                        None if !p.is_empty() => InstallSource::File(p.into()),
                        None => {
                            w.error =
                                Some("Choose an installer file or enter lutris:<slug>".into());
                            return Task::none();
                        }
                    };
                    return install_task(c, source, None);
                }
                WizardKind::Choose | WizardKind::Import => {}
            }
        }
        LockoutToggle(v) => {
            w.lockout_enabled = v;
        }
        LockoutBlockX11(v) => {
            w.lockout_block_x11 = v;
        }
        LockoutReadOnlyGameDir(v) => {
            w.lockout_read_only_game_dir = v;
        }
        LockoutBack => {
            w.lockout_prompt = false;
            w.error = None;
        }
        LockoutConfirm => {
            w.lockout_prompt = false;
            w.error = None;
            let Some(c) = app.client.clone() else {
                return Task::none();
            };
            let sandbox = w.lockout_enabled.then(|| {
                let mut sb = sable_core::config::SandboxSpec::lockout();
                sb.block_x11 = w.lockout_block_x11;
                sb.read_only_game_dir = w.lockout_read_only_game_dir;
                sb
            });
            match w.kind {
                WizardKind::AddLocal => return submit_add_local(c, w, sandbox),
                WizardKind::Setup => return submit_setup(c, w, sandbox),
                _ => {}
            }
        }
        Started(Ok(task)) => (w.task, w.progress) = (Some(task), Some("Starting".into())),
        Added(Ok(slug)) => {
            w.open = false;
            let title = w.title.clone();
            app.notice = Some((format!("Added {title}"), false));
            if let Some(c) = app.client.clone() {
                return Task::batch([load_games(c.clone()), load_detail_for(app, c, slug)]);
            }
        }
        AnswerText(t) => w.answer = t,
        Answer(answer) => {
            if let (Some(c), Some(task_id), Some(prompt)) =
                (app.client.clone(), w.task.clone(), w.prompt.take())
            {
                w.answer.clear();
                return ack_task(
                    c,
                    Request::AnswerPrompt {
                        task_id,
                        prompt_id: prompt.prompt_id,
                        answer,
                    },
                    "",
                );
            }
        }
        Import(source) => {
            if let Some(c) = app.client.clone() {
                app.import_seq = app.import_seq.wrapping_add(1);
                let token = app.import_seq;
                app.wizard.import_token = Some(token);
                app.wizard.error = None;
                app.wizard.progress = Some("Importing".into());
                return import_task(c, source, Some(token));
            }
        }
    }
    Task::none()
}

/// Splits wizard argument text the way installers do (quotes respected, Windows paths kept).
fn sable_installer_args(text: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote) = (Vec::new(), String::new(), None);
    for c in text.chars() {
        match (c, quote) {
            ('"' | '\'', None) => quote = Some(c),
            (q, Some(open)) if q == open => quote = None,
            (c, None) if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            (c, _) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Routes install events to the wizard when they belong to its task.
pub fn on_install_prompt(app: &mut App, prompt: InstallPrompt) {
    if app.wizard.task.as_deref() == Some(prompt.task_id.as_str()) {
        app.wizard.answer = match &prompt.kind {
            PromptKind::Choice { preselect, .. } => preselect.clone().unwrap_or_default(),
            _ => String::new(),
        };
        app.wizard.open = true;
        app.wizard.prompt = Some(prompt);
    }
}

pub fn on_install_done(app: &mut App, task: &str, game: Option<String>, error: Option<String>) {
    if app.wizard.task.as_deref() != Some(task) {
        return;
    }
    (app.wizard.progress, app.wizard.prompt) = (None, None);
    match (game, error) {
        (Some(slug), _) => app.wizard.done = Some(slug),
        (_, e) => app.wizard.error = Some(e.unwrap_or_else(|| "Install failed".into())),
    }
}

pub fn on_progress(app: &mut App, p: &sable_ipc::Progress) {
    if app.wizard.task.as_deref() == Some(p.task_id.as_str()) && !p.finished {
        app.wizard.progress = Some(p.label.clone());
    }
}
