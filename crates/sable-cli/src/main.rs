use std::collections::BTreeMap;
use std::process::ExitCode;

use camino::Utf8PathBuf;
use clap::{Args, Parser, Subcommand};
use sable_core::{ConfigPatch, SessionId, SessionState, WineTool};
use sable_ipc::client::{Client, ClientError};
use sable_ipc::{
    AddLocalGame, CheckStatus, ConfigScopeRef, Event, ImportSource, InstallPrompt, InstallRequest,
    InstallSource, LogFilter, LogLine, LogStream, Progress, PromptKind, Request, Response,
    RuntimeInstall, SessionInfo, Subscription,
};

type CliResult<T = ExitCode> = Result<T, Box<dyn std::error::Error>>;

macro_rules! rpc {
    ($client:expr, $req:expr => $variant:path) => {
        match $client.call($req).await? {
            $variant(v) => v,
            other => return Err(format!("unexpected response: {other:?}").into()),
        }
    };
}

/// Command-line client for the Sable game manager.
#[derive(Parser)]
#[command(name = "sable-cli", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct JsonOpt {
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct GameWait {
    game: String,
    #[arg(long, short)]
    wait: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Add an executable already on disk to the library.
    AddLocal {
        executable: Utf8PathBuf,
        #[arg(long)]
        title: String,
        /// Runner: linux-native, wine, proton-umu, steam, flatpak or emulator:<id>.
        #[arg(long, default_value = "linux-native")]
        runner: String,
        #[arg(long)]
        platform: Option<String>,
        #[arg(long)]
        working_dir: Option<Utf8PathBuf>,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// List games in the library.
    List(JsonOpt),
    /// Show one game.
    Show {
        game: String,
        #[arg(long)]
        json: bool,
    },
    /// Remove a game from the library. Its files stay unless --delete-files is given.
    Remove {
        game: String,
        #[arg(long)]
        delete_files: bool,
        #[arg(long)]
        keep_in_library: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Launch a game.
    Launch {
        game: String,
        #[arg(long)]
        target: Option<String>,
        #[arg(long, short)]
        wait: bool,
    },
    /// Stop a running game.
    Stop { game: String },
    /// Wine tools in a game's prefix.
    #[command(subcommand)]
    Wine(WineAction),
    /// Show daemon status and running sessions.
    Status(JsonOpt),
    /// Print the log of a game's latest session.
    Logs {
        game: String,
        #[arg(long, short)]
        follow: bool,
        #[arg(long, default_value_t = 200)]
        tail: u32,
    },
    /// Check the host for missing runtimes and kernel features.
    Doctor(JsonOpt),
    /// Manage Wine, Proton and umu runtimes.
    #[command(subcommand)]
    Runtime(RuntimeAction),
    /// Import games from other launchers without modifying them: lutris, heroic, steam or all.
    Import {
        #[arg(default_value = "all")]
        source: String,
    },
    /// Install a game from a sable.install.toml, Lutris .yml, Windows setup, or `lutris:<slug>`.
    Install {
        installer: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        runner: Option<String>,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        dir: Option<Utf8PathBuf>,
        #[arg(long = "input", value_name = "ID=VALUE")]
        inputs: Vec<String>,
        #[arg(long = "file", value_name = "ID=PATH")]
        files: Vec<String>,
    },
    /// Store accounts and libraries: gog, itch, epic, amazon.
    #[command(subcommand)]
    Store(StoreAction),
    /// Write a portable .sable bundle of a game.
    Export {
        game: String,
        #[arg(default_value = ".")]
        dest: Utf8PathBuf,
        #[arg(long)]
        with_files: bool,
    },
    /// Add the game in a .sable bundle to the library.
    ImportArchive {
        path: Utf8PathBuf,
        #[arg(long)]
        dir: Option<Utf8PathBuf>,
    },
    /// Show or change configuration.
    #[command(subcommand)]
    Config(ConfigAction),
    /// List Vulkan GPUs.
    Gpus,
    /// List emulator runners and whether they are installed.
    Emulators,
    /// Stop sabled. Running games keep running.
    Shutdown,
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Resolved settings of a game and the layer each one comes from.
    Show { game: String },
    /// Merge settings into a layer (`global`, `runner:<runner>`, or a game) as a JSON object.
    Set { scope: String, patch: String },
    /// Remove a setting from a layer so it is inherited again (`env.NAME` for variables).
    Reset { scope: String, field: String },
}

#[derive(Subcommand)]
enum StoreAction {
    /// Sign in. Without a code, prints the page to sign in on.
    Login { store: String, code: Option<String> },
    /// Add owned games to the library.
    Sync { store: String },
    /// Download and install a store game from the library.
    Install { game: String },
}

#[derive(Subcommand)]
enum WineAction {
    /// Wine configuration.
    Winecfg(GameWait),
    /// Registry editor.
    Regedit(GameWait),
    /// A Wine command prompt.
    Console(GameWait),
    /// Install Windows components with winetricks.
    Winetricks {
        game: String,
        #[arg(required = true)]
        verbs: Vec<String>,
        #[arg(long, short)]
        wait: bool,
    },
    /// Run a Windows program in the game's prefix.
    Run {
        game: String,
        program: Utf8PathBuf,
        #[arg(last = true)]
        args: Vec<String>,
        #[arg(long, short)]
        wait: bool,
    },
    /// Stop one running tool or game session.
    Stop { session: SessionId },
    /// Stop the prefix's wineserver and every Windows program in it.
    Kill {
        game: String,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum RuntimeAction {
    /// List installed runtimes.
    List,
    /// Download and install a runtime: `ge-proton` or `umu`.
    Install {
        kind: String,
        #[arg(long)]
        tag: Option<String>,
    },
}

enum TaskMode {
    Runtime,
    Install,
    Store,
}

fn scope_of(s: &str) -> ConfigScopeRef {
    match s {
        "global" => ConfigScopeRef::Global,
        s => match s.strip_prefix("runner:") {
            Some(r) => ConfigScopeRef::Runner(r.into()),
            None => ConfigScopeRef::Game(s.into()),
        },
    }
}

fn absolute(path: Utf8PathBuf) -> Utf8PathBuf {
    if path.is_absolute() {
        return path;
    }
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|d| Utf8PathBuf::from_path_buf(d).ok());
    cwd.map_or(path.clone(), |d| d.join(&path))
}

fn parse_kv(items: &[String]) -> CliResult<BTreeMap<String, String>> {
    items
        .iter()
        .map(|i| {
            i.split_once('=')
                .map(|(k, v)| (k.into(), v.into()))
                .ok_or_else(|| format!("{i:?} is not ID=VALUE").into())
        })
        .collect()
}

fn ask(prompt: &InstallPrompt) -> Option<String> {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        eprintln!(
            "{}: no answer given (pass it with --input or --file)",
            prompt.message
        );
        return None;
    }
    eprintln!("{}", prompt.message);
    if let PromptKind::Choice { options, preselect } = &prompt.kind {
        for (i, (v, label)) in options.iter().enumerate() {
            let mark = if preselect.as_deref() == Some(v) {
                " (default)"
            } else {
                ""
            };
            eprintln!("  {}. {label}{mark}", i + 1);
        }
        eprint!("Choice: ");
    } else {
        eprint!("Path: ");
    }
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok()?;
    let line = line.trim();
    match &prompt.kind {
        PromptKind::Choice { preselect, .. } if line.is_empty() => preselect.clone(),
        PromptKind::Choice { options, .. } => {
            let by_idx = line
                .parse::<usize>()
                .ok()
                .and_then(|n| options.get(n.checked_sub(1)?));
            by_idx
                .or_else(|| options.iter().find(|(v, _)| v == line))
                .map(|(v, _)| v.clone())
        }
        _ => (!line.is_empty()).then(|| absolute(line.into()).to_string()),
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let (mut v, mut u) = (bytes as f64, 0);
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn format_duration(s: i64) -> String {
    match (s / 3600, (s % 3600) / 60) {
        (0, 0) => format!("{s} s"),
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} h {m:02} min"),
    }
}

fn print_line(line: &LogLine) {
    if line.stream == LogStream::Stderr {
        eprintln!("{}", line.text);
    } else {
        println!("{}", line.text);
    }
}

fn print_progress(p: &Progress, show_rate: bool) {
    let rate = if show_rate {
        format!(" ({}/s)", human_bytes(p.bytes_per_second))
    } else {
        String::new()
    };
    let (d, lbl) = (human_bytes(p.bytes_done), &p.label);
    match (p.bytes_done, p.bytes_total) {
        (n, Some(t)) if n > 0 => eprint!("\r{lbl}: {d} of {}{rate}    ", human_bytes(t)),
        (n, None) if show_rate && n > 0 => eprint!("\r{lbl}: {d} of ?{rate}    "),
        _ => eprint!("\r{lbl}                    "),
    }
}

async fn watch_task(
    client: &Client,
    mut events: tokio::sync::mpsc::UnboundedReceiver<Event>,
    task: String,
    mode: TaskMode,
) -> CliResult {
    let cancellable = matches!(mode, TaskMode::Install);
    let mut cancelled = false;
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            _ = tokio::signal::ctrl_c(), if cancellable && !cancelled => {
                cancelled = true;
                eprintln!("\nCancelling the install");
                client.ack(Request::CancelTask { task_id: task.clone() }).await?;
                continue;
            }
        };
        let Some(event) = event else {
            return Err(ClientError::Disconnected.into());
        };
        match event {
            Event::Progress(p) if p.task_id == task => {
                if p.finished && matches!(mode, TaskMode::Runtime) {
                    eprintln!();
                    if let Some(err) = p.error {
                        return Err(err.into());
                    }
                    println!("{} done", p.label);
                    return Ok(ExitCode::SUCCESS);
                }
                if !p.finished {
                    print_progress(&p, !cancellable);
                }
            }
            Event::InstallPrompt(prompt) if prompt.task_id == task => {
                eprintln!();
                let prompt_id = prompt.prompt_id.clone();
                let answer = tokio::select! {
                    ans = tokio::task::spawn_blocking(move || ask(&prompt)) => ans.ok().flatten(),
                    _ = tokio::signal::ctrl_c() => None,
                };
                cancelled |= answer.is_none();
                let req = Request::AnswerPrompt {
                    task_id: task.clone(),
                    prompt_id,
                    answer,
                };
                client.ack(req).await?;
            }
            Event::InstallDone {
                task_id,
                game,
                error,
            } if task_id == task => {
                eprintln!();
                let verb = if cancellable {
                    "Installed as"
                } else {
                    "Installed"
                };
                return match (game, error) {
                    (Some(slug), _) => {
                        println!("{verb} {slug}");
                        Ok(ExitCode::SUCCESS)
                    }
                    (None, _) if cancelled => {
                        eprintln!("Install cancelled; nothing was kept");
                        Ok(ExitCode::FAILURE)
                    }
                    (None, Some(err)) => Err(format!("install failed: {err}").into()),
                    (None, None) => Ok(ExitCode::FAILURE),
                };
            }
            _ => {}
        }
    }
}

fn json<T: serde::Serialize>(value: &T) -> CliResult {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(ExitCode::SUCCESS)
}

/// Streams a session's logs until it ends and returns its final record.
async fn follow(client: &Client, session: &SessionInfo) -> Result<SessionInfo, ClientError> {
    let id = session.id;
    let mut events = client
        .subscribe(Subscription {
            logs: LogFilter::Session(id),
        })
        .await?;
    if !client.status().await?.sessions.iter().any(|s| s.id == id) {
        return client
            .get_game(session.game_slug.clone())
            .await?
            .sessions
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| ClientError::Unexpected(format!("session {id} has no record")));
    }
    while let Some(event) = events.recv().await {
        match event {
            Event::Log { session: s, lines } if s == id => lines.iter().for_each(print_line),
            Event::LogDropped { session: s, count } if s == id => {
                eprintln!("[sable] {count} lines omitted from the live stream (see the log file)");
            }
            Event::Session(info) if info.id == id && info.state.is_terminal() => {
                return Ok(info);
            }
            _ => {}
        }
    }
    Err(ClientError::Disconnected)
}

