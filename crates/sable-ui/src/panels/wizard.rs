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
    Started(Result<String, String>),
    Added(Result<String, String>),
    Answer(Option<String>),
    AnswerText(String),
    Import(ImportSource),
}

fn install_task(client: Arc<Client>, source: InstallSource) -> Task<Message> {
    let req = InstallRequest {
        source,
        version: None,
        target_dir: None,
        inputs: Default::default(),
        files: Default::default(),
    };
    wiz_task(
        async move { client.install(req).await.map_err(err) },
        WizardMsg::Started,
    )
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
            let Some(c) = app.client.clone() else {
                return Task::none();
            };
            w.error = None;
            match w.kind {
                WizardKind::AddLocal => {
                    if w.path.trim().is_empty() || w.title.trim().is_empty() {
                        w.error = Some("Choose an executable and give the game a title".into());
                        return Task::none();
                    }
                    let spec = AddLocalGame {
                        title: w.title.trim().into(),
                        executable: w.path.trim().into(),
                        runner: if w.runner.is_empty() {
                            "linux-native".into()
                        } else {
                            w.runner.clone()
                        },
                        platform: None,
                        args: sable_installer_args(&w.args),
                        working_dir: None,
                        install_dir: None,
                    };
                    return wiz_task(
                        async move {
                            c.add_local_game(spec)
                                .await
                                .map(|d| d.game.slug)
                                .map_err(err)
                        },
                        Added,
                    );
                }
                WizardKind::Setup => {
                    let path = w.path.trim();
                    if path.is_empty() {
                        w.error = Some("Choose the setup program".into());
                        return Task::none();
                    }
                    let source = InstallSource::Setup {
                        path: path.into(),
                        title: Some(w.title.trim().to_string()).filter(|t| !t.is_empty()),
                        runner: Some(w.runner.clone()).filter(|r| r == "wine" || r == "proton-umu"),
                    };
                    return install_task(c, source);
                }
                WizardKind::InstallFile => {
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
                    return install_task(c, source);
                }
                WizardKind::Choose | WizardKind::Import => {}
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
