//! State and updates of the provenance inspector and the add/install wizard.

use std::future::Future;
use std::sync::Arc;

use iced::Task;
use sable_core::{ConfigPatch, GameId, ResolvedConfig, SessionId, SnapshotId, WineTool};
use sable_ipc::client::{Client, ClientError};
use sable_ipc::{
    AddLocalGame, ConfigScopeRef, ExecutableInfo, GpuSummary, ImportSource, InstallPrompt,
    InstallRequest, InstallSource, PromptKind, Request, Response, RuntimeSummary,
};

use crate::app::{
    App, Message, ack_task, client_slug, err, import_task, load_detail, load_games, update,
};
use crate::inspector::{self, Edit, Tab};

macro_rules! call_resp {
    ($client:expr, $req:expr, $pat:path) => {
        match $client.call($req).await {
            Ok($pat(v)) => Ok(v),
            Ok(other) => Err(ClientError::Unexpected(format!("{other:?}"))),
            Err(e) => Err(e),
        }
    };
}

fn insp_task<T: Send + 'static>(
    fut: impl Future<Output = T> + Send + 'static,
    f: fn(T) -> InspectorMsg,
) -> Task<Message> {
    Task::perform(fut, move |r| Message::Inspector(f(r)))
}

fn wiz_task<T: Send + 'static>(
    fut: impl Future<Output = T> + Send + 'static,
    f: fn(T) -> WizardMsg,
) -> Task<Message> {
    Task::perform(fut, move |r| Message::Wizard(f(r)))
}

#[derive(Default)]
pub struct InspectorState {
    pub open: bool,
    pub tab: Tab,
    /// Game whose layer `patch` holds; edits are saved only while it is the game shown.
    pub game: Option<GameId>,
    /// The game layer as stored.
    pub patch: ConfigPatch,
    pub resolved: Option<ResolvedConfig>,
    pub runtimes: Vec<RuntimeSummary>,
    pub gpus: Vec<GpuSummary>,
    pub env_key: String,
    pub env_value: String,
    pub prefix: String,
    pub save_paths: String,
    pub pre_launch: String,
    pub post_exit: String,
    pub hints: Vec<sable_core::diagnostics::Hint>,
    pub error: Option<String>,
    /// winetricks verbs being typed.
    pub winetricks: String,
    /// What removing the game would delete, while the user confirms.
    pub uninstall: Option<sable_ipc::UninstallPlan>,
    pub delete_files: bool,
    pub keep_in_library: bool,
}

/// Everything the inspector shows, loaded in one round trip.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub game: GameId,
    pub patch: Option<ConfigPatch>,
    pub resolved: Box<ResolvedConfig>,
    pub runtimes: Vec<RuntimeSummary>,
    pub gpus: Vec<GpuSummary>,
}

#[derive(Clone, Copy, Debug)]
pub enum InspectorField {
    Prefix,
    SavePaths,
    PreLaunch,
    PostExit,
    Winetricks,
}

#[derive(Clone, Copy, Debug)]
pub enum RemoveFlag {
    DeleteFiles,
    KeepInLibrary,
}

#[derive(Clone, Debug)]
pub enum InspectorMsg {
    Open,
    Close,
    Tab(Tab),
    Loaded(Result<Box<Loaded>, String>),
    Edit(Edit),
    Reset(String),
    Saved(Result<Box<ResolvedConfig>, String>),
    EnvKey(String),
    EnvValue(String),
    EnvAdd,
    Field(InspectorField, String),
    HooksCommit,
    Restore(SnapshotId),
    Report,
    ReportReady(Result<String, String>),
    Tool(WineTool),
    BrowseProgram,
    ProgramPicked(Option<String>),
    WinetricksRun,
    StopTool(SessionId),
    KillWineServer,
    AskRemove,
    RemovePlan(Result<sable_ipc::UninstallPlan, String>),
    RemoveFlag(RemoveFlag, bool),
    CancelRemove,
    ConfirmRemove,
    Removed(Result<(), String>),
}

async fn resolve(client: &Client, game: String) -> Result<Box<ResolvedConfig>, ClientError> {
    call_resp!(
        client,
        Request::ResolveConfig { game, target: None },
        Response::ResolvedConfig
    )
}

async fn load(client: Arc<Client>, game: GameId, slug: String) -> Result<Box<Loaded>, ClientError> {
    let scope = ConfigScopeRef::Game(slug.clone());
    let patch = call_resp!(client, Request::GetConfig { scope }, Response::Config)?;
    let resolved = resolve(&client, slug).await?;
    Ok(Box::new(Loaded {
        game,
        patch,
        resolved,
        runtimes: client.runtimes().await?,
        gpus: client.gpus().await?,
    }))
}

