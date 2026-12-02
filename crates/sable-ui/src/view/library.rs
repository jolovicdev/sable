//! Desktop library toolbar, Continue Playing strip, virtualized cover grid, and list view.

use iced::Alignment::{self, Center};
use iced::Length::{Fill, FillPortion};
use iced::widget::{
    Space, button, column, container, image, mouse_area, responsive, row, stack, text, text_input,
};
use iced::{Color, Element, padding};
use sable_core::{InstallState, SessionState};
use sable_ipc::GameSummary;

use crate::app::{App, Message, Mode};
use crate::focus::Zone;
use crate::format;
use crate::icons;
use crate::model::{self, Filter, GRID_GAP, Scope, Section, Sort};
use crate::panels::{WizardKind, WizardMsg};
use crate::theme::*;

use super::{
    DECK_SCALE, GRID_ID, LIBRARY_SEARCH_INPUT, TOP_BAR, dot_badge, dropdown, hairline, heading,
    icon_label, img_handle, meta, num, primary_store_id, primary_store_label, sbtn, t, vscroll,
};

fn filter_title(app: &App) -> String {
    match &app.filter {
        Filter::Scope(Scope::All) => "All games".into(),
        Filter::Scope(Scope::Installed) => "Installed".into(),
        Filter::Scope(Scope::Favorites) => "Favorites".into(),
        Filter::Scope(Scope::RecentlyPlayed) => "Recent".into(),
        Filter::Scope(Scope::Running) => "Running".into(),
        Filter::Store(s) => format::store_label(s).into(),
        Filter::Category(c) => c.clone(),
    }
}

fn library_toolbar(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let title = text(filter_title(app))
        .size(SIZE_PAGE_TITLE)
        .font(UI_SEMIBOLD)
        .color(TEXT);
    let count = num(format!("{} games", app.visible.len())).color(TEXT_MUTED);

    let search_input = text_input("Search games...", &app.query)
        .id(LIBRARY_SEARCH_INPUT.clone())
        .on_input(Message::Query)
        .size(SIZE_BODY)
        .font(UI)
        .padding([7, 4])
        .width(Fill)
        .style(bare_input);
    let search_clear: Element<'_, Message> = if app.query.is_empty() {
        Space::new().width(0).into()
    } else {
        button(icons::x(13.0, TEXT_MUTED))
            .padding([4, 4])
            .style(btn_style(Btn::Quiet(false)))
            .on_press(Message::ClearQuery)
            .into()
    };
    let search_box = container(
        row![icons::search(14.0, TEXT_MUTED), search_input, search_clear]
            .spacing(6)
            .align_y(Center),
    )
    .width(260)
    .padding([0, 10])
    .style(panel(Some(SURFACE), (BORDER, 1.0, 8.0), None));

    let sort_options: Vec<String> = Sort::ALL.iter().map(|s| s.label().to_string()).collect();
    let sort_pick = dropdown(
        sort_options,
        Some(app.sort.label().to_string()),
        accent,
        |lbl| {
            let s = Sort::ALL
                .iter()
                .find(|s| s.label() == lbl)
                .copied()
                .unwrap_or(Sort::Recent);
            Message::Sort(s)
        },
    )
    .padding([7, 12])
    .width(120);

    let seg = [
        (
            icons::grid(
                15.0,
                if app.mode == Mode::Grid {
                    TEXT
                } else {
                    TEXT_MUTED
                },
            ),
            "Grid",
            Mode::Grid,
        ),
        (
            icons::list(
                15.0,
                if app.mode == Mode::List {
                    TEXT
                } else {
                    TEXT_MUTED
                },
            ),
            "List",
            Mode::List,
        ),
    ]
    .into_iter()
    .fold(row![].spacing(2), |r, (ico, lbl, m)| {
        let active = app.mode == m;
        let b = button(
            row![ico, t(lbl).font(if active { UI_MEDIUM } else { UI })]
                .spacing(6)
                .align_y(Center),
        )
        .padding([6, 10])
        .style(btn_style(Btn::Segment(active)))
        .on_press(Message::Mode(m));
        r.push(b)
    });
    let seg_wrap = container(seg)
        .padding(3)
        .style(panel(Some(SURFACE), (BORDER, 1.0, 8.0), None));

    let add_fg = on_accent(accent);
    let add_btn = button(icon_label(icons::plus(14.0, add_fg), "Add game", add_fg))
        .padding([8, 14])
        .style(btn_style(Btn::Primary(accent)))
        .on_press(Message::Wizard(WizardMsg::Open));

    let bar = row![
        row![title, count].spacing(12).align_y(Center),
        Space::new().width(Fill),
        search_box,
        sort_pick,
        seg_wrap,
        add_btn,
    ]
    .spacing(12)
    .align_y(Center);

    container(bar)
        .height(TOP_BAR)
        .width(Fill)
        .padding([0, 28])
        .align_y(Center)
        .into()
}

