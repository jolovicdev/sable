//! Layout of the library, the game detail stage and the command palette.

use std::sync::LazyLock;

use iced::Alignment::{self, Center};
use iced::Length::{self, Fill, FillPortion, Shrink};
use iced::widget::{
    Space, button, column, container, image, mouse_area, opaque, pick_list, responsive, row,
    scrollable, shader, stack, text, text_input, toggler,
};
use iced::{Color, Element, padding};
use sable_core::records::{MediaKind, SessionKind, SnapshotTrigger};
use sable_core::{InstallState, SessionState};
use sable_ipc::{GameSummary, LogStream, SessionInfo};

use crate::app::{App, DetailTab, Message, Mode};
use crate::focus::Zone;
use crate::format;
use crate::model::{self, Filter, GRID_GAP, Scope};
use crate::panels::{InspectorMsg, WizardMsg};
use crate::theme::{self, *};

pub static GRID_ID: LazyLock<iced::widget::Id> = LazyLock::new(iced::widget::Id::unique);
pub static PALETTE_INPUT: LazyLock<iced::widget::Id> = LazyLock::new(iced::widget::Id::unique);
pub const HERO_HEIGHT: f32 = 600.0;
const TOP_BAR: f32 = 56.0;
pub const SIDEBAR_WIDTH: f32 = 232.0;
/// Cover scale in deck mode, readable from a couch.
pub const DECK_SCALE: f32 = 1.2;

pub(crate) fn t<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(SIZE_BODY).font(UI)
}
pub(crate) fn meta<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(SIZE_META).font(UI).color(TEXT_SECONDARY)
}
pub(crate) fn num<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(SIZE_META).font(NUMERIC).color(TEXT_SECONDARY)
}
pub(crate) fn mono<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(SIZE_META).font(MONOSPACE)
}
pub(crate) fn img_handle(p: &camino::Utf8Path) -> image::Handle {
    image::Handle::from_path(p.as_std_path())
}
pub(crate) fn dot_badge<'a, M: 'a>(c: Color) -> Element<'a, M> {
    container(Space::new().width(8).height(8))
        .style(box_bg(Some(c), 4.0))
        .into()
}
pub(crate) fn heading<'a, M: 'a>(s: &'static str) -> Element<'a, M> {
    container(text(s).size(SIZE_HEADING).font(UI_SEMIBOLD).color(TEXT))
        .padding(padding::top(8).bottom(4))
        .into()
}
pub(crate) fn hairline<'a, M: 'a>() -> Element<'a, M> {
    container(Space::new().height(1))
        .width(Fill)
        .height(1)
        .style(box_bg(Some(HAIRLINE), 0.0))
        .into()
}
pub(crate) fn qbtn<'a, M: Clone + 'a>(
    label: impl text::IntoFragment<'a>,
    pad: [u16; 2],
    msg: M,
) -> button::Button<'a, M> {
    button(t(label))
        .padding(pad)
        .style(btn_style(Btn::Quiet(false)))
        .on_press(msg)
}
pub(crate) fn pbtn<'a, M: Clone + 'a>(
    label: impl text::IntoFragment<'a>,
    accent: Color,
    pad: [u16; 2],
    msg: M,
) -> button::Button<'a, M> {
    button(t(label).font(UI_SEMIBOLD).color(CANVAS))
        .padding(pad)
        .style(btn_style(Btn::Primary(accent)))
        .on_press(msg)
}
pub(crate) fn list_btn<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    selected: bool,
    accent: Color,
    pad: [u16; 2],
    msg: M,
) -> button::Button<'a, M> {
    button(content)
        .width(Fill)
        .padding(pad)
        .style(btn_style(Btn::Row(selected, accent)))
        .on_press(msg)
}
pub(crate) fn toggle<'a, M: 'a>(
    on: bool,
    accent: Color,
    f: impl Fn(bool) -> M + 'a,
) -> toggler::Toggler<'a, M> {
    toggler(on).style(switch(accent)).on_toggle(f)
}
pub(crate) fn vscroll<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
) -> scrollable::Scrollable<'a, M> {
    scrollable(content).height(Fill).style(scrollbar)
}

pub(crate) fn tabs_bar<'a, T: Copy + PartialEq + 'static, M: Clone + 'static>(
    current: T,
    items: impl IntoIterator<Item = (String, T)>,
    to_msg: fn(T) -> M,
    accent: Color,
    pad_y: u16,
    spacing: f32,
) -> Element<'a, M> {
    items
        .into_iter()
        .fold(row![].spacing(spacing), |r, (label, which)| {
            let active = current == which;
            let line = container(Space::new().height(2))
                .width(Fill)
                .height(2)
                .style(box_bg(active.then_some(accent), 0.0));
            let b = button(t(label).font(if active { UI_MEDIUM } else { UI }))
                .padding([pad_y, 0])
                .style(btn_style(Btn::Tab(active)))
                .on_press(to_msg(which));
            r.push(column![b, line].width(Shrink))
        })
        .into()
}