async fn save(
    client: Arc<Client>,
    slug: String,
    patch: ConfigPatch,
) -> Result<Box<ResolvedConfig>, ClientError> {
    client
        .ack(Request::SetConfig {
            scope: ConfigScopeRef::Game(slug.clone()),
            patch,
        })
        .await?;
    resolve(&client, slug).await
}

/// Whether the inspector holds the layer of the game being shown.
fn layer_loaded(app: &App) -> bool {
    app.inspector.game.is_some() && app.inspector.game == app.detail.as_ref().map(|d| d.game.id)
}

fn persist(app: &App) -> Task<Message> {
    let Some((c, slug)) = client_slug(app).filter(|_| layer_loaded(app)) else {
        return Task::none();
    };
    let patch = app.inspector.patch.clone();
    insp_task(
        async move { save(c, slug, patch).await.map_err(err) },
        InspectorMsg::Saved,
    )
}

fn sync_text_fields(s: &mut InspectorState) {
    s.prefix = s
        .patch
        .prefix_path
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    s.save_paths = inspector::save_paths_line(s.patch.save_paths.as_deref().unwrap_or_default());
    let cmd = |h: &Option<sable_core::config::HookCommand>| {
        h.as_ref().map_or_else(String::new, inspector::hook_line)
    };
    s.pre_launch = cmd(&s.patch.pre_launch_cmd);
    s.post_exit = cmd(&s.patch.post_exit_cmd);
}

