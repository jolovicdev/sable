//! Navigation sidebar with library filters, active session card, progress bar, and footer actions.

use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Space, button, column, container, image, mouse_area, progress_bar, row, text};
use iced::{Color, Element, padding};

use crate::app::{App, Message, Mode};
use crate::format;
use crate::icons;
use crate::model::{self, Filter, Scope, Section};
use crate::panels::WizardMsg;
use crate::theme::{self, *};

use super::{SIDEBAR_WIDTH, TOP_BAR, dot_badge, hairline, icon_label, meta, num, t, vscroll};

pub(super) fn sidebar(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let brand = row![
        image(image::Handle::from_bytes(APP_ICON_PNG))
            .width(26)
            .height(26),
        text("Sable")
            .size(SIZE_WORDMARK)
            .font(UI_SEMIBOLD)
            .color(TEXT),
    ]
    .align_y(Center)
    .spacing(10);
    let header = container(brand)
        .height(TOP_BAR)
        .padding([0, 16])
        .align_y(Center);

    let nav_entry = |label: &'static str,
                     sec: Section,
                     icon_fn: fn(f32, Color) -> Element<'static, Message>| {
        let active = app.section == sec && app.detail.is_none();
        let fg = if active { TEXT } else { TEXT_MUTED };
        let bar = container(Space::new().width(3).height(18))
            .style(box_bg(active.then_some(accent), 2.0));
        let inner = row![
            icon_fn(16.0, if active { accent } else { TEXT_MUTED }),
            t(label)
                .font(if active { UI_SEMIBOLD } else { UI_MEDIUM })
                .color(fg),
        ]
        .spacing(10)
        .align_y(Center);
        let btn = button(inner)
            .width(Fill)
            .padding([8, 12])
            .style(btn_style(Btn::Nav(active)))
            .on_press(Message::Section(sec));
        row![bar, btn].spacing(4).align_y(Center)
    };

    let mut nav = column![nav_entry("Library", Section::Library, icons::library)].spacing(2);

    if app.section == Section::Library {
        let filters = model::sidebar_filters(&app.games);
        let mut sec_cur = 0u8;
        for filter in filters {
            let active = app.detail.is_none() && app.filter == filter;
            let scope_tint = if active { accent } else { TEXT_SUBTLE };
            let (sec, label, show_count, icon_el) = match &filter {
                Filter::Scope(Scope::All) => (
                    1,
                    "All games".to_string(),
                    true,
                    icons::grid(14.0, scope_tint),
                ),
                Filter::Scope(Scope::Installed) => (
                    1,
                    "Installed".to_string(),
                    true,
                    icons::check(14.0, scope_tint),
                ),
                Filter::Scope(Scope::Favorites) => (
                    1,
                    "Favorites".to_string(),
                    true,
                    icons::star(14.0, if active { WARN } else { TEXT_SUBTLE }),
                ),
                Filter::Scope(Scope::RecentlyPlayed) => (
                    1,
                    "Recent".to_string(),
                    false,
                    icons::clock(14.0, scope_tint),
                ),
                Filter::Store(s) => {
                    let tint = if active {
                        icons::store_color(s)
                    } else {
                        mix(icons::store_color(s), TEXT_MUTED, 0.45)
                    };
                    (
                        2,
                        format::store_label(s).to_string(),
                        true,
                        icons::store_icon(s, 14.0, tint),
                    )
                }
                Filter::Category(c) => (
                    3,
                    c.clone(),
                    true,
                    icons::category_icon(c, 14.0, scope_tint),
                ),
                Filter::Scope(Scope::Running) => continue,
            };
            if sec != sec_cur {
                sec_cur = sec;
                if sec > 1 {
                    let title = if sec == 2 { "Sources" } else { "Categories" };
                    nav = nav.push(
                        container(text(title).size(SIZE_SM).font(UI_MEDIUM).color(TEXT_SUBTLE))
                            .padding(padding::top(12).bottom(4).left(20).right(10)),
                    );
                }
            }
            let n = app.games.iter().filter(|g| filter.matches(g)).count();
            let lbl = text(label)
                .size(SIZE_SM)
                .font(if active { UI_MEDIUM } else { UI })
                .color(if active { TEXT } else { TEXT_MUTED });
            let cnt = if show_count {
                num(n.to_string()).color(TEXT_SUBTLE)
            } else {
                text("")
            };
            let entry = button(
                row![icon_el, lbl, Space::new().width(Fill), cnt]
                    .spacing(8)
                    .align_y(Center),
            )
            .width(Fill)
            .padding([6, 10])
            .style(btn_style(Btn::Nav(active)))
            .on_press(Message::Filter(filter));
            nav = nav.push(container(entry).padding(padding::left(14)));
        }
        nav = nav.push(Space::new().height(8));
    }

    nav = nav
        .push(nav_entry("Stores & imports", Section::Stores, icons::store))
        .push(nav_entry("Runtimes", Section::Runtimes, icons::cpu))
        .push(nav_entry("System health", Section::Health, icons::activity))
        .push(nav_entry("Settings", Section::Settings, icons::settings));

    // Bottom dock: active session, active install progress, notices, + Add game & Deck mode.
    let mut dock_items = column![].spacing(10);

    if let Some(s) = app
        .sessions
        .values()
        .find(|s| s.kind.is_game() && !s.state.is_terminal())
    {
        let elapsed = format::elapsed((app.now - s.started_at).max(0));
        let open_running = mouse_area(
            row![
                dot_badge(RUNNING),
                column![
                    text(format::clip(&s.game_title, 18))
                        .size(SIZE_SM)
                        .font(UI_MEDIUM)
                        .color(TEXT),
                    num(elapsed).color(RUNNING),
                ]
                .spacing(2)
                .width(Fill),
            ]
            .spacing(8)
            .align_y(Center)
            .width(Fill),
        )
        .on_press(Message::Open(s.game_slug.clone()))
        .interaction(iced::mouse::Interaction::Pointer);
        let running_card = container(
            row![
                open_running,
                button(icons::stop(13.0, ERROR))
                    .padding([6, 8])
                    .style(btn_style(Btn::Danger))
                    .on_press(Message::StopGame(s.game_slug.clone())),
            ]
            .spacing(8)
            .align_y(Center),
        )
        .padding([10, 12])
        .width(Fill)
        .style(surface_card());
        dock_items = dock_items.push(running_card);
    }

    if let Some(p) = app.progress.values().next() {
        let frac = p
            .bytes_total
            .filter(|t| *t > 0)
            .map_or(0.0, |t| p.bytes_done as f32 / t as f32);
        let bytes = match p.bytes_total {
            Some(tot) => format!("{} / {}", format::bytes(p.bytes_done), format::bytes(tot)),
            None => format::bytes(p.bytes_done),
        };
        let prog_card = container(
            column![
                text(format::clip(&p.label, 24))
                    .size(SIZE_SM)
                    .font(UI_MEDIUM)
                    .color(TEXT),
                row![
                    num(bytes),
                    Space::new().width(Fill),
                    num(format!("{}/s", format::bytes(p.bytes_per_second)))
                ],
                progress_bar(0.0..=1.0, frac)
                    .girth(4)
                    .style(theme::progress_bar_colored(WARN)),
            ]
            .spacing(6),
        )
        .padding([10, 12])
        .width(Fill)
        .style(surface_card());
        dock_items = dock_items.push(prog_card);
    }

    if let Some((note, is_err)) = &app.notice {
        dock_items = dock_items.push(meta(format::clip(note, 96)).color(if *is_err {
            ERROR
        } else {
            TEXT_MUTED
        }));
    } else if let Some(e) = &app.connection_error {
        dock_items =
            dock_items.push(meta(format!("Reconnecting: {}", format::clip(e, 72))).color(WARN));
    }

    let add_btn = button(icon_label(icons::plus(15.0, TEXT), "Add game", TEXT))
        .width(Fill)
        .padding([8, 12])
        .style(btn_style(Btn::Surface))
        .on_press(Message::Wizard(WizardMsg::Open));
    let deck_btn = button(icon_label(
        icons::gamepad(15.0, TEXT_MUTED),
        "Deck mode",
        TEXT_MUTED,
    ))
    .width(Fill)
    .padding([8, 12])
    .style(btn_style(Btn::Quiet(false)))
    .on_press(Message::Mode(Mode::Deck));
    dock_items = dock_items.push(column![add_btn, deck_btn].spacing(6));

    let dock = column![hairline(), container(dock_items).padding(12)];

    row![
        container(column![header, vscroll(nav.padding([6, 10])), dock])
            .width(SIDEBAR_WIDTH)
            .height(Fill)
            .style(box_bg(Some(SIDEBAR), 0.0)),
        container(Space::new().width(1))
            .width(1)
            .height(Fill)
            .style(box_bg(Some(BORDER), 0.0)),
    ]
    .into()
}