pub(crate) fn modal_shell<'a, M: Clone + 'a>(
    content: Element<'a, M>,
    width: f32,
    pad: u16,
    close: M,
    top_pad: Option<f32>,
) -> Element<'a, M> {
    let scrim = mouse_area(
        container(Space::new())
            .width(Fill)
            .height(Fill)
            .style(box_bg(Some(SCRIM), 0.0)),
    )
    .on_press(close);
    let box_el = container(content).width(width).padding(pad).style(panel(
        Some(ELEVATED),
        (HAIRLINE, 1.0, 12.0),
        Some((0.55, 0.0, 24.0, 64.0)),
    ));
    let wrap = container(opaque(box_el)).width(Fill).align_x(Center);
    let wrap = match top_pad {
        Some(top) => wrap.padding(padding::top(top)),
        None => wrap.height(Fill).align_y(Center),
    };
    stack![scrim, wrap].into()
}

pub(crate) fn mono_input<'a, M: Clone + 'a>(
    placeholder: &str,
    value: &str,
    on_input: impl Fn(String) -> M + 'a,
    pad: [u16; 2],
    width: impl Into<Length>,
) -> text_input::TextInput<'a, M> {
    text_input(placeholder, value)
        .on_input(on_input)
        .font(MONOSPACE)
        .size(SIZE_META)
        .padding(pad)
        .width(width)
        .style(search_field)
}

pub(crate) fn dropdown<'a, M: Clone + 'a>(
    options: Vec<String>,
    selected: Option<String>,
    accent: Color,
    on_select: impl Fn(String) -> M + 'a,
) -> pick_list::PickList<'a, String, Vec<String>, String, M> {
    pick_list(options, selected, on_select)
        .style(theme::dropdown)
        .menu_style(dropdown_menu(accent))
        .text_size(SIZE_BODY)
}

pub(crate) fn crash_hints_box<'a, M: 'a>(
    hints: &[sable_core::diagnostics::Hint],
    show_evidence: bool,
) -> Element<'a, M> {
    hints
        .iter()
        .fold(
            column![].spacing(if show_evidence { 8 } else { 0 }),
            |col, h| {
                let item = column![
                    t(h.title.clone())
                        .font(if show_evidence { UI_MEDIUM } else { UI })
                        .color(ERROR),
                    meta(h.advice.clone()),
                ]
                .spacing(2);
                col.push(if show_evidence {
                    item.push(mono(format::clip(&h.evidence, 160)).color(TEXT_MUTED))
                } else {
                    item.padding([6, 0])
                })
            },
        )
        .into()
}

pub fn root(app: &App) -> Element<'_, Message> {
    let base: Element<'_, Message> = if app.detail.is_some() {
        detail(app)
    } else {
        library(app)
    };
    let base: Element<'_, Message> = if app.mode == Mode::Deck {
        column![
            container(base).height(Fill),
            crate::panel_view::hint_bar(app)
        ]
        .into()
    } else {
        base
    };
    let mut layers = stack![container(base).width(Fill).height(Fill).style(canvas)];
    if app.inspector.open && app.detail.is_some() {
        layers = layers.push(crate::panel_view::inspector(app));
    }
    if app.wizard.open {
        layers = layers.push(crate::panel_view::wizard(app));
    }
    if app.palette.open {
        layers = layers.push(palette(app));
    }
    layers.into()
}