fn continue_playing_strip(app: &App) -> Option<Element<'_, Message>> {
    let show = app.section == Section::Library
        && app.filter == Filter::Scope(Scope::All)
        && app.query.trim().is_empty()
        && !app.continue_playing.is_empty();
    if !show {
        return None;
    }
    let accent = app.accent();
    let cards = app
        .continue_playing
        .iter()
        .fold(row![].spacing(14), |r, &idx| {
            let g = &app.games[idx];
            let running = app.running_session(g.id).is_some();
            let thumb: Element<'_, Message> = match &g.cover {
                Some(m) => container(
                    image(img_handle(&m.path))
                        .width(44)
                        .height(66)
                        .content_fit(iced::ContentFit::Cover)
                        .border_radius(6.0),
                )
                .width(44)
                .height(66)
                .clip(true)
                .into(),
                None => container(icons::gamepad(18.0, TEXT_SUBTLE))
                    .width(44)
                    .height(66)
                    .align_x(Center)
                    .align_y(Center)
                    .style(box_bg(Some(SURFACE_ALT), 6.0))
                    .into(),
            };
            let store_id = primary_store_id(&g.providers);
            let store_tint = mix(icons::store_color(store_id), TEXT_MUTED, 0.25);
            let sub: Element<'_, Message> = if running {
                row![dot_badge(RUNNING), meta("Running now").color(RUNNING)]
                    .spacing(5)
                    .align_y(Center)
                    .into()
            } else {
                row![
                    icons::store_icon(store_id, 11.0, store_tint),
                    num(format::playtime(g.playtime_seconds)),
                ]
                .spacing(5)
                .align_y(Center)
                .into()
            };
            let info = column![
                t(format::clip(&g.title, 20)).font(UI_MEDIUM).color(TEXT),
                sub,
            ]
            .spacing(4)
            .width(Fill);
            let action_btn = if running {
                button(icons::stop(14.0, ERROR))
                    .padding([8, 10])
                    .style(btn_style(Btn::Danger))
                    .on_press(Message::StopGame(g.slug.clone()))
            } else {
                button(icons::play(14.0, on_accent(accent)))
                    .padding([8, 10])
                    .style(btn_style(Btn::Primary(accent)))
                    .on_press(Message::LaunchGame(g.slug.clone()))
            };
            let open_area = mouse_area(row![thumb, info].spacing(12).align_y(Center).width(Fill))
                .on_press(Message::Open(g.slug.clone()))
                .interaction(iced::mouse::Interaction::Pointer);

            let card = container(
                row![open_area, action_btn]
                    .spacing(10)
                    .align_y(Center)
                    .width(Fill),
            )
            .padding([10, 12])
            .width(FillPortion(1))
            .style(surface_card());
            r.push(card)
        });

    Some(
        column![heading("Continue playing"), cards]
            .spacing(10)
            .width(Fill)
            .into(),
    )
}

/// Cover art with hover lift and optional hover Play/Stop pill overlay.
fn cover<'a>(
    app: &App,
    g: &GameSummary,
    w: f32,
    h: f32,
    focused: bool,
    lift: f32,
) -> Element<'a, Message> {
    let art: Element<'a, Message> = match &g.cover {
        Some(m) => image(img_handle(&m.path))
            .width(w)
            .height(h)
            .content_fit(iced::ContentFit::Cover)
            .border_radius(10.0)
            .opacity(0.92 + 0.08 * lift)
            .scale(1.0 + 0.03 * lift)
            .into(),
        None => container(
            t(g.title.clone())
                .font(UI_MEDIUM)
                .color(TEXT_MUTED)
                .align_x(Center),
        )
        .width(w)
        .height(h)
        .padding(16)
        .align_x(Center)
        .align_y(Center)
        .into(),
    };

    let running = app.running_session(g.id).is_some();
    let show_overlay = g.install_state == InstallState::Installed && (lift > 0.05 || running);
    let art_layer: Element<'a, Message> = if show_overlay {
        let play_btn = if running {
            button(icons::stop(14.0, ERROR))
                .padding([10, 10])
                .style(btn_style(Btn::PlayPill))
                .on_press(Message::StopGame(g.slug.clone()))
        } else {
            button(icons::play(14.0, TEXT))
                .padding([10, 10])
                .style(btn_style(Btn::PlayPill))
                .on_press(Message::LaunchGame(g.slug.clone()))
        };
        let overlay = container(play_btn)
            .width(w)
            .height(h)
            .padding(10)
            .align_x(Alignment::End)
            .align_y(Alignment::End);
        stack![art, overlay].into()
    } else {
        art
    };

    let sh = Some((
        0.28 + 0.34 * lift,
        0.0,
        6.0 + 10.0 * lift,
        14.0 + 22.0 * lift,
    ));
    let b = (white(0.08 + 0.16 * lift), 1.0, 10.0);
    let framed = container(art_layer)
        .width(w)
        .height(h)
        .clip(true)
        .style(panel(Some(SURFACE), b, sh));
    let ring = if focused {
        app.accent()
    } else {
        Color::TRANSPARENT
    };
    container(framed)
        .padding(4)
        .style(panel(None, (ring, 3.0, 13.0), None))
        .into()
}