pub fn update_inspector(app: &mut App, msg: InspectorMsg) -> Task<Message> {
    use InspectorMsg::*;
    match msg {
        Open => {
            app.inspector.open = true;
            app.inspector.error = None;
            app.inspector.hints = app
                .log_session()
                .and_then(|s| app.logs.get(&s.id))
                .map(|l| sable_core::diagnostics::crash_hints(l.iter().map(|x| x.text.as_str())))
                .unwrap_or_default();
            if let (Some((c, slug)), Some(d)) = (client_slug(app), &app.detail) {
                let game = d.game.id;
                return insp_task(
                    async move { load(c, game, slug).await.map_err(err) },
                    Loaded,
                );
            }
        }
        Close => app.inspector.open = false,
        Tab(tab) => app.inspector.tab = tab,
        Loaded(Ok(loaded)) => {
            if app.detail.as_ref().map(|d| d.game.id) != Some(loaded.game) {
                return Task::none();
            }
            let s = &mut app.inspector;
            s.game = Some(loaded.game);
            s.patch = loaded.patch.unwrap_or_default();
            s.resolved = Some(*loaded.resolved);
            s.runtimes = loaded.runtimes;
            s.gpus = loaded.gpus;
            sync_text_fields(s);
        }
        Loaded(Err(e)) | Saved(Err(e)) => app.inspector.error = Some(e),
        Edit(_) | Reset(_) | HooksCommit if !layer_loaded(app) => {}
        Edit(edit) => {
            inspector::apply(&mut app.inspector.patch, edit);
            return persist(app);
        }
        Reset(field) => {
            if app.inspector.patch.clear(&field) {
                sync_text_fields(&mut app.inspector);
                return persist(app);
            }
        }
        Saved(Ok(resolved)) => {
            app.inspector.resolved = Some(*resolved);
            app.inspector.error = None;
        }
        EnvKey(k) => app.inspector.env_key = k,
        EnvValue(v) => app.inspector.env_value = v,
        EnvAdd => {
            let (k, v) = (
                std::mem::take(&mut app.inspector.env_key),
                std::mem::take(&mut app.inspector.env_value),
            );
            if !k.trim().is_empty() {
                return update_inspector(app, Edit(inspector::Edit::EnvSet(k, v)));
            }
        }
        Field(f, v) => match f {
            InspectorField::Prefix => app.inspector.prefix = v,
            InspectorField::SavePaths => app.inspector.save_paths = v,
            InspectorField::PreLaunch => app.inspector.pre_launch = v,
            InspectorField::PostExit => app.inspector.post_exit = v,
            InspectorField::Winetricks => app.inspector.winetricks = v,
        },
        HooksCommit => {
            inspector::apply(
                &mut app.inspector.patch,
                inspector::Edit::PreLaunch(app.inspector.pre_launch.clone()),
            );
            inspector::apply(
                &mut app.inspector.patch,
                inspector::Edit::PostExit(app.inspector.post_exit.clone()),
            );
            return persist(app);
        }
        Restore(snapshot) => {
            if let Some(c) = app.client.clone() {
                return ack_task(
                    c,
                    Request::RestoreSnapshot { snapshot },
                    "Save snapshot restored",
                );
            }
        }
        Report => {
            if let Some((c, game)) = client_slug(app) {
                return insp_task(
                    async move {
                        call_resp!(c, Request::DiagnosticReport { game }, Response::Text)
                            .map_err(err)
                    },
                    ReportReady,
                );
            }
        }
        ReportReady(Ok(text)) => {
            app.notice = Some(("Diagnostic report copied".into(), false));
            return iced::clipboard::write(text);
        }
        ReportReady(Err(e)) | RemovePlan(Err(e)) | Removed(Err(e)) => app.notice = Some((e, true)),
        Tool(tool) => {
            if let Some((c, game)) = client_slug(app) {
                return Task::perform(
                    async move {
                        let name = tool.name();
                        c.run_wine_tool(game, tool)
                            .await
                            .map(|_| format!("Started {name}"))
                            .map_err(err)
                    },
                    Message::Done,
                );
            }
        }
        BrowseProgram => {
            return insp_task(
                pick_file("Choose a Windows program to run in this prefix"),
                ProgramPicked,
            );
        }
        ProgramPicked(Some(path)) => {
            return update_inspector(
                app,
                Tool(WineTool::Run {
                    path: path.into(),
                    args: Vec::new(),
                }),
            );
        }
        ProgramPicked(None) => {}
        WinetricksRun => {
            let verbs: Vec<String> = app
                .inspector
                .winetricks
                .split_whitespace()
                .map(str::to_string)
                .collect();
            if !verbs.is_empty() {
                return update_inspector(app, Tool(WineTool::Winetricks { verbs }));
            }
        }
        StopTool(session) => {
            if let Some(c) = app.client.clone() {
                return ack_task(c, Request::StopSession { session }, "Stopping");
            }
        }
        KillWineServer => {
            if let Some((c, game)) = client_slug(app) {
                return ack_task(
                    c,
                    Request::KillWineServer { game, force: false },
                    "Stopped the prefix's wineserver",
                );
            }
        }
        AskRemove => {
            if let Some((c, game)) = client_slug(app) {
                return insp_task(
                    async move {
                        call_resp!(
                            c,
                            Request::InspectUninstall { game },
                            Response::UninstallPlan
                        )
                        .map_err(err)
                    },
                    RemovePlan,
                );
            }
        }
        RemovePlan(Ok(plan)) => {
            app.inspector.delete_files = false;
            app.inspector.keep_in_library = false;
            app.inspector.uninstall = Some(plan);
        }
        RemoveFlag(flag, on) => match flag {
            self::RemoveFlag::DeleteFiles => app.inspector.delete_files = on,
            self::RemoveFlag::KeepInLibrary => app.inspector.keep_in_library = on,
        },
        CancelRemove => app.inspector.uninstall = None,
        ConfirmRemove => {
            if let Some((c, game)) = client_slug(app) {
                let req = Request::RemoveGame {
                    game,
                    delete_files: app.inspector.delete_files,
                    keep_in_library: app.inspector.keep_in_library,
                };
                return insp_task(
                    async move { c.call(req).await.map(|_| ()).map_err(err) },
                    Removed,
                );
            }
        }
        Removed(Ok(())) => {
            let kept = app.inspector.keep_in_library;
            app.inspector.uninstall = None;
            app.inspector.open = false;
            app.notice = Some((
                if kept {
                    "Uninstalled"
                } else {
                    "Removed from the library"
                }
                .into(),
                false,
            ));
            if !kept {
                return update(app, Message::Back);
            }
        }
    }
    Task::none()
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

async fn pick_file(title: &str) -> Option<String> {
    let req = ashpd::desktop::file_chooser::SelectedFiles::open_file()
        .title(title)
        .modal(true);
    let resp = req.send().await.ok()?.response().ok()?;
    resp.uris()
        .first()?
        .to_file_path()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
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
        Choose(kind) => (w.kind, w.error) = (kind, None),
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
            app.notice = Some((format!("Added {}", w.title), false));
            if let Some(c) = app.client.clone() {
                return Task::batch([load_games(c.clone()), load_detail(c, slug)]);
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
                w.progress = Some("Importing".into());
                return import_task(c, source);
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