fn top_bar(app: &App) -> Element<'_, Message> {
    let running = app.sessions.values().filter(|s| s.kind.is_game()).count();
    let run_lbl = if running > 0 {
        format!("Running ({running})")
    } else {
        "Running".into()
    };
    let brand = row![
        image(image::Handle::from_bytes(APP_ICON_PNG))
            .width(24)
            .height(24),
        text("Sable")
            .size(SIZE_WORDMARK)
            .font(UI_SEMIBOLD)
            .color(TEXT),
    ]
    .align_y(Center)
    .spacing(8);
    let navs = [
        ("All games".into(), Scope::All),
        ("Favorites".into(), Scope::Favorites),
        ("Installed".into(), Scope::Installed),
        (run_lbl, Scope::Running),
    ]
    .into_iter()
    .fold(
        row![brand, Space::new().width(28)]
            .align_y(Center)
            .spacing(4),
        |r, (label, scope)| {
            let active = app.filter == Filter::Scope(scope);
            let b = button(t(label).font(if active { UI_MEDIUM } else { UI }))
                .padding([6, 10])
                .style(btn_style(Btn::Quiet(active)))
                .on_press(Message::Filter(Filter::Scope(scope)));
            r.push(b)
        },
    );
    let shortcut = text("Ctrl K")
        .size(SIZE_META)
        .font(UI_MEDIUM)
        .color(TEXT_MUTED);
    let search = button(
        row![
            t("Search").color(TEXT_MUTED),
            Space::new().width(Fill),
            shortcut
        ]
        .align_y(Center),
    )
    .width(260)
    .padding([8, 12])
    .style(btn_style(Btn::Search))
    .on_press(Message::PaletteOpen);
    let seg = [
        ("Grid", Mode::Grid),
        ("Table", Mode::Table),
        ("Deck", Mode::Deck),
    ]
    .into_iter()
    .fold(row![].spacing(2), |r, (l, m)| {
        let b = button(t(l).font(UI_MEDIUM))
            .padding([6, 14])
            .style(btn_style(Btn::Segment(app.mode == m)))
            .on_press(Message::Mode(m));
        r.push(b)
    });
    let seg = container(seg)
        .padding(3)
        .style(panel(Some(white(0.04)), (HAIRLINE, 1.0, 8.0), None));
    let bar = navs
        .push(Space::new().width(Fill))
        .push(search)
        .push(Space::new().width(16))
        .push(seg);
    container(bar)
        .height(TOP_BAR)
        .width(Fill)
        .padding([0, 24])
        .align_y(Center)
        .into()
}

fn sidebar(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let filters = model::sidebar_filters(&app.games);
    let mut col = column![];
    let mut sec_cur = 0u8;
    for (idx, filter) in filters.iter().enumerate() {
        let (sec, label, show_count) = match filter {
            Filter::Scope(Scope::All) => (1, "All games".into(), true),
            Filter::Scope(Scope::Favorites) => (1, "Favorites".into(), true),
            Filter::Scope(Scope::RecentlyPlayed) => (1, "Recently played".into(), false),
            Filter::Store(s) => (2, format::store_label(s).into(), true),
            Filter::Category(c) => (3, c.clone(), true),
            Filter::Scope(_) => continue,
        };
        if sec != sec_cur {
            sec_cur = sec;
            let title = ["Library", "Stores", "Categories"][(sec - 1) as usize];
            let pad = padding::top(18).bottom(6).left(10).right(10);
            col = col.push(container(meta(title).font(UI_MEDIUM)).padding(pad));
        }
        let active = app.filter == *filter;
        let focused = app.mode == Mode::Deck && app.zone == Zone::Sidebar(idx);
        let n = app.games.iter().filter(|g| filter.matches(g)).count();
        let rule = container(Space::new().width(2).height(16))
            .style(box_bg(active.then_some(accent), 1.0));
        let lbl = t(label)
            .font(if active { UI_MEDIUM } else { UI })
            .color(if active { TEXT } else { TEXT_SECONDARY });
        let cnt = if show_count {
            num(n.to_string()).color(TEXT_MUTED)
        } else {
            text("")
        };
        let entry = button(row![lbl, Space::new().width(Fill), cnt].align_y(Center))
            .width(Fill)
            .padding([7, 10])
            .style(btn_ring(Btn::Nav(active), focused, accent))
            .on_press(Message::Filter(filter.clone()));
        col = col.push(row![rule, entry].spacing(6).align_y(Center));
    }

    let dock_inner: Option<Element<'_, Message>> = if let Some(p) = app.progress.values().next() {
        let frac = p
            .bytes_total
            .filter(|t| *t > 0)
            .map_or(0.0, |t| p.bytes_done as f32 / t as f32);
        let bytes = match p.bytes_total {
            Some(tot) => format!("{} of {}", format::bytes(p.bytes_done), format::bytes(tot)),
            None => format::bytes(p.bytes_done),
        };
        let speed = num(format!("{}/s", format::bytes(p.bytes_per_second)));
        let bar = iced::widget::progress_bar(0.0..=1.0, frac)
            .girth(4)
            .style(theme::progress_bar);
        Some(
            column![
                t(format::clip(&p.label, 30)).size(SIZE_META),
                row![num(bytes), Space::new().width(Fill), speed],
                bar
            ]
            .spacing(6)
            .into(),
        )
    } else if let Some((note, is_err)) = &app.notice {
        Some(
            meta(format::clip(note, 120))
                .color(if *is_err { ERROR } else { TEXT_SECONDARY })
                .into(),
        )
    } else {
        app.connection_error.as_ref().map(|e| {
            meta(format!("Reconnecting to sabled: {}", format::clip(e, 80)))
                .color(TEXT_MUTED)
                .into()
        })
    };
    let dock: Element<'_, Message> = dock_inner.map_or_else(
        || Space::new().into(),
        |b| column![hairline(), container(b).padding(14)].into(),
    );
    container(column![vscroll(col.padding([0, 12])), dock])
        .width(SIDEBAR_WIDTH)
        .height(Fill)
        .style(box_bg(Some(SIDEBAR), 0.0))
        .into()
}