fn caption_status<'a>(app: &App, g: &GameSummary) -> Element<'a, Message> {
    let store_id = primary_store_id(&g.providers);
    let store_tint = mix(icons::store_color(store_id), TEXT_MUTED, 0.25);
    let left: Element<'a, Message> = if let Some(state) = g.running {
        let elapsed = app
            .sessions
            .values()
            .find(|s| s.game_id == g.id && s.kind.is_game())
            .map(|s| format::elapsed((app.now - s.started_at).max(0)))
            .unwrap_or_default();
        let label = match state {
            SessionState::Running => "Running",
            SessionState::Draining | SessionState::PostExit => "Closing",
            _ => "Starting",
        };
        row![dot_badge(RUNNING), meta(label).color(RUNNING), num(elapsed)]
            .spacing(6)
            .align_y(Center)
            .into()
    } else if g.install_state == InstallState::Installing {
        row![dot_badge(WARN), meta("Installing").color(WARN)]
            .spacing(6)
            .align_y(Center)
            .into()
    } else if g.install_state == InstallState::Installed {
        row![
            icons::store_icon(store_id, 12.0, store_tint),
            num(format::playtime(g.playtime_seconds)),
        ]
        .spacing(5)
        .align_y(Center)
        .into()
    } else {
        row![
            icons::store_icon(store_id, 12.0, TEXT_SUBTLE),
            meta("Not installed").color(TEXT_SUBTLE),
        ]
        .spacing(5)
        .align_y(Center)
        .into()
    };

    let mut right = row![].spacing(6).align_y(Center);
    if g.sandbox_enabled {
        right = right.push(icons::shield(11.0, SANDBOX));
    }
    if let Some(tier) = &g.protondb_tier {
        right = right.push(
            container(Space::new().width(6).height(6))
                .style(box_bg(Some(protondb_color(tier)), 3.0)),
        );
    }

    row![left, Space::new().width(Fill), right]
        .align_y(Center)
        .width(Fill)
        .into()
}

fn card<'a>(app: &App, index: usize, w: f32, h: f32, scale: f32) -> Element<'a, Message> {
    let g = &app.games[index];
    let lift = app.lift(g.id);
    let focused = app.mode == Mode::Deck
        && matches!(app.zone, Zone::Grid(i) if app.visible.get(i) == Some(&index));
    let title = t(format::clip(&g.title, (w / 8.5) as usize))
        .font(UI_MEDIUM)
        .size(if scale > 1.0 { 16.0 } else { SIZE_BODY })
        .color(mix(TEXT, TEXT, lift));
    let cap = container(column![title, caption_status(app, g)].spacing(3)).padding([0, 4]);
    mouse_area(
        column![cover(app, g, w - 8.0, h - 8.0, focused, lift), cap]
            .spacing(10)
            .width(w),
    )
    .on_enter(Message::Hover(g.id, true))
    .on_exit(Message::Hover(g.id, false))
    .on_press(Message::Open(g.slug.clone()))
    .interaction(iced::mouse::Interaction::Pointer)
    .into()
}

