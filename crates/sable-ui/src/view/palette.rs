//! Command palette modal view.

use iced::Alignment::Center;
use iced::Element;
use iced::Length::Fill;
use iced::widget::{Space, column, container, row, text_input};
use sable_ipc::ImportSource;

use crate::app::{App, Command, Message, Mode};
use crate::icons;
use crate::model::Section;
use crate::theme::*;

use super::{PALETTE_INPUT, list_btn, meta, modal_shell, primary_store_id, t};

fn command_icon<'a>(app: &App, cmd: &Command, selected: bool) -> Element<'a, Message> {
    let fg = if selected { TEXT } else { TEXT_MUTED };
    let accent = app.accent();
    match cmd {
        Command::Launch(_) => icons::play(14.0, accent),
        Command::Open(slug) => {
            if let Some(g) = app.games.iter().find(|g| g.slug == *slug) {
                let id = primary_store_id(&g.providers);
                let tint = if selected {
                    icons::store_color(id)
                } else {
                    mix(icons::store_color(id), TEXT_MUTED, 0.25)
                };
                icons::store_icon(id, 14.0, tint)
            } else {
                icons::gamepad(14.0, fg)
            }
        }
        Command::SetMode(Mode::Grid) => icons::grid(14.0, fg),
        Command::SetMode(Mode::List) => icons::list(14.0, fg),
        Command::SetMode(Mode::Deck) => icons::gamepad(14.0, fg),
        Command::Section(Section::Library) => icons::library(14.0, fg),
        Command::Section(Section::Stores) => icons::store(14.0, fg),
        Command::Section(Section::Runtimes) => icons::cpu(14.0, fg),
        Command::Section(Section::Health) => icons::activity(14.0, fg),
        Command::Section(Section::Settings) => icons::settings(14.0, fg),
        Command::Import(ImportSource::Steam) => icons::steam(14.0, icons::store_color("steam")),
        Command::Import(ImportSource::Lutris) => icons::lutris(14.0, icons::store_color("lutris")),
        Command::Import(ImportSource::Heroic) => icons::heroic(14.0, icons::store_color("heroic")),
        Command::InstallProton => icons::proton(14.0, fg),
        Command::InstallUmu => icons::package(14.0, fg),
        Command::AddGame => icons::plus(14.0, fg),
        Command::Doctor => icons::activity(14.0, fg),
        Command::RefreshArtwork => icons::image(14.0, fg),
        Command::RefreshMetadata => icons::refresh(14.0, fg),
        Command::SyncAchievements => icons::trophy(14.0, fg),
    }
}

pub(super) fn palette(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let mut list = column![].spacing(2);
    for (pos, &i) in app.palette.results.iter().enumerate() {
        let item = &app.palette_items[i];
        let selected = pos == app.palette.selected;
        let hint_fg = if selected { TEXT } else { TEXT_SUBTLE };
        let body = row![
            command_icon(app, &item.command, selected),
            t(item.label.clone()).color(TEXT),
            Space::new().width(Fill),
            meta(item.hint.clone()).color(hint_fg)
        ]
        .spacing(10)
        .align_y(Center);
        list = list.push(list_btn(
            body,
            selected,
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
    let query = container(
        row![
            icons::search(16.0, TEXT_MUTED),
            text_input("Search games and commands...", &app.palette.query)
                .id(PALETTE_INPUT.clone())
                .on_input(Message::PaletteQuery)
                .on_submit(submit)
                .size(SIZE_HEADING)
                .font(UI)
                .padding([12, 6])
                .width(Fill)
                .style(bare_input),
        ]
        .spacing(8)
        .align_y(Center),
    )
    .padding([0, 14])
    .width(Fill)
    .style(panel(Some(SURFACE), (BORDER_STRONG, 1.0, 8.0), None));
    modal_shell(
        column![query, list].spacing(10).into(),
        640.0,
        12,
        Message::PaletteClose,
        Some(110.0),
    )
}