/// Cover art with hover lift: `lift` runs 0..=1 as the pointer enters.
fn cover<'a>(g: &GameSummary, w: f32, h: f32, focused: bool, lift: f32) -> Element<'a, Message> {
    let art: Element<'a, Message> = match &g.cover {
        Some(m) => image(img_handle(&m.path))
            .width(w)
            .height(h)
            .content_fit(iced::ContentFit::Cover)
            .border_radius(10.0)
            .opacity(0.9 + 0.1 * lift)
            .scale(1.0 + 0.035 * lift)
            .into(),
        None => container(
            t(g.title.clone())
                .font(UI_MEDIUM)
                .color(TEXT_SECONDARY)
                .align_x(Center),
        )
        .width(w)
        .height(h)
        .padding(16)
        .align_x(Center)
        .align_y(Center)
        .into(),
    };
    let sh = Some((
        0.25 + 0.35 * lift,
        0.0,
        6.0 + 10.0 * lift,
        14.0 + 22.0 * lift,
    ));
    let b = (white(0.06 + 0.18 * lift), 1.0, 10.0);
    let framed = container(art)
        .width(w)
        .height(h)
        .clip(true)
        .style(panel(Some(CARD), b, sh));
    let ring = if focused { TEXT } else { Color::TRANSPARENT };
    container(framed)
        .padding(4)
        .style(panel(None, (ring, 3.0, 12.0), None))
        .into()
}

fn status_line<'a>(app: &App, g: &GameSummary) -> Element<'a, Message> {
    if let Some(state) = g.running {
        let elapsed = app
            .sessions
            .values()
            .find(|s| s.game_id == g.id && s.kind.is_game())
            .map(|s| format::elapsed(app.now - s.started_at))
            .unwrap_or_default();
        let label = match state {
            SessionState::Running => "Running",
            SessionState::Draining | SessionState::PostExit => "Closing",
            _ => "Starting",
        };
        return row![dot_badge(RUNNING), meta(label).color(RUNNING), num(elapsed)]
            .spacing(6)
            .align_y(Center)
            .into();
    }
    match g.install_state {
        InstallState::Installing => {
            row![dot_badge(INSTALLING), meta("Installing").color(INSTALLING)]
                .spacing(6)
                .align_y(Center)
                .into()
        }
        InstallState::Installed => num(format::playtime(g.playtime_seconds)).into(),
        _ => meta("Not installed").color(TEXT_MUTED).into(),
    }
}

fn card<'a>(app: &App, index: usize, w: f32, h: f32, scale: f32) -> Element<'a, Message> {
    let g = &app.games[index];
    let lift = app.lift(g.id);
    let focused = app.mode == Mode::Deck
        && matches!(app.zone, Zone::Grid(i) if app.visible.get(i) == Some(&index));
    let title = t(format::clip(&g.title, (w / 8.0) as usize))
        .font(UI_MEDIUM)
        .size(if scale > 1.0 { 18.0 } else { SIZE_BODY })
        .color(mix(hex(0xD5DAE3), TEXT, lift));
    let cap = container(column![title, status_line(app, g)].spacing(4)).padding([0, 4]);
    mouse_area(
        column![cover(g, w - 8.0, h - 8.0, focused, lift), cap]
            .spacing(12)
            .width(w),
    )
    .on_enter(Message::Hover(g.id, true))
    .on_exit(Message::Hover(g.id, false))
    .on_press(Message::Open(g.slug.clone()))
    .interaction(iced::mouse::Interaction::Pointer)
    .into()
}

fn empty_state<'a>(app: &App) -> Element<'a, Message> {
    let msg = if app.client.is_none() {
        "Connecting to sabled"
    } else if app.games.is_empty() {
        "Your library is empty. Press Ctrl K to import from Lutris, Heroic or Steam."
    } else {
        "No games here"
    };
    container(meta(msg))
        .width(Fill)
        .height(Fill)
        .align_x(Center)
        .align_y(Center)
        .into()
}