fn empty_state<'a>(app: &App) -> Element<'a, Message> {
    if !app.games_loaded {
        return container(meta("Connecting to sabled..."))
            .width(Fill)
            .height(Fill)
            .align_x(Center)
            .align_y(Center)
            .into();
    }
    if app.games.is_empty() {
        let accent = app.accent();
        let onb_card =
            |icon: Element<'a, Message>, title: &'static str, desc: &'static str, msg: Message| {
                button(
                    column![
                        container(icon)
                            .padding(10)
                            .style(box_bg(Some(Color { a: 0.14, ..accent }), 8.0)),
                        text(title).size(SIZE_HEADING).font(UI_SEMIBOLD).color(TEXT),
                        meta(desc),
                    ]
                    .spacing(10),
                )
                .width(260)
                .padding(20)
                .style(btn_style(Btn::Surface))
                .on_press(msg)
            };
        let cards = row![
            onb_card(
                icons::store(20.0, accent),
                "Import libraries",
                "Scan Steam, Lutris, and Heroic libraries without moving your files.",
                Message::Section(Section::Stores),
            ),
            onb_card(
                icons::package(20.0, accent),
                "Install setup.exe",
                "Run a Windows game installer inside an isolated Wine prefix.",
                Message::Wizard(WizardMsg::Choose(WizardKind::Setup)),
            ),
            onb_card(
                icons::key(20.0, accent),
                "Connect stores",
                "Sign in to GOG, itch.io, Epic, or SteamGridDB to sync and fetch artwork.",
                Message::Section(Section::Stores),
            ),
        ]
        .spacing(16);

        return container(
            column![
                text("Your library is empty")
                    .size(SIZE_PAGE_TITLE)
                    .font(UI_SEMIBOLD)
                    .color(TEXT),
                meta("Add a local game, run an installer, or import from an existing launcher."),
                Space::new().height(12),
                cards,
            ]
            .spacing(10)
            .align_x(Center),
        )
        .width(Fill)
        .height(Fill)
        .align_x(Center)
        .align_y(Center)
        .into();
    }

    let clear_btn = sbtn("Reset filters", [8, 14], Message::ResetFilters);
    container(
        column![
            text("No games match this filter")
                .size(SIZE_HEADING)
                .font(UI_SEMIBOLD)
                .color(TEXT),
            clear_btn,
        ]
        .spacing(12)
        .align_x(Center),
    )
    .width(Fill)
    .height(Fill)
    .align_x(Center)
    .align_y(Center)
    .into()
}

pub(super) fn grid(app: &App) -> Element<'_, Message> {
    if app.visible.is_empty() {
        return empty_state(app);
    }
    let scale = if app.mode == Mode::Deck {
        DECK_SCALE
    } else {
        1.0
    };
    responsive(move |size| {
        let win = model::grid_window(
            app.visible.len(),
            (size.width - 56.0) / scale,
            app.grid_offset / scale,
            size.height / scale,
        );
        let row_h = win.row_height * scale;
        let mut col = column![];
        if app.mode != Mode::Deck
            && let Some(strip) = continue_playing_strip(app)
        {
            col = col.push(strip).push(Space::new().height(24));
        }
        col = col.push(Space::new().height(row_h * win.first_row as f32));
        for r in win.first_row..win.last_row {
            let start = r * win.columns;
            let end = (start + win.columns).min(app.visible.len());
            let (cw, ch) = (win.card_width * scale, win.card_height * scale);
            let cards = app.visible[start..end]
                .iter()
                .fold(row![].spacing(GRID_GAP * scale), |row, &idx| {
                    row.push(card(app, idx, cw, ch, scale))
                });
            col = col.push(container(cards).height(row_h));
        }
        col = col.push(Space::new().height(row_h * (win.total_rows - win.last_row) as f32));
        let pad = padding::top(8).left(28).right(28).bottom(28);
        vscroll(container(col).padding(pad))
            .id(GRID_ID.clone())
            .on_scroll(Message::GridScrolled)
            .width(Fill)
            .into()
    })
    .into()
}

