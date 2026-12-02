//! Task watching, interactive install prompts, and live session log following.

use std::process::ExitCode;

use sable_core::SessionState;
use sable_ipc::client::{Client, ClientError};
use sable_ipc::{Event, InstallPrompt, LogFilter, PromptKind, Request, SessionInfo, Subscription};

use crate::CliResult;
use crate::cli::absolute;
use crate::format::{print_line, print_progress};

pub enum TaskMode {
    Runtime,
    Install,
    Store,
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

pub async fn watch_task(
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

/// Streams a session's logs until it ends and returns its final record.
pub async fn follow(client: &Client, session: &SessionInfo) -> Result<SessionInfo, ClientError> {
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
pub fn exit_status(session: &SessionInfo) -> ExitCode {
    match (session.state, session.exit_code) {
        (SessionState::Exited, Some(code)) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        (SessionState::Exited, None) if session.failure_reason.is_none() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

pub async fn maybe_wait(client: &Client, session: &SessionInfo, wait: bool) -> CliResult {
    if !wait {
        return Ok(ExitCode::SUCCESS);
    }
    Ok(exit_status(&follow(client, session).await?))
}

#[cfg(test)]
mod tests {
    use sable_core::SessionId;

    use super::*;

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