fn grid(app: &App) -> Element<'_, Message> {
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
            (size.width - 48.0) / scale,
            app.grid_offset / scale,
            size.height / scale,
        );
        let row_h = win.row_height * scale;
        let mut col = column![Space::new().height(row_h * win.first_row as f32)];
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
        let pad = padding::top(8).left(24).right(24).bottom(24);
        vscroll(container(col).padding(pad))
            .id(GRID_ID.clone())
            .on_scroll(Message::GridScrolled)
            .width(Fill)
            .into()
    })
    .into()
}

fn table(app: &App) -> Element<'_, Message> {
    if app.visible.is_empty() {
        return empty_state(app);
    }
    let cell = |s: String, font: iced::Font| {
        text(s)
            .size(SIZE_TABLE)
            .font(font)
            .color(TEXT_SECONDARY)
            .width(FillPortion(2))
    };
    let header = row![
        cell("Title".into(), UI).width(FillPortion(5)),
        cell("Runner".into(), UI),
        cell("Platform".into(), UI),
        cell("Playtime".into(), UI),
        cell("Last played".into(), UI),
    ]
    .padding([8, 12]);
    let row_h = 36.0;
    let first = ((app.grid_offset / row_h).floor() as usize).saturating_sub(10);
    let last =
        (((app.grid_offset + app.grid_height) / row_h).ceil() as usize + 10).min(app.visible.len());
    let mut body = column![Space::new().height(row_h * first as f32)];
    for &i in &app.visible[first.min(last)..last] {
        let g = &app.games[i];
        let title_col = text(format::clip(&g.title, 60))
            .size(SIZE_TABLE)
            .font(UI_MEDIUM)
            .color(if g.running.is_some() { RUNNING } else { TEXT })
            .width(FillPortion(5));
        let cols = row![
            title_col,
            cell(format::runner_label(&g.runner_kind), UI),
            cell(format::platform_label(&g.platform), UI),
            cell(format::playtime(g.playtime_seconds), NUMERIC),
            cell(format::last_played(g.last_played_at, app.now), NUMERIC),
        ]
        .align_y(Center);
        body = body.push(
            list_btn(
                cols,
                false,
                app.accent(),
                [0, 12],
                Message::Open(g.slug.clone()),
            )
            .height(row_h),
        );
    }
    body = body.push(Space::new().height(row_h * (app.visible.len() - last) as f32));
    column![
        container(header).padding([0, 24]),
        container(hairline()).padding([0, 24]),
        vscroll(container(body).padding([0, 24]))
            .id(GRID_ID.clone())
            .on_scroll(Message::GridScrolled),
    ]
    .into()
}

fn library(app: &App) -> Element<'_, Message> {
    let content = if app.mode == Mode::Table {
        table(app)
    } else {
        grid(app)
    };
    column![top_bar(app), row![sidebar(app), content].height(Fill)].into()
}

