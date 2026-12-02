//! Controller hint bar along the bottom of Deck mode.

use iced::Alignment::Center;
use iced::Element;
use iced::Length::Fill;
use iced::widget::{Space, container, row, text};

use crate::app::{App, Message};
use crate::gamepad::{Family, Pad};
use crate::theme::*;

/// Controller hints along the bottom of Deck mode.
pub fn hint_bar(app: &App) -> Element<'_, Message> {
    let family = app.pad.unwrap_or(Family::Xbox);
    let glyph = |label_txt: &str| {
        container(
            text(label_txt.to_string())
                .size(SIZE_SM)
                .font(UI_SEMIBOLD)
                .color(CANVAS),
        )
        .padding([2, 8])
        .style(box_bg(Some(TEXT), 10.0))
    };
    let label = |s: &'static str| text(s).size(SIZE_BODY).font(UI_MEDIUM).color(TEXT);
    let item = |p: Pad, s: &'static str| {
        row![glyph(family.glyph(p)), label(s)]
            .spacing(8)
            .align_y(Center)
    };

    let detail = app.detail.is_some();
    let mut r = row![
        Space::new().width(Fill),
        item(
            Pad::Confirm,
            if app.inspector.open {
                "Toggle"
            } else if detail {
                "Play"
            } else {
                "Open"
            },
        ),
    ]
    .spacing(24)
    .align_y(Center);

    if detail {
        r = r
            .push(item(Pad::Inspect, "Settings"))
            .push(item(Pad::Back, "Back"));
    } else {
        let play_lbl = if app
            .focused_game()
            .is_some_and(|g| app.running_session(g.id).is_some())
        {
            "Stop"
        } else {
            "Play"
        };
        r = r.push(item(Pad::Inspect, play_lbl));
    }

    let tabs = row![
        glyph(family.glyph(Pad::PrevTab)),
        glyph(family.glyph(Pad::NextTab)),
        label(if app.inspector.open || detail {
            "Tabs"
        } else {
            "Views"
        }),
    ]
    .spacing(8)
    .align_y(Center);

    let exit_hint = item(Pad::Guide, "Exit");

    container(
        r.push(item(Pad::Search, "Search"))
            .push(tabs)
            .push(exit_hint),
    )
    .width(Fill)
    .height(56)
    .padding([0, 32])
    .align_y(Center)
    .style(panel(Some(ELEVATED), (BORDER, 1.0, 0.0), None))
    .into()
}