fn list_view(app: &App) -> Element<'_, Message> {
    if app.visible.is_empty() {
        return empty_state(app);
    }
    let accent = app.accent();
    let header_cell = |s: &'static str, portion: u16| {
        text(s)
            .size(SIZE_SM)
            .font(UI_MEDIUM)
            .color(TEXT_SUBTLE)
            .width(FillPortion(portion))
    };
    let header = row![
        header_cell("Title", 6),
        header_cell("Runner", 2),
        header_cell("ProtonDB", 2),
        header_cell("Achievements", 2),
        header_cell("Playtime", 2),
        header_cell("Last played", 2),
        Space::new().width(86),
    ]
    .spacing(12)
    .padding([10, 14])
    .align_y(Center);

    let row_h = 62.0;
    let last =
        (((app.grid_offset + app.grid_height) / row_h).ceil() as usize + 10).min(app.visible.len());
    let first = ((app.grid_offset / row_h).floor() as usize)
        .saturating_sub(10)
        .min(last);
    let mut body = column![Space::new().height(row_h * first as f32)];

    for &i in &app.visible[first..last] {
        let g = &app.games[i];
        let running = app.running_session(g.id).is_some();
        let store_id = primary_store_id(&g.providers);
        let store_tint = mix(icons::store_color(store_id), TEXT_MUTED, 0.25);
        let store = primary_store_label(&g.providers);
        let thumb: Element<'_, Message> = match &g.cover {
            Some(m) => container(
                image(img_handle(&m.path))
                    .width(34)
                    .height(50)
                    .content_fit(iced::ContentFit::Cover)
                    .border_radius(5.0),
            )
            .width(34)
            .height(50)
            .clip(true)
            .into(),
            None => container(icons::gamepad(14.0, TEXT_SUBTLE))
                .width(34)
                .height(50)
                .align_x(Center)
                .align_y(Center)
                .style(box_bg(Some(SURFACE_ALT), 5.0))
                .into(),
        };
        let title_col = row![
            thumb,
            column![
                t(format::clip(&g.title, 48))
                    .font(UI_MEDIUM)
                    .color(if running { RUNNING } else { TEXT }),
                row![icons::store_icon(store_id, 11.0, store_tint), meta(store)]
                    .spacing(5)
                    .align_y(Center),
            ]
            .spacing(2)
        ]
        .spacing(12)
        .align_y(Center)
        .width(FillPortion(6));

        let proton_col: Element<'_, Message> = match &g.protondb_tier {
            Some(tier) => row![
                dot_badge(protondb_color(tier)),
                text(format::protondb_label(tier))
                    .size(SIZE_SM)
                    .font(UI_MEDIUM)
                    .color(protondb_color(tier)),
            ]
            .spacing(6)
            .align_y(Center)
            .width(FillPortion(2))
            .into(),
            None => meta("").width(FillPortion(2)).into(),
        };

        let ach_col: Element<'_, Message> = if g.achievements_total > 0 {
            num(format!(
                "{} / {}",
                g.achievements_unlocked, g.achievements_total
            ))
            .width(FillPortion(2))
            .into()
        } else {
            meta("").width(FillPortion(2)).into()
        };

        let action: Element<'_, Message> = if running {
            button(icon_label(icons::stop(12.0, ERROR), "Stop", ERROR))
                .width(86)
                .padding([6, 10])
                .style(btn_style(Btn::Danger))
                .on_press(Message::StopGame(g.slug.clone()))
                .into()
        } else if g.install_state == InstallState::Installed {
            button(icon_label(
                icons::play(12.0, on_accent(accent)),
                "Play",
                on_accent(accent),
            ))
            .width(86)
            .padding([6, 10])
            .style(btn_style(Btn::Primary(accent)))
            .on_press(Message::LaunchGame(g.slug.clone()))
            .into()
        } else {
            sbtn("Open", [6, 10], Message::Open(g.slug.clone()))
                .width(86)
                .into()
        };

        let runner_col = row![
            icons::runner_icon(&g.runner_kind, 13.0, TEXT_MUTED),
            meta(format::runner_label(&g.runner_kind)),
        ]
        .spacing(6)
        .align_y(Center)
        .width(FillPortion(2));

        let open_row = mouse_area(
            row![
                title_col,
                runner_col,
                proton_col,
                ach_col,
                num(format::playtime(g.playtime_seconds)).width(FillPortion(2)),
                num(format::last_played(g.last_played_at, app.now)).width(FillPortion(2)),
            ]
            .spacing(12)
            .align_y(Center)
            .width(Fill),
        )
        .on_press(Message::Open(g.slug.clone()))
        .interaction(iced::mouse::Interaction::Pointer);

        body = body
            .push(
                container(
                    row![open_row, action]
                        .spacing(12)
                        .padding([6, 14])
                        .align_y(Center),
                )
                .height(row_h),
            )
            .push(hairline());
    }
    body = body.push(Space::new().height(row_h * (app.visible.len() - last) as f32));

    column![
        container(header).padding([0, 28]),
        container(hairline()).padding([0, 28]),
        vscroll(container(body).padding([0, 28]))
            .id(GRID_ID.clone())
            .on_scroll(Message::GridScrolled),
    ]
    .into()
}

pub(super) fn library(app: &App) -> Element<'_, Message> {
    let content = if app.mode == Mode::List {
        list_view(app)
    } else {
        grid(app)
    };
    column![library_toolbar(app), content]
        .width(Fill)
        .height(Fill)
        .into()
}