fn detail(app: &App) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return library(app);
    };
    let g = &d.game;
    let accent = app.accent();

    let backdrop: Element<'_, Message> = match &app.hero {
        Some(art) => shader(crate::hero::Backdrop {
            art: art.clone(),
            canvas: CANVAS,
            dim: 0.85,
        })
        .width(Fill)
        .height(HERO_HEIGHT)
        .into(),
        None => container(Space::new().width(Fill).height(HERO_HEIGHT))
            .style(fade([(0.0, Color { a: 0.22, ..accent }), (1.0, CANVAS)]))
            .into(),
    };
    let title: Element<'_, Message> = match d.media.iter().find(|m| m.kind == MediaKind::Logo) {
        Some(m) => image(img_handle(&m.local_path))
            .height(120)
            .content_fit(iced::ContentFit::Contain)
            .into(),
        None => text(g.title.clone())
            .size(SIZE_DISPLAY)
            .font(UI_SEMIBOLD)
            .color(TEXT)
            .line_height(0.95)
            .into(),
    };
    let running = app.running_session(g.id);
    let play_focused = app.mode == Mode::Deck && app.zone == Zone::Play;
    let (cta_label, pad_x, cta_msg) = match (running, g.install_state) {
        (Some(_), _) => ("Stop", 28, Some(Message::Stop)),
        (None, InstallState::Installed) => ("Play", 32, Some(Message::Play)),
        (None, _) => ("Install", 28, None),
    };
    let cta = button(t(cta_label).font(UI_SEMIBOLD).color(CANVAS))
        .padding([12, pad_x])
        .style(btn_ring(
            Btn::Primary(accent),
            play_focused && cta_msg.is_some(),
            TEXT,
        ))
        .on_press_maybe(cta_msg);
    let mut facts = vec![match running {
        Some(s) => format!("Running · {}", format::elapsed(app.now - s.started_at)),
        None if g.playtime_seconds > 0 => {
            format!("{} played", format::playtime(g.playtime_seconds))
        }
        None => "Not played yet".into(),
    }];
    if g.last_played_at.is_some() {
        facts.push(format::last_played(g.last_played_at, app.now));
    }
    facts.push(format::runner_label(&g.runner_kind.as_string()));
    let stage = container(
        column![
            title,
            row![cta, num(facts.join(" · "))]
                .spacing(20)
                .align_y(Center)
        ]
        .spacing(28),
    )
    .width(Fill)
    .height(HERO_HEIGHT)
    .padding(padding::bottom(48).left(56).right(56))
    .align_y(Alignment::End);

    let snaps = d.snapshots.len();
    let snaps_lbl = if snaps > 0 {
        format!("Save snapshots ({snaps})")
    } else {
        "Save snapshots".into()
    };
    let tabs = tabs_bar(
        app.tab,
        [
            ("Overview".into(), DetailTab::Overview),
            ("Sessions".into(), DetailTab::Sessions),
            (snaps_lbl, DetailTab::Snapshots),
            ("Logs".into(), DetailTab::Logs),
        ],
        Message::Tab,
        accent,
        12,
        28.0,
    );
    let body = match app.tab {
        DetailTab::Overview => overview(app),
        DetailTab::Sessions => sessions(app),
        DetailTab::Snapshots => snapshots(app),
        DetailTab::Logs => logs(app),
    };
    let wash = fade([
        (0.0, Color { a: 0.0, ..accent }),
        (0.18, Color { a: 0.022, ..accent }),
        (0.7, Color { a: 0.0, ..accent }),
    ]);
    let lower = container(column![
        tabs,
        hairline(),
        Space::new().height(32),
        body,
        Space::new().height(72)
    ])
    .padding([0, 56])
    .width(Fill)
    .style(wash);
    let scroller =
        vscroll(column![stack![backdrop, stage], lower]).on_scroll(Message::DetailScrolled);

    let targets: Vec<String> = d.targets.iter().map(|t| t.name.clone()).collect();
    let sel = app.target.clone().or_else(|| targets.first().cloned());
    let target_picker: Element<'_, Message> = if targets.len() > 1 {
        let pick = dropdown(targets, sel, accent, Message::Target)
            .font(UI)
            .padding([6, 10]);
        row![meta("Target"), pick].spacing(8).align_y(Center).into()
    } else {
        Space::new().into()
    };
    let fav = button(t(if g.favorite { "Favorited" } else { "Favorite" }))
        .padding([6, 10])
        .style(btn_style(Btn::Quiet(g.favorite)))
        .on_press(Message::ToggleFavorite);
    let insp_focused = app.mode == Mode::Deck && app.zone == Zone::Inspect;
    let insp = button(t("Inspect").font(UI_MEDIUM))
        .padding([6, 10])
        .style(btn_ring(
            Btn::Quiet(app.inspector.open),
            insp_focused,
            accent,
        ))
        .on_press(Message::Inspector(InspectorMsg::Open));
    let bar = row![
        qbtn("← Library", [6, 10], Message::Back),
        qbtn("Add game", [6, 10], Message::Wizard(WizardMsg::Open)),
        Space::new().width(Fill),
        target_picker,
        fav,
        insp,
    ]
    .spacing(8)
    .align_y(Center);
    let bar = container(bar)
        .height(TOP_BAR)
        .width(Fill)
        .padding([0, 24])
        .align_y(Center)
        .style(box_bg(app.detail_scrolled.then_some(ELEVATED), 0.0));
    stack![scroller, bar].into()
}

fn fact_row<'a>(label: &'static str, value: Element<'a, Message>) -> Element<'a, Message> {
    column![
        row![meta(label).width(200), value]
            .padding([12, 0])
            .align_y(Center),
        hairline()
    ]
    .into()
}

fn section<'a>(title: &'static str, body: Element<'a, Message>) -> Element<'a, Message> {
    column![
        text(title).size(SIZE_HEADING).font(UI_SEMIBOLD).color(TEXT),
        body
    ]
    .spacing(14)
    .into()
}

fn tile<'a>(content: Element<'a, Message>) -> Element<'a, Message> {
    container(content)
        .padding([16, 18])
        .width(232)
        .style(box_bg(Some(white(0.04)), 10.0))
        .into()
}

