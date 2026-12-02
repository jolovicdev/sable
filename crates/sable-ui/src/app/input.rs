//! Keyboard shortcuts, deck-mode focus navigation, and gamepad input handling.

use iced::Task;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::scrollable;

use crate::focus::{self, Dir, Layout, Zone};
use crate::gamepad::Pad;
use crate::inspector::Tab as InspectorTab;
use crate::model::{self, GridWindow, Section};
use crate::panels::{ArtworkMsg, InspectorMsg, WizardMsg};

use super::update::update;
use super::{App, DetailTab, Message, Mode, is_installable_store, sync_deck_hero};

pub(super) fn on_key(app: &mut App, event: keyboard::Event) -> Task<Message> {
    let keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
        return Task::none();
    };
    let msg = match key.as_ref() {
        Key::Character("k") if modifiers.command() => Some(Message::PaletteOpen),
        Key::Character("f") if modifiers.command() && app.detail.is_none() => {
            app.section = Section::Library;
            return iced::widget::operation::focus(crate::view::LIBRARY_SEARCH_INPUT.clone());
        }
        Key::Character("n") if modifiers.command() => Some(Message::Wizard(WizardMsg::Open)),
        Key::Character("i") if modifiers.command() && app.detail.is_some() => {
            Some(Message::Inspector(InspectorMsg::Open))
        }
        Key::Named(Named::Escape) if app.palette.open => Some(Message::PaletteClose),
        Key::Named(Named::Escape) if app.wizard.open => Some(Message::Wizard(WizardMsg::Close)),
        Key::Named(Named::Escape) if app.artwork.open => Some(Message::Artwork(ArtworkMsg::Close)),
        Key::Named(Named::Escape) if app.inspector.open => {
            Some(Message::Inspector(InspectorMsg::Close))
        }
        Key::Named(Named::Escape) if !app.query.is_empty() && app.detail.is_none() => {
            Some(Message::ClearQuery)
        }
        Key::Named(Named::Escape) if app.detail.is_some() => Some(Message::Back),
        Key::Named(Named::ArrowDown) if app.palette.open => {
            app.palette.selected =
                (app.palette.selected + 1).min(app.palette.results.len().saturating_sub(1));
            None
        }
        Key::Named(Named::ArrowUp) if app.palette.open => {
            app.palette.selected = app.palette.selected.saturating_sub(1);
            None
        }
        Key::Named(Named::Enter) if app.palette.open => app
            .palette
            .results
            .get(app.palette.selected)
            .copied()
            .map(Message::PaletteRun),
        Key::Named(n)
            if app.mode == Mode::Deck
                && !app.palette.open
                && !app.wizard.open
                && !app.artwork.open =>
        {
            return match n {
                Named::ArrowUp => navigate(app, Dir::Up),
                Named::ArrowDown => navigate(app, Dir::Down),
                Named::ArrowLeft => navigate(app, Dir::Left),
                Named::ArrowRight => navigate(app, Dir::Right),
                Named::Enter => activate(app),
                Named::Backspace if app.inspector.open => {
                    update(app, Message::Inspector(InspectorMsg::Close))
                }
                Named::Backspace if app.detail.is_some() => update(app, Message::Back),
                _ => Task::none(),
            };
        }
        _ => None,
    };
    msg.map_or_else(Task::none, |m| update(app, m))
}

fn grid_metrics(app: &App) -> (f32, GridWindow) {
    let (scale, sidebar) = if app.mode == Mode::Deck {
        (crate::view::DECK_SCALE, 0.0)
    } else {
        (1.0, crate::view::SIDEBAR_WIDTH)
    };
    let usable = (app.window.width - sidebar - 56.0).max(1.0) / scale;
    (
        scale,
        model::grid_window(app.visible.len(), usable, 0.0, 1.0),
    )
}

/// What deck-mode navigation can reach on the current screen.
pub fn layout(app: &App) -> Layout {
    Layout {
        scope_items: model::deck_scopes().len(),
        grid_items: app.visible.len(),
        columns: grid_metrics(app).1.columns,
        tabs: DetailTab::ALL.len(),
        inspector_fields: if app.inspector.open {
            app.inspector.tab.switches().len()
        } else {
            0
        },
    }
}

fn navigate(app: &mut App, dir: Dir) -> Task<Message> {
    let l = layout(app);
    let from = match (app.detail.is_some(), app.zone) {
        (true, Zone::Inspector(i)) if app.inspector.open => Zone::Inspector(i),
        (true, z @ (Zone::Play | Zone::Inspect | Zone::Tab(_))) => z,
        (true, _) => Zone::Play,
        (false, z @ (Zone::Scope(_) | Zone::Grid(_))) => z,
        (false, _) => Zone::Grid(app.focus),
    };
    app.zone = focus::step(from, dir, &l);
    if let Zone::Grid(i) = app.zone {
        app.focus = i;
        let (scale, win) = grid_metrics(app);
        let row_h = win.row_height * scale;
        let top = (i / win.columns.max(1)) as f32 * row_h;
        let mut tasks = vec![sync_deck_hero(app)];
        if top < app.grid_offset || top + row_h > app.grid_offset + app.grid_height {
            let y = (top - (app.grid_height - row_h) / 2.0).max(0.0);
            app.grid_offset = y;
            tasks.push(iced::widget::operation::scroll_to(
                crate::view::GRID_ID.clone(),
                scrollable::AbsoluteOffset { x: 0.0, y },
            ));
        }
        return Task::batch(tasks);
    }
    Task::none()
}

