//! Settings drawer state and update logic.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

use iced::Task;
use sable_core::config::SandboxSpec;
use sable_core::{ConfigPatch, GameId, ResolvedConfig, SessionId, SnapshotId, WineTool};
use sable_ipc::client::{Client, ClientError};
use sable_ipc::{ConfigScopeRef, GpuSummary, Request, Response, RuntimeSummary};

use crate::app::{App, Message, ack_task, client_slug, err, update};
use crate::focus::Zone;
use crate::inspector::{self, Edit, Tab};
use crate::panels::{call_resp, pick_file, pick_folder};

fn insp_task<T: Send + 'static>(
    fut: impl Future<Output = T> + Send + 'static,
    f: impl FnOnce(T) -> InspectorMsg + Send + 'static,
) -> Task<Message> {
    Task::perform(fut, move |r| Message::Inspector(f(r)))
}

#[derive(Default)]
pub struct InspectorState {
    pub open: bool,
    pub tab: Tab,
    /// Game whose layer `patch` holds; edits are saved only while it is the game shown.
    pub game: Option<GameId>,
    /// Monotonic counter incremented on each persist so stale saves are ignored.
    pub save_seq: u64,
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
    pub sandbox_home: String,
    pub sandbox_ro: String,
    pub sandbox_rw: String,
    /// Text inputs edited locally that should not be overwritten by unrelated saves.
    pub dirty: HashSet<InspectorField>,
    pub hints: Vec<sable_core::diagnostics::Hint>,
    pub error: Option<String>,
    /// winetricks verbs being typed.
    pub winetricks: String,
    /// What removing the game would delete, while the user confirms.
    pub uninstall: Option<sable_ipc::UninstallPlan>,
    pub uninstall_slug: Option<String>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InspectorField {
    Prefix,
    SavePaths,
    PreLaunch,
    PostExit,
    Winetricks,
    SandboxHome,
    SandboxRo,
    SandboxRw,
}

#[derive(Clone, Copy, Debug)]
pub enum RemoveFlag {
    DeleteFiles,
    KeepInLibrary,
}

#[derive(Clone, Debug)]
pub enum InspectorMsg {
    Open,
    OpenTab(Tab),
    Close,
    Tab(Tab),
    Loaded(Result<Box<Loaded>, String>),
    Edit(Edit),
    Reset(String),
    Saved(GameId, u64, Result<Box<ResolvedConfig>, String>),
    EnvKey(String),
    EnvValue(String),
    EnvAdd,
    Field(InspectorField, String),
    PrefixSave,
    BrowsePrefix,
    PrefixPicked(GameId, Option<String>),
    SavePathsSave,
    HooksCommit,
    SandboxHomeSave,
    BrowseSandboxHome,
    SandboxHomePicked(GameId, Option<String>),
    SandboxBindsSave,
    BrowseSandboxRo,
    SandboxRoPicked(GameId, Option<String>),
    BrowseSandboxRw,
    SandboxRwPicked(GameId, Option<String>),
    Restore(SnapshotId),
    Report,
    ReportReady(Result<String, String>),
    Tool(WineTool),
    BrowseProgram,
    ProgramPicked(GameId, Option<String>),
    WinetricksRun,
    StopTool(SessionId),
    KillWineServer,
    AskRemove,
    RemovePlan(GameId, String, Result<sable_ipc::UninstallPlan, String>),
    RemoveFlag(RemoveFlag, bool),
    CancelRemove,
    ConfirmRemove,
    Removed(GameId, Result<(), String>),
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

fn current_game_id(app: &App) -> Option<GameId> {
    app.detail.as_ref().map(|d| d.game.id)
}

fn persist(app: &mut App) -> Task<Message> {
    let Some(game) = app.inspector.game else {
        return Task::none();
    };
    let Some((c, slug)) = client_slug(app).filter(|_| layer_loaded(app)) else {
        return Task::none();
    };
    app.inspector.save_seq = app.inspector.save_seq.wrapping_add(1);
    let seq = app.inspector.save_seq;
    let patch = app.inspector.patch.clone();
    insp_task(
        async move { save(c, slug, patch).await.map_err(err) },
        move |res| InspectorMsg::Saved(game, seq, res),
    )
}

pub fn resolved_sandbox(resolved: &ResolvedConfig) -> SandboxSpec {
    resolved.sandbox.value.clone().unwrap_or_default()
}

fn sync_text_fields(s: &mut InspectorState, respect_dirty: bool) {
    if !respect_dirty || !s.dirty.contains(&InspectorField::Prefix) {
        s.prefix = s
            .patch
            .prefix_path
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
    }
    if !respect_dirty || !s.dirty.contains(&InspectorField::SavePaths) {
        s.save_paths =
            inspector::save_paths_line(s.patch.save_paths.as_deref().unwrap_or_default());
    }
    let cmd = |h: &Option<sable_core::config::HookCommand>| {
        h.as_ref().map_or_else(String::new, inspector::hook_line)
    };
    if !respect_dirty || !s.dirty.contains(&InspectorField::PreLaunch) {
        s.pre_launch = cmd(&s.patch.pre_launch_cmd);
    }
    if !respect_dirty || !s.dirty.contains(&InspectorField::PostExit) {
        s.post_exit = cmd(&s.patch.post_exit_cmd);
    }
    if !respect_dirty || !s.dirty.contains(&InspectorField::SandboxHome) {
        s.sandbox_home = s
            .patch
            .sandbox_home
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
    }
    let sb = s
        .patch
        .sandbox
        .as_ref()
        .or_else(|| s.resolved.as_ref().and_then(|r| r.sandbox.value.as_ref()));
    if !respect_dirty || !s.dirty.contains(&InspectorField::SandboxRo) {
        s.sandbox_ro = sb
            .map(|x| inspector::utf8_paths_line(&x.extra_ro_binds))
            .unwrap_or_default();
    }
    if !respect_dirty || !s.dirty.contains(&InspectorField::SandboxRw) {
        s.sandbox_rw = sb
            .map(|x| inspector::utf8_paths_line(&x.extra_rw_binds))
            .unwrap_or_default();
    }
}

fn clear_dirty_for_reset(dirty: &mut HashSet<InspectorField>, field: &str) {
    match field {
        "prefix_path" => {
            dirty.remove(&InspectorField::Prefix);
        }
        "save_paths" => {
            dirty.remove(&InspectorField::SavePaths);
        }
        "pre_launch_cmd" => {
            dirty.remove(&InspectorField::PreLaunch);
        }
        "post_exit_cmd" => {
            dirty.remove(&InspectorField::PostExit);
        }
        "sandbox_home" => {
            dirty.remove(&InspectorField::SandboxHome);
        }
        "sandbox" => {
            dirty.remove(&InspectorField::SandboxRo);
            dirty.remove(&InspectorField::SandboxRw);
        }
        _ => {}
    }
}

fn append_path_line(current: &str, path: &str) -> String {
    let trimmed = current.trim();
    if trimmed.is_empty() {
        path.to_string()
    } else {
        format!("{trimmed}; {path}")
    }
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
        OpenTab(tab) => {
            app.inspector.tab = tab;
            return update_inspector(app, Open);
        }
        Close => {
            app.inspector.open = false;
            if matches!(app.zone, Zone::Inspector(_)) {
                app.zone = Zone::Inspect;
            }
        }
        Tab(tab) => {
            app.inspector.tab = tab;
            if let Zone::Inspector(i) = app.zone {
                let count = tab.switches().len();
                app.zone = if count == 0 {
                    Zone::Inspect
                } else {
                    Zone::Inspector(i.min(count - 1))
                };
            }
        }
        Loaded(Ok(loaded)) => {
            if current_game_id(app) != Some(loaded.game) {
                return Task::none();
            }
            let s = &mut app.inspector;
            s.game = Some(loaded.game);
            s.patch = loaded.patch.unwrap_or_default();
            s.resolved = Some(*loaded.resolved);
            s.runtimes = loaded.runtimes;
            s.gpus = loaded.gpus;
            s.dirty.clear();
            sync_text_fields(s, false);
        }
        Loaded(Err(e)) => app.inspector.error = Some(e),
        Saved(gid, seq, Err(e)) => {
            if app.inspector.game == Some(gid) && seq == app.inspector.save_seq {
                app.inspector.error = Some(e);
            }
        }
        Edit(_) | Reset(_) | PrefixSave | SavePathsSave | HooksCommit | SandboxHomeSave
        | SandboxBindsSave
            if !layer_loaded(app) => {}
        Edit(edit) => {
            inspector::apply(&mut app.inspector.patch, edit);
            return persist(app);
        }
        Reset(field) => {
            if app.inspector.patch.clear(&field) {
                clear_dirty_for_reset(&mut app.inspector.dirty, &field);
                return persist(app);
            }
        }
        Saved(gid, seq, Ok(resolved)) => {
            if app.inspector.game != Some(gid) || seq != app.inspector.save_seq {
                return Task::none();
            }
            app.inspector.resolved = Some(*resolved);
            app.inspector.error = None;
            sync_text_fields(&mut app.inspector, true);
            app.notice = Some(("Settings saved".into(), false));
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
        Field(f, v) => {
            app.inspector.dirty.insert(f);
            match f {
                InspectorField::Prefix => app.inspector.prefix = v,
                InspectorField::SavePaths => app.inspector.save_paths = v,
                InspectorField::PreLaunch => app.inspector.pre_launch = v,
                InspectorField::PostExit => app.inspector.post_exit = v,
                InspectorField::Winetricks => app.inspector.winetricks = v,
                InspectorField::SandboxHome => app.inspector.sandbox_home = v,
                InspectorField::SandboxRo => app.inspector.sandbox_ro = v,
                InspectorField::SandboxRw => app.inspector.sandbox_rw = v,
            }
        }
        PrefixSave => {
            app.inspector.dirty.remove(&InspectorField::Prefix);
            let prefix = app.inspector.prefix.clone();
            return update_inspector(app, Edit(inspector::Edit::Prefix(prefix)));
        }
        BrowsePrefix => {
            if let Some(gid) = current_game_id(app) {
                return insp_task(pick_folder("Choose Wine prefix folder"), move |p| {
                    PrefixPicked(gid, p)
                });
            }
        }
        PrefixPicked(gid, Some(path)) => {
            if current_game_id(app) != Some(gid) {
                return Task::none();
            }
            app.inspector.prefix = path.clone();
            app.inspector.dirty.remove(&InspectorField::Prefix);
            if layer_loaded(app) {
                return update_inspector(app, Edit(inspector::Edit::Prefix(path)));
            }
        }
        PrefixPicked(_, None) => {}
        SavePathsSave => {
            app.inspector.dirty.remove(&InspectorField::SavePaths);
            let paths = inspector::split_save_paths(&app.inspector.save_paths);
            return update_inspector(app, Edit(inspector::Edit::SavePaths(paths)));
        }
        HooksCommit => {
            app.inspector.dirty.remove(&InspectorField::PreLaunch);
            app.inspector.dirty.remove(&InspectorField::PostExit);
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
        SandboxHomeSave => {
            app.inspector.dirty.remove(&InspectorField::SandboxHome);
            let home = app.inspector.sandbox_home.clone();
            return update_inspector(app, Edit(inspector::Edit::SandboxHome(home)));
        }
        BrowseSandboxHome => {
            if let Some(gid) = current_game_id(app) {
                return insp_task(pick_folder("Choose sandbox home folder"), move |p| {
                    SandboxHomePicked(gid, p)
                });
            }
        }
        SandboxHomePicked(gid, Some(path)) => {
            if current_game_id(app) != Some(gid) {
                return Task::none();
            }
            app.inspector.sandbox_home = path.clone();
            app.inspector.dirty.remove(&InspectorField::SandboxHome);
            if layer_loaded(app) {
                return update_inspector(app, Edit(inspector::Edit::SandboxHome(path)));
            }
        }
        SandboxHomePicked(_, None) => {}
        SandboxBindsSave => {
            app.inspector.dirty.remove(&InspectorField::SandboxRo);
            app.inspector.dirty.remove(&InspectorField::SandboxRw);
            let base = app
                .inspector
                .resolved
                .as_ref()
                .map(resolved_sandbox)
                .unwrap_or_default();
            let ro = inspector::split_utf8_paths(&app.inspector.sandbox_ro);
            let rw = inspector::split_utf8_paths(&app.inspector.sandbox_rw);
            return update_inspector(app, Edit(inspector::Edit::SandboxBinds { ro, rw, base }));
        }
        BrowseSandboxRo => {
            if let Some(gid) = current_game_id(app) {
                return insp_task(pick_folder("Add read-only folder bind"), move |p| {
                    SandboxRoPicked(gid, p)
                });
            }
        }
        SandboxRoPicked(gid, Some(path)) => {
            if current_game_id(app) != Some(gid) {
                return Task::none();
            }
            app.inspector.sandbox_ro = append_path_line(&app.inspector.sandbox_ro, &path);
            app.inspector.dirty.insert(InspectorField::SandboxRo);
        }
        SandboxRoPicked(_, None) => {}
        BrowseSandboxRw => {
            if let Some(gid) = current_game_id(app) {
                return insp_task(pick_folder("Add read-write folder bind"), move |p| {
                    SandboxRwPicked(gid, p)
                });
            }
        }
        SandboxRwPicked(gid, Some(path)) => {
            if current_game_id(app) != Some(gid) {
                return Task::none();
            }
            app.inspector.sandbox_rw = append_path_line(&app.inspector.sandbox_rw, &path);
            app.inspector.dirty.insert(InspectorField::SandboxRw);
        }
        SandboxRwPicked(_, None) => {}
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
        ReportReady(Err(e)) => app.notice = Some((e, true)),
        RemovePlan(gid, _, Err(e)) | Removed(gid, Err(e)) => {
            if current_game_id(app) == Some(gid) {
                app.notice = Some((e, true));
            }
        }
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
            if let Some(gid) = current_game_id(app) {
                return insp_task(
                    pick_file("Choose a Windows program to run in this prefix"),
                    move |p| ProgramPicked(gid, p),
                );
            }
        }
        ProgramPicked(gid, Some(path)) => {
            if current_game_id(app) != Some(gid) {
                return Task::none();
            }
            return update_inspector(
                app,
                Tool(WineTool::Run {
                    path: path.into(),
                    args: Vec::new(),
                }),
            );
        }
        ProgramPicked(_, None) => {}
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
            if let (Some((c, game)), Some(gid)) = (client_slug(app), current_game_id(app)) {
                let slug = game.clone();
                return insp_task(
                    async move {
                        call_resp!(
                            c,
                            Request::InspectUninstall { game },
                            Response::UninstallPlan
                        )
                        .map_err(err)
                    },
                    move |res| RemovePlan(gid, slug, res),
                );
            }
        }
        RemovePlan(gid, slug, Ok(plan)) => {
            if current_game_id(app) != Some(gid) {
                return Task::none();
            }
            app.inspector.delete_files = false;
            app.inspector.keep_in_library = false;
            app.inspector.uninstall = Some(plan);
            app.inspector.uninstall_slug = Some(slug);
        }
        RemoveFlag(flag, on) => match flag {
            self::RemoveFlag::DeleteFiles => app.inspector.delete_files = on,
            self::RemoveFlag::KeepInLibrary => app.inspector.keep_in_library = on,
        },
        CancelRemove => {
            app.inspector.uninstall = None;
            app.inspector.uninstall_slug = None;
        }
        ConfirmRemove => {
            if let (Some(c), Some(gid), Some(game)) = (
                app.client.clone(),
                current_game_id(app),
                app.inspector.uninstall_slug.clone(),
            ) {
                let req = Request::RemoveGame {
                    game,
                    delete_files: app.inspector.delete_files,
                    keep_in_library: app.inspector.keep_in_library,
                };
                return insp_task(
                    async move { c.call(req).await.map(|_| ()).map_err(err) },
                    move |res| Removed(gid, res),
                );
            }
        }
        Removed(gid, Ok(())) => {
            let kept = app.inspector.keep_in_library;
            app.notice = Some((
                if kept {
                    "Uninstalled"
                } else {
                    "Removed from the library"
                }
                .into(),
                false,
            ));
            if current_game_id(app) == Some(gid) {
                app.inspector.uninstall = None;
                app.inspector.uninstall_slug = None;
                app.inspector.open = false;
                if !kept {
                    return update(app, Message::Back);
                }
            }
        }
    }
    Task::none()
}