fn session_result(s: &SessionInfo, compact: bool) -> (String, Color) {
    let muted = if compact { TEXT_MUTED } else { TEXT_SECONDARY };
    let (label, color) = match (s.state, s.exit_code, &s.failure_reason) {
        (st, _, _) if !st.is_terminal() => (
            if compact { "Running now" } else { "Running" }.into(),
            RUNNING,
        ),
        (SessionState::Failed, _, Some(r)) if !compact => (format::clip(r, 60), ERROR),
        (SessionState::Failed, _, _) => ("Failed to start".into(), ERROR),
        (_, Some(0), _) => ("Exited normally".into(), muted),
        (_, Some(code), _) => (format!("Exit code {code}"), muted),
        (_, None, Some(r)) if !compact => (format::clip(r, 60), muted),
        _ => (
            if compact { "Exited normally" } else { "Exited" }.into(),
            muted,
        ),
    };
    match &s.kind {
        SessionKind::Tool(name) if !compact => (format!("{name}: {label}"), color),
        _ => (label, color),
    }
}

fn overview(app: &App) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    let g = &d.game;
    let played: Vec<&SessionInfo> = d.sessions.iter().filter(|s| s.kind.is_game()).collect();
    let sessions_block: Element<'_, Message> = if played.is_empty() {
        meta("Play it once and your sessions show up here").into()
    } else {
        played
            .iter()
            .take(4)
            .fold(row![].spacing(14), |r, s| {
                let (label, color) = session_result(s, true);
                let dur = if s.state.is_terminal() {
                    s.duration_seconds
                } else {
                    app.now - s.started_at
                };
                let dur_t = text(format::elapsed(dur))
                    .size(SIZE_HEADING)
                    .font(NUMERIC)
                    .color(TEXT);
                r.push(tile(
                    column![
                        meta(format::last_played(Some(s.started_at), app.now)),
                        dur_t,
                        meta(label).color(color)
                    ]
                    .spacing(4)
                    .into(),
                ))
            })
            .into()
    };

    let loc: Element<'_, Message> = match &g.install_dir {
        Some(p) => mono(p.to_string()).color(TEXT).into(),
        None => t("Not installed").color(TEXT_SECONDARY).into(),
    };
    let mut facts = column![
        fact_row(
            "Runner",
            t(format::runner_label(&g.runner_kind.as_string())).into()
        ),
        fact_row("Platform", t(format::platform_label(&g.platform)).into()),
        fact_row(
            "Playtime",
            num(format::playtime(g.playtime_seconds))
                .color(TEXT)
                .size(SIZE_BODY)
                .into()
        ),
        fact_row("Install location", loc),
    ];
    if let Some(target) = d.targets.first() {
        let cmd = format!("{} {}", target.executable, target.args.join(" "));
        facts = facts.push(fact_row("Launch target", mono(cmd).color(TEXT).into()));
    }
    if !d.sources.is_empty() {
        let s: Vec<&str> = d.sources.iter().map(|s| s.provider.as_str()).collect();
        facts = facts.push(fact_row("Sources", t(s.join(", ")).into()));
    }
    if !d.categories.is_empty() {
        let c: Vec<&str> = d.categories.iter().map(|c| c.name.as_str()).collect();
        facts = facts.push(fact_row("Categories", t(c.join(", ")).into()));
    }

    let mut main = column![section("Recent sessions", sessions_block)].spacing(40);
    if !d.snapshots.is_empty() {
        let snaps = d
            .snapshots
            .iter()
            .take(4)
            .fold(row![].spacing(14), |r, snap| {
                let color = if snap.trigger == SnapshotTrigger::CloudConflict {
                    INSTALLING
                } else {
                    TEXT
                };
                let sz = format::bytes(u64::try_from(snap.byte_size).unwrap_or(0));
                let top = t(format::trigger_label(snap.trigger))
                    .font(UI_MEDIUM)
                    .color(color);
                r.push(tile(
                    column![
                        top,
                        num(format!("{} · {sz}", format::date(snap.created_at)))
                    ]
                    .spacing(4)
                    .into(),
                ))
            });
        main = main.push(section("Save snapshots", snaps.into()));
    }
    main = main.push(section("Details", facts.into()));

    let side: Element<'_, Message> = match d.media.iter().find(|m| m.kind == MediaKind::Cover) {
        Some(m) => {
            let pic = image(img_handle(&m.local_path))
                .width(240)
                .height(360)
                .content_fit(iced::ContentFit::Cover)
                .border_radius(12.0);
            container(pic)
                .style(panel(
                    None,
                    (Color::TRANSPARENT, 0.0, 12.0),
                    Some((0.55, 0.0, 18.0, 40.0)),
                ))
                .into()
        }
        None => Space::new().width(0).into(),
    };
    row![main.width(Fill).max_width(1080), side]
        .spacing(56)
        .into()
}

