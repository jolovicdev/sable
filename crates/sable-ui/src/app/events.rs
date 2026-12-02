//! Live daemon event handling.

use iced::Task;
use sable_core::SessionState;
use sable_ipc::Event;

use crate::panels;

use super::{App, LOG_LINES, Message, load_detail_for, load_runtimes_task, request_games_refresh};

pub(super) fn on_event(app: &mut App, event: Event) -> Task<Message> {
    match event {
        Event::Session(info) => {
            let term = info.state.is_terminal();
            if term {
                app.sessions.remove(&info.id);
            } else {
                app.sessions.insert(info.id, info.clone());
            }
            if info.kind.is_game() {
                for g in app.games.iter_mut().filter(|g| g.id == info.game_id) {
                    g.running = (!term).then_some(info.state);
                }
                app.refilter();
            }
            if app
                .detail
                .as_ref()
                .is_some_and(|d| d.game.id == info.game_id)
                && (term || info.state == SessionState::Preparing)
                && let Some(c) = app.client.clone()
            {
                let det = load_detail_for(app, c.clone(), info.game_slug);
                return Task::batch([det, request_games_refresh(app, c)]);
            }
        }
        Event::Log { session, lines } => {
            let buf = app.logs.entry(session).or_default();
            for line in lines {
                if buf.len() == LOG_LINES {
                    buf.pop_front();
                }
                buf.push_back(line);
            }
        }
        Event::LibraryChanged { .. } => {
            if let Some(c) = app.client.clone() {
                return request_games_refresh(app, c);
            }
        }
        Event::Progress(p) => {
            panels::on_progress(app, &p);
            if p.finished {
                app.progress.remove(&p.task_id);
                let ok = p.error.is_none();
                if let Some(e) = p.error {
                    app.notice = Some((e, true));
                }
                if ok && let Some(c) = app.client.clone() {
                    return load_runtimes_task(c);
                }
            } else {
                app.progress.insert(p.task_id.clone(), p);
            }
        }
        Event::InstallDone {
            task_id,
            game,
            error,
        } => {
            panels::on_install_done(app, &task_id, game.clone(), error.clone());
            app.progress.remove(&task_id);
            app.notice = Some(match (game, error) {
                (Some(slug), _) => (format!("Installed {slug}"), false),
                (_, e) => (e.unwrap_or_else(|| "Install failed".into()), true),
            });
        }
        Event::InstallPrompt(prompt) => panels::on_install_prompt(app, prompt),
        Event::LogDropped { .. } => {}
    }
    Task::none()
}