fn activate(app: &mut App) -> Task<Message> {
    let msg = match app.zone {
        Zone::Grid(i) => app.visible.get(i).map(|&g| {
            app.zone = Zone::Play;
            Message::Open(app.games[g].slug.clone())
        }),
        Zone::Scope(i) => model::deck_scopes().get(i).cloned().map(Message::Filter),
        Zone::Play => app.detail.as_ref().and_then(|d| {
            if app.running_session(d.game.id).is_some() {
                Some(Message::Stop)
            } else if d.game.install_state == sable_core::InstallState::Installed {
                Some(Message::Play)
            } else if d.game.install_state == sable_core::InstallState::Uninstalled
                && (d.sources.iter().any(|s| is_installable_store(&s.provider))
                    || app
                        .games
                        .iter()
                        .find(|g| g.id == d.game.id)
                        .is_some_and(|g| g.providers.iter().any(|p| is_installable_store(p))))
            {
                Some(Message::StoreInstall(d.game.slug.clone()))
            } else {
                None
            }
        }),
        Zone::Inspect => Some(Message::Inspector(InspectorMsg::Open)),
        Zone::Tab(i) => DetailTab::ALL.get(i).copied().map(Message::Tab),
        Zone::Inspector(i) if app.inspector.open => {
            app.inspector.tab.switches().get(i).map(|&sw| {
                let on = app
                    .inspector
                    .resolved
                    .as_ref()
                    .is_some_and(|r| sw.resolved(r).0);
                Message::Inspector(InspectorMsg::Edit(
                    sw.edit(app.inspector.resolved.as_ref(), !on),
                ))
            })
        }
        Zone::Inspector(_) => None,
    };
    msg.map_or_else(Task::none, |m| update(app, m))
}

fn step_index(cur: usize, len: usize, next: bool) -> usize {
    if next {
        (cur + 1).min(len.saturating_sub(1))
    } else {
        cur.saturating_sub(1)
    }
}

pub(super) fn on_pad(app: &mut App, pad: Pad) -> Task<Message> {
    use Pad::*;
    match pad {
        Connected(family) => app.pad = Some(family),
        _ if !app.window_focused => return Task::none(),
        Guide => {
            let next = if app.mode == Mode::Deck {
                Mode::Grid
            } else {
                Mode::Deck
            };
            return update(app, Message::Mode(next));
        }
        _ if app.mode != Mode::Deck => {
            return update(app, Message::Mode(Mode::Deck));
        }
        Back if app.palette.open => return update(app, Message::PaletteClose),
        Back if app.wizard.open => return update(app, Message::Wizard(WizardMsg::Close)),
        Back if app.artwork.open => return update(app, Message::Artwork(ArtworkMsg::Close)),
        Back if app.inspector.open => return update(app, Message::Inspector(InspectorMsg::Close)),
        _ if app.palette.open || app.wizard.open || app.artwork.open => {}
        Up => return navigate(app, Dir::Up),
        Down => return navigate(app, Dir::Down),
        Left => return navigate(app, Dir::Left),
        Right => return navigate(app, Dir::Right),
        Confirm => return activate(app),
        Back if app.detail.is_some() => {
            app.zone = Zone::Grid(app.focus);
            return update(app, Message::Back);
        }
        Inspect if app.detail.is_some() => {
            return update(app, Message::Inspector(InspectorMsg::Open));
        }
        Inspect => {
            if let Some(g) = app.focused_game().cloned() {
                let msg = if app.running_session(g.id).is_some() {
                    Some(Message::StopGame(g.slug))
                } else if g.install_state == sable_core::InstallState::Installed {
                    Some(Message::LaunchGame(g.slug))
                } else if g.install_state == sable_core::InstallState::Uninstalled
                    && g.providers.iter().any(|p| is_installable_store(p))
                {
                    Some(Message::StoreInstall(g.slug))
                } else {
                    None
                };
                if let Some(msg) = msg {
                    return update(app, msg);
                }
            }
        }
        Search => return update(app, Message::PaletteOpen),
        PrevTab | NextTab if app.inspector.open => {
            let cur = InspectorTab::ALL
                .iter()
                .position(|t| *t == app.inspector.tab)
                .unwrap_or(0);
            let next = step_index(cur, InspectorTab::ALL.len(), pad == NextTab);
            app.zone = Zone::Inspector(0);
            return update(
                app,
                Message::Inspector(InspectorMsg::Tab(InspectorTab::ALL[next])),
            );
        }
        PrevTab | NextTab if app.detail.is_some() => {
            let cur = DetailTab::ALL
                .iter()
                .position(|t| *t == app.tab)
                .unwrap_or(0);
            let next = step_index(cur, DetailTab::ALL.len(), pad == NextTab);
            app.zone = Zone::Tab(next);
            return update(app, Message::Tab(DetailTab::ALL[next]));
        }
        PrevTab | NextTab => {
            let scopes = model::deck_scopes();
            let cur = scopes.iter().position(|f| *f == app.filter).unwrap_or(0);
            let next = step_index(cur, scopes.len(), pad == NextTab);
            app.zone = Zone::Scope(next);
            if let Some(f) = scopes.get(next).cloned() {
                return update(app, Message::Filter(f));
            }
        }
        Back => {}
    }
    Task::none()
}