fn sessions(app: &App) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    if d.sessions.is_empty() {
        return meta("No sessions yet").into();
    }
    let header = row![
        meta("Started").width(FillPortion(3)),
        meta("Duration").width(FillPortion(2)),
        meta("Result").width(FillPortion(3)),
    ]
    .padding([8, 0]);
    d.sessions
        .iter()
        .fold(column![header, hairline()], |col, s| {
            let (label, color) = session_result(s, false);
            let when = format!(
                "{} {}",
                format::date(s.started_at),
                format::elapsed(s.started_at.rem_euclid(86_400))
            );
            let r = row![
                num(when).color(TEXT).width(FillPortion(3)),
                num(format::elapsed(s.duration_seconds)).width(FillPortion(2)),
                meta(label).color(color).width(FillPortion(3)),
            ]
            .padding([10, 0]);
            col.push(r).push(hairline())
        })
        .max_width(960)
        .into()
}

fn snapshots(app: &App) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    if d.snapshots.is_empty() {
        return meta("No save snapshots. Add save paths in the inspector to snapshot saves before and after each session.").into();
    }
    d.snapshots
        .iter()
        .fold(column![], |col, s| {
            let sz = format::bytes(u64::try_from(s.byte_size).unwrap_or(0));
            let r = row![
                num(format::date(s.created_at)).color(TEXT).width(140),
                t(format::trigger_label(s.trigger)).width(FillPortion(2)),
                num(sz).width(FillPortion(1)),
            ]
            .padding([10, 0]);
            col.push(r).push(hairline())
        })
        .max_width(960)
        .into()
}

fn logs(app: &App) -> Element<'_, Message> {
    let Some(session) = app.detail.as_ref().and_then(|d| d.sessions.first()) else {
        return meta("No sessions yet").into();
    };
    let filter = app.log_filter.to_lowercase();
    let lines = app.logs.get(&session.id);
    let mut col = column![].spacing(2);
    if let Some(lines) = lines {
        for l in lines
            .iter()
            .rev()
            .filter(|l| !(app.hide_fixme && l.text.contains("fixme:")))
            .filter(|l| filter.is_empty() || l.text.to_lowercase().contains(&filter))
            .take(400)
        {
            let color = match l.stream {
                LogStream::Sable => TEXT_MUTED,
                LogStream::Stderr if l.text.contains("err:") || l.text.contains("error") => ERROR,
                LogStream::Stderr => TEXT_SECONDARY,
                LogStream::Stdout => TEXT,
            };
            col = col.push(mono(l.text.clone()).color(color));
        }
    }
    let hints = lines
        .map(|l| sable_core::diagnostics::crash_hints(l.iter().map(|x| x.text.as_str())))
        .unwrap_or_default();
    let filter_in = text_input("Filter log", &app.log_filter)
        .on_input(Message::LogFilter)
        .size(SIZE_BODY)
        .padding([8, 12])
        .width(320)
        .style(search_field);
    let fixme = toggle(app.hide_fixme, app.accent(), Message::ToggleFixme)
        .label("Hide Wine fixme lines")
        .text_size(SIZE_META);
    let report = qbtn(
        "Copy redacted diagnostic report",
        [8, 12],
        Message::Inspector(InspectorMsg::Report),
    );
    let log_area = container(scrollable(col).height(480).anchor_bottom().style(scrollbar))
        .padding(16)
        .style(panel(Some(black(0.25)), (HAIRLINE, 1.0, 8.0), None));
    column![
        crash_hints_box(&hints, true),
        report,
        Space::new().height(8),
        row![filter_in, fixme].spacing(20).align_y(Center),
        Space::new().height(16),
        log_area
    ]
    .into()
}

fn palette(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let mut list = column![].spacing(2);
    for (pos, &i) in app.palette.results.iter().enumerate() {
        let item = &app.palette_items[i];
        let body = row![
            t(item.label.clone()),
            Space::new().width(Fill),
            meta(item.hint.clone()).color(TEXT_MUTED)
        ]
        .align_y(Center);
        list = list.push(list_btn(
            body,
            pos == app.palette.selected,
            accent,
            [10, 14],
            Message::PaletteRun(i),
        ));
    }
    if app.palette.results.is_empty() {
        list = list.push(container(meta("No matches")).padding([10, 14]));
    }
    let submit = app
        .palette
        .results
        .get(app.palette.selected)
        .map_or(Message::PaletteClose, |&i| Message::PaletteRun(i));
    let query = text_input("Search games and commands", &app.palette.query)
        .id(PALETTE_INPUT.clone())
        .on_input(Message::PaletteQuery)
        .on_submit(submit)
        .size(SIZE_HEADING)
        .font(UI)
        .padding([14, 16])
        .style(search_field);
    modal_shell(
        column![query, list].spacing(10).into(),
        640.0,
        10,
        Message::PaletteClose,
        Some(120.0),
    )
}
