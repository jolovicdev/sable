//! Controller-first Deck library view.

use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Space, button, column, container, image, row, shader, stack, text};
use iced::{Color, Element};

use crate::app::{App, Message, Mode};
use crate::focus::Zone;
use crate::format;
use crate::gamepad::{Family, Pad};
use crate::icons;
use crate::model::{self, Filter, Scope};
use crate::theme::*;

use super::library::grid;
use super::{TOP_BAR, dot_badge, icon_label, num, t};

pub(super) fn deck_library(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let family = app.pad.unwrap_or(Family::Xbox);
    let scopes = model::deck_scopes();

    let backdrop: Element<'_, Message> = match &app.deck_hero {
        Some(art) => {
            let fallback = image(art.fallback_handle(16.0 / 10.0))
                .width(Fill)
                .height(Fill)
                .content_fit(iced::ContentFit::Fill)
                .opacity(0.26_f32);
            let scrim = container(Space::new().width(Fill).height(Fill)).style(fade([
                (0.0, Color { a: 0.35, ..CANVAS }),
                (0.55, Color { a: 0.78, ..CANVAS }),
                (1.0, CANVAS),
            ]));
            let gpu = shader(crate::hero::Backdrop {
                art: art.clone(),
                canvas: CANVAS,
                dim: 0.36,
            })
            .width(Fill)
            .height(Fill);
            stack![fallback, scrim, gpu].width(Fill).height(Fill).into()
        }
        None => container(Space::new().width(Fill).height(Fill))
            .style(fade([(0.0, Color { a: 0.16, ..accent }), (0.8, CANVAS)]))
            .into(),
    };

    let glyph = |p: Pad| {
        container(
            text(family.glyph(p))
                .size(SIZE_SM)
                .font(UI_SEMIBOLD)
                .color(CANVAS),
        )
        .padding([2, 8])
        .style(box_bg(Some(TEXT_MUTED), 6.0))
    };

    let mut pills = row![glyph(Pad::PrevTab)].spacing(8).align_y(Center);
    for (idx, scope) in scopes.iter().enumerate() {
        let lbl = match scope {
            Filter::Scope(Scope::All) => "All games",
            Filter::Scope(Scope::Installed) => "Installed",
            Filter::Scope(Scope::Favorites) => "Favorites",
            Filter::Scope(Scope::RecentlyPlayed) => "Recent",
            _ => "",
        };
        let active = app.filter == *scope;
        let focused = app.zone == Zone::Scope(idx);
        let b = button(
            t(lbl)
                .font(if active { UI_SEMIBOLD } else { UI_MEDIUM })
                .color(if active { TEXT } else { TEXT_MUTED }),
        )
        .padding([6, 14])
        .style(btn_ring(Btn::Segment(active), focused, accent))
        .on_press(Message::Filter(scope.clone()));
        pills = pills.push(b);
    }
    pills = pills.push(glyph(Pad::NextTab));

    let brand = row![
        image(image::Handle::from_bytes(APP_ICON_PNG))
            .width(24)
            .height(24),
        text("Sable")
            .size(SIZE_WORDMARK)
            .font(UI_SEMIBOLD)
            .color(TEXT),
    ]
    .spacing(10)
    .align_y(Center);

    let exit_btn = button(icon_label(icons::x(14.0, TEXT), "Exit Deck", TEXT))
        .padding([6, 12])
        .style(btn_style(Btn::Quiet(false)))
        .on_press(Message::Mode(Mode::Grid));

    let top_bar = container(
        row![
            brand,
            Space::new().width(24),
            pills,
            Space::new().width(Fill),
            exit_btn
        ]
        .align_y(Center),
    )
    .height(TOP_BAR)
    .width(Fill)
    .padding([0, 28])
    .style(fade([
        (0.0, Color { a: 0.82, ..CANVAS }),
        (1.0, Color { a: 0.25, ..CANVAS }),
    ]))
    .align_y(Center);

    let preview: Element<'_, Message> = if let Some(g) = app.focused_game() {
        let mut facts = row![
            icons::clock(13.0, TEXT_SUBTLE),
            num(format::playtime(g.playtime_seconds)).color(TEXT_MUTED),
            num("·").color(TEXT_SUBTLE),
            icons::runner_icon(&g.runner_kind, 13.0, TEXT_SUBTLE),
            num(format::runner_label(&g.runner_kind)).color(TEXT_MUTED),
        ]
        .spacing(6)
        .align_y(Center);
        if let Some(tier) = &g.protondb_tier {
            facts = facts
                .push(num("·").color(TEXT_SUBTLE))
                .push(dot_badge(protondb_color(tier)))
                .push(
                    num(format!("ProtonDB {}", format::protondb_label(tier)))
                        .color(protondb_color(tier)),
                );
        }
        container(
            row![
                text(g.title.clone())
                    .size(SIZE_PAGE_TITLE)
                    .font(UI_SEMIBOLD)
                    .color(TEXT),
                Space::new().width(Fill),
                facts,
            ]
            .align_y(Center),
        )
        .padding([8, 28])
        .into()
    } else {
        Space::new().height(0).into()
    };

    let fg = column![top_bar, preview, container(grid(app)).height(Fill)];
    stack![backdrop, fg].width(Fill).height(Fill).into()
}

/// Renders launch/action errors, notices, and daemon reconnection warnings in Deck mode
/// (where the desktop sidebar is hidden).
pub(super) fn deck_status_banner(app: &App) -> Option<Element<'_, Message>> {
    let (icon, message, color, bg, dismissible) = if let Some((note, is_err)) = &app.notice {
        if *is_err {
            (
                icons::alert(15.0, ERROR),
                note.clone(),
                ERROR,
                Color { a: 0.16, ..ERROR },
                true,
            )
        } else {
            (
                icons::sparkles(15.0, TEXT_MUTED),
                note.clone(),
                TEXT,
                ELEVATED,
                true,
            )
        }
    } else if let Some(err) = &app.connection_error {
        (
            icons::alert(15.0, WARN),
            format!("Reconnecting to sabled: {err}"),
            WARN,
            Color { a: 0.14, ..WARN },
            false,
        )
    } else {
        return None;
    };

    let mut content = row![
        icon,
        text(message)
            .size(SIZE_BODY)
            .font(UI_MEDIUM)
            .color(color)
            .width(Fill),
    ]
    .spacing(10)
    .align_y(Center);
    if dismissible {
        content = content.push(
            button(icons::x(14.0, color))
                .padding([4, 6])
                .style(btn_style(Btn::Quiet(false)))
                .on_press(Message::DismissNotice),
        );
    }

    Some(
        container(content)
            .width(Fill)
            .padding([10, 28])
            .style(panel(
                Some(bg),
                (Color { a: 0.35, ..color }, 1.0, 0.0),
                None,
            ))
            .into(),
    )
}