/// The game's own exit code, or failure when it did not exit normally.
fn exit_status(session: &SessionInfo) -> ExitCode {
    match (session.state, session.exit_code) {
        (SessionState::Exited, Some(code)) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        (SessionState::Exited, None) if session.failure_reason.is_none() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

async fn maybe_wait(client: &Client, session: &SessionInfo, wait: bool) -> CliResult {
    if !wait {
        return Ok(ExitCode::SUCCESS);
    }
    Ok(exit_status(&follow(client, session).await?))
}

async fn cmd_wine(client: &Client, action: WineAction) -> CliResult {
    let (game, tool, wait) = match action {
        WineAction::Kill { game, force } => {
            client
                .ack(Request::KillWineServer {
                    game: game.clone(),
                    force,
                })
                .await?;
            println!("Stopped the wineserver of {game}");
            return Ok(ExitCode::SUCCESS);
        }
        WineAction::Stop { session } => {
            client.ack(Request::StopSession { session }).await?;
            println!("Stopping session {session}");
            return Ok(ExitCode::SUCCESS);
        }
        WineAction::Winecfg(gw) => (gw.game, WineTool::Winecfg, gw.wait),
        WineAction::Regedit(gw) => (gw.game, WineTool::Regedit, gw.wait),
        WineAction::Console(gw) => (gw.game, WineTool::Console, gw.wait),
        WineAction::Winetricks { game, verbs, wait } => {
            (game, WineTool::Winetricks { verbs }, wait)
        }
        WineAction::Run {
            game,
            program,
            args,
            wait,
        } => (
            game,
            WineTool::Run {
                path: absolute(program),
                args,
            },
            wait,
        ),
    };
    let name = tool.name();
    let info = client.run_wine_tool(game, tool).await?;
    println!(
        "Started {name} for {} (session {})",
        info.game_title, info.id
    );
    maybe_wait(client, &info, wait).await
}

async fn cmd_store(client: &Client, action: StoreAction) -> CliResult {
    match action {
        StoreAction::Login { store, code: None } => {
            let req = Request::StoreLoginUrl {
                store: store.clone(),
            };
            match rpc!(client, req => Response::LoginUrl) {
                Some(url) => println!(
                    "Sign in at:\n  {url}\nthen run: sable-cli store login {store} <code or redirect URL>"
                ),
                None => {
                    client
                        .ack(Request::StoreLogin {
                            store,
                            code: String::new(),
                        })
                        .await?;
                    println!("Signed in");
                }
            }
        }
        StoreAction::Login {
            store,
            code: Some(code),
        } => {
            client
                .ack(Request::StoreLogin {
                    store: store.clone(),
                    code,
                })
                .await?;
            println!("Signed in to {store}");
        }
        StoreAction::Sync { store } => {
            let s = rpc!(client, Request::StoreSync { store } => Response::Imported);
            println!(
                "{} new games, {} already in the library",
                s.added.len(),
                s.unchanged
            );
        }
        StoreAction::Install { game } => {
            let events = client.subscribe(Subscription::default()).await?;
            let task = rpc!(client, Request::StoreInstall { game } => Response::Task);
            return watch_task(client, events, task, TaskMode::Store).await;
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn edit_config(
    client: &Client,
    scope: &str,
    f: impl FnOnce(ConfigPatch) -> CliResult<ConfigPatch>,
) -> CliResult<()> {
    let scope = scope_of(scope);
    let req = Request::GetConfig {
        scope: scope.clone(),
    };
    let patch = f(rpc!(client, req => Response::Config).unwrap_or_default())?;
    client.ack(Request::SetConfig { scope, patch }).await?;
    Ok(())
}

/// Applies a JSON patch to a configuration layer. Map fields (`env`, `dll_overrides`,
/// `runner_options`) gain or replace the entries the patch names; any other field is
/// replaced whole.
fn merge_patch(current: &ConfigPatch, patch: &str) -> CliResult<ConfigPatch> {
    const MAP_FIELDS: [&str; 3] = ["env", "dll_overrides", "runner_options"];
    let mut merged = serde_json::to_value(current)?;
    let update: serde_json::Value =
        serde_json::from_str(patch).map_err(|e| format!("the patch is not valid JSON: {e}"))?;
    let (Some(dst), Some(src)) = (merged.as_object_mut(), update.as_object()) else {
        return Err("the patch must be a JSON object".into());
    };
    for (key, value) in src {
        match (dst.get_mut(key), value) {
            (Some(serde_json::Value::Object(have)), serde_json::Value::Object(add))
                if MAP_FIELDS.contains(&key.as_str()) =>
            {
                have.extend(add.clone());
            }
            _ => {
                dst.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(serde_json::from_value(merged)?)
}

async fn cmd_config(client: &Client, action: ConfigAction) -> CliResult {
    match action {
        ConfigAction::Show { game } => {
            let req = Request::ResolveConfig { game, target: None };
            let val = serde_json::to_value(&*rpc!(client, req => Response::ResolvedConfig))?;
            let fields = val.as_object().ok_or("resolved config is not an object")?;
            let row = |lbl: &str, e: &serde_json::Value| {
                println!(
                    "{lbl:<32} {:<40} {}",
                    e["value"],
                    e["source"].as_str().unwrap_or_default()
                );
            };
            for (name, entry) in fields {
                if matches!(name.as_str(), "env" | "dll_overrides" | "runner_options") {
                    for (k, e) in entry.as_object().into_iter().flatten() {
                        row(&format!("{name}.{k}"), e);
                    }
                } else if !entry["value"].is_null() {
                    row(name, entry);
                }
            }
        }
        ConfigAction::Set { scope, patch } => {
            edit_config(client, &scope, |current| merge_patch(&current, &patch)).await?;
            println!("Saved");
        }
        ConfigAction::Reset { scope, field } => {
            edit_config(client, &scope, |mut cur| {
                if !cur.clear(&field) {
                    return Err(format!("{field} is not set in that layer").into());
                }
                Ok(cur)
            })
            .await?;
            println!("Reset {field}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn run(cli: Cli) -> CliResult {
    let client = Client::connect_or_spawn().await?;
    match cli.command {
        Command::AddLocal {
            executable,
            title,
            runner,
            platform,
            working_dir,
            args,
        } => {
            let spec = AddLocalGame {
                title,
                executable: absolute(executable),
                runner,
                platform,
                args,
                working_dir,
                install_dir: None,
            };
            let detail = client.add_local_game(spec).await?;
            println!("Added {} as {}", detail.game.title, detail.game.slug);
        }
        Command::List(opt) => {
            let games = client.list_games().await?;
            if opt.json {
                return json(&games);
            }
            for g in games {
                let st = g.running.map_or_else(String::new, |s| format!("  [{s}]"));
                let d = format_duration(g.playtime_seconds);
                println!(
                    "{:<32} {:<40} {d:>12}  {}{st}",
                    g.slug, g.title, g.runner_kind
                );
            }
        }
        Command::Show {
            game,
            json: as_json,
        } => {
            let detail = client.get_game(game).await?;
            if as_json {
                return json(&detail);
            }
            let g = &detail.game;
            print!(
                "{} ({})\n  runner     {}\n  platform   {}\n  state      {}\n",
                g.title, g.slug, g.runner_kind, g.platform, g.install_state
            );
            if let Some(dir) = &g.install_dir {
                println!("  directory  {dir}");
            }
            println!("  played     {}", format_duration(g.playtime_seconds));
            for t in &detail.targets {
                println!(
                    "  target     {}: {} {}",
                    t.name,
                    t.executable,
                    t.args.join(" ")
                );
            }
            for s in detail.sessions.iter().take(5) {
                let d = format_duration(s.duration_seconds);
                println!("  session    {} {} {d}", s.id, s.state);
            }
        }
        Command::Remove {
            game,
            delete_files,
            keep_in_library,
            dry_run,
        } => {
            let req = if dry_run {
                Request::InspectUninstall { game }
            } else {
                Request::RemoveGame {
                    game,
                    delete_files,
                    keep_in_library,
                }
            };
            let plan = rpc!(client, req => Response::UninstallPlan);
            let del = delete_files || dry_run;
            for (lbl, item) in [("Files", &plan.files), ("Prefix", &plan.prefix)] {
                let Some(item) = item else { continue };
                let verdict = match (&item.reason, del) {
                    (Some(r), _) => format!("kept: {r}"),
                    (None, true) if dry_run => "would be deleted".into(),
                    (None, true) => "deleted".into(),
                    (None, false) => "kept".into(),
                };
                println!(
                    "{lbl:<7} {} ({}) {verdict}",
                    item.path,
                    human_bytes(item.bytes)
                );
            }
            if dry_run && plan.running {
                println!("{} is running; stop it first", plan.title);
            } else if !dry_run && keep_in_library {
                println!("{} stays in the library as not installed", plan.title);
            } else if !dry_run {
                println!("Removed {} from the library", plan.title);
            }
        }
        Command::Launch { game, target, wait } => {
            let info = client.launch(game, target).await?;
            println!("Launched {} (session {})", info.game_title, info.id);
            return maybe_wait(&client, &info, wait).await;
        }
        Command::Stop { game } => {
            client.ack(Request::Stop { game: game.clone() }).await?;
            println!("Stopping {game}");
        }
        Command::Wine(action) => return cmd_wine(&client, action).await,
        Command::Status(opt) => {
            let s = client.status().await?;
            if opt.json {
                return json(&s);
            }
            let up = format_duration(i64::try_from(s.uptime_seconds).unwrap_or(0));
            println!(
                "sabled {} (pid {}, up {up}), {} games, {} supervision",
                s.version, s.pid, s.game_count, s.supervisor_backend
            );
            if s.sessions.is_empty() {
                println!("Nothing running");
            }
            for sess in s.sessions {
                let el = format_duration(sable_core::time::unix_now() - sess.started_at);
                let what = match &sess.kind {
                    sable_core::records::SessionKind::Game => sess.game_title.clone(),
                    sable_core::records::SessionKind::Tool(n) => {
                        format!("{} ({n})", sess.game_title)
                    }
                };
                println!(
                    "  {what:<32} {:<13} {el:<10} {}",
                    sess.state.as_str(),
                    sess.id
                );
            }
        }
        Command::Logs {
            game,
            follow: f,
            tail,
        } => {
            client
                .logs(game.clone(), None, tail)
                .await?
                .iter()
                .for_each(print_line);
            if f {
                let (status, detail) = (client.status().await?, client.get_game(game).await?);
                if let Some(live) = status.sessions.iter().find(|s| s.game_id == detail.game.id) {
                    follow(&client, live).await?;
                }
            }
        }
        Command::Doctor(opt) => {
            let report = client.doctor().await?;
            if opt.json {
                return json(&report);
            }
            let mut failed = false;
            for c in &report.checks {
                let mark = match c.status {
                    CheckStatus::Pass => "ok  ",
                    CheckStatus::Warn => "warn",
                    CheckStatus::Fail => {
                        failed = true;
                        "FAIL"
                    }
                    CheckStatus::Info => "info",
                };
                println!("{mark}  {:<32} {}", c.title, c.detail);
                if let Some(hint) = &c.hint
                    && c.status != CheckStatus::Pass
                {
                    println!("      {hint}");
                }
            }
            if failed {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Runtime(RuntimeAction::List) => {
            for r in client.runtimes().await? {
                let m = if r.managed { "  (managed)" } else { "" };
                println!("{:<40} {:<13} {}{m}", r.id, r.kind, r.path);
            }
        }
        Command::Runtime(RuntimeAction::Install { kind, tag }) => {
            let what = match kind.as_str() {
                "ge-proton" => RuntimeInstall::GeProton { tag },
                "umu" => RuntimeInstall::Umu,
                other => {
                    return Err(
                        format!("unknown runtime {other:?}; expected ge-proton or umu").into(),
                    );
                }
            };
            let events = client.subscribe(Subscription::default()).await?;
            let task = client.install_runtime(what).await?;
            return watch_task(&client, events, task, TaskMode::Runtime).await;
        }
        Command::Import { source } => {
            let sources = match source.as_str() {
                "all" => vec![
                    ImportSource::Lutris,
                    ImportSource::Heroic,
                    ImportSource::Steam,
                ],
                "lutris" => vec![ImportSource::Lutris],
                "heroic" => vec![ImportSource::Heroic],
                "steam" => vec![ImportSource::Steam],
                other => return Err(format!("unknown import source {other:?}").into()),
            };
            let s = client.import(sources).await?;
            s.added.iter().for_each(|t| println!("Added {t}"));
            println!(
                "{} added, {} updated, {} already up to date",
                s.added.len(),
                s.updated,
                s.unchanged
            );
            s.warnings.iter().for_each(|w| eprintln!("warning: {w}"));
        }
        Command::Install {
            installer,
            title,
            runner,
            version,
            dir,
            inputs,
            files,
        } => {
            let (inputs, files) = (parse_kv(&inputs)?, parse_kv(&files)?);
            let path = absolute(Utf8PathBuf::from(&installer));
            let is_setup = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("msi"));
            let source = match installer.strip_prefix("lutris:") {
                Some(slug) => InstallSource::Lutris(slug.into()),
                None if is_setup => InstallSource::Setup {
                    path,
                    title,
                    runner,
                },
                None => InstallSource::File(path),
            };
            let events = client.subscribe(Subscription::default()).await?;
            let files = files
                .into_iter()
                .map(|(k, v)| (k, absolute(v.into())))
                .collect();
            let req = InstallRequest {
                source,
                version,
                target_dir: dir.map(absolute),
                inputs,
                files,
            };
            let task = client.install(req).await?;
            return watch_task(&client, events, task, TaskMode::Install).await;
        }
        Command::Store(action) => return cmd_store(&client, action).await,
        Command::Export {
            game,
            dest,
            with_files,
        } => {
            let req = Request::Export {
                game,
                dest: absolute(dest),
                include_files: with_files,
            };
            println!("Wrote {}", rpc!(client, req => Response::Text));
        }
        Command::ImportArchive { path, dir } => {
            let req = Request::ImportArchive {
                path: absolute(path),
                install_dir: dir.map(absolute),
            };
            let d = rpc!(client, req => Response::Game);
            println!("Added {} as {}", d.game.title, d.game.slug);
        }
        Command::Config(action) => return cmd_config(&client, action).await,
        Command::Gpus => {
            for g in client.gpus().await? {
                let (vram, bus) = (human_bytes(g.vram_bytes), g.pci_bus.unwrap_or_default());
                let (id, dev) = (
                    format!("{:04x}:{:04x}", g.vendor_id, g.device_id),
                    &g.device_type,
                );
                println!(
                    "{:<40} {id}  {dev:<14} driver {}  {vram}  {bus}",
                    g.name, g.driver_version
                );
            }
        }
        Command::Emulators => {
            for e in client.emulators().await? {
                let loc = e.installed.as_deref().unwrap_or("not installed");
                println!(
                    "{:<16} {:<16} {:<28} {loc}",
                    e.id,
                    e.display_name,
                    e.platforms.join(",")
                );
            }
        }
        Command::Shutdown => {
            client.ack(Request::Shutdown).await?;
            println!("sabled is shutting down");
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(code) => code,
        Err(err) => {
            eprintln!("sable-cli: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use sable_core::EnvOp;

    use super::*;

    #[test]
    fn config_patches_add_map_entries_and_replace_other_fields() {
        let first = merge_patch(
            &ConfigPatch::default(),
            r#"{"env": {"A": {"op": "set", "value": "1"}}, "gamemode": true}"#,
        )
        .unwrap();
        let second = merge_patch(
            &first,
            r#"{"env": {"B": {"op": "unset"}}, "gamemode": false}"#,
        )
        .unwrap();
        assert_eq!(
            second.env,
            [
                ("A".to_string(), EnvOp::set("1")),
                ("B".to_string(), EnvOp::Unset)
            ]
            .into()
        );
        assert_eq!(second.gamemode, Some(false));
        assert!(merge_patch(&second, "[1]").is_err());
    }

    fn session(state: SessionState, exit_code: Option<i32>, reason: Option<&str>) -> SessionInfo {
        SessionInfo {
            id: SessionId::new(),
            game_id: sable_core::GameId::new(),
            kind: Default::default(),
            game_slug: "game".into(),
            game_title: "Game".into(),
            state,
            started_at: 0,
            ended_at: Some(1),
            duration_seconds: 1,
            exit_code,
            failure_reason: reason.map(str::to_string),
            log_path: "/dev/null".into(),
            pid: None,
            cgroup_unit: None,
        }
    }

    #[test]
    fn waiting_reports_the_game_exit_status() {
        let code = |s: &SessionInfo| format!("{:?}", exit_status(s));
        assert_eq!(
            code(&session(SessionState::Exited, Some(3), None)),
            format!("{:?}", ExitCode::from(3))
        );
        assert_eq!(
            code(&session(SessionState::Exited, Some(0), None)),
            format!("{:?}", ExitCode::SUCCESS)
        );
        assert_eq!(
            code(&session(
                SessionState::Exited,
                None,
                Some("terminated by signal 9")
            )),
            format!("{:?}", ExitCode::FAILURE)
        );
        assert_eq!(
            code(&session(SessionState::Failed, None, Some("x"))),
            format!("{:?}", ExitCode::FAILURE)
        );
    }
}
