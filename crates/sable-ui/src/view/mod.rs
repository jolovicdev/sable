//! Desktop, Deck, and management views.

mod deck;
mod detail;
mod library;
mod palette;
mod sections;
mod sidebar;
mod widgets;

use std::sync::LazyLock;

use iced::Element;
use iced::Length::Fill;
use iced::widget::{column, container, row, stack};

use crate::app::{App, Message, Mode};
use crate::model::Section;
use crate::theme::canvas;

pub(crate) use widgets::{
    card_box, crash_hints_box, dot_badge, dropdown, hairline, heading, icon_label, img_handle,
    list_btn, meta, modal_shell, mono, mono_input, num, pbtn, primary_store_id,
    primary_store_label, qbtn, runner_sandbox_notice, sbtn, t, tabs_bar, toggle, vscroll,
};

pub static GRID_ID: LazyLock<iced::widget::Id> = LazyLock::new(iced::widget::Id::unique);
pub static PALETTE_INPUT: LazyLock<iced::widget::Id> = LazyLock::new(iced::widget::Id::unique);
pub static LIBRARY_SEARCH_INPUT: LazyLock<iced::widget::Id> =
    LazyLock::new(iced::widget::Id::unique);

pub const HERO_HEIGHT: f32 = 340.0;
pub(super) const TOP_BAR: f32 = 64.0;
pub const SIDEBAR_WIDTH: f32 = 244.0;
pub const DECK_SCALE: f32 = 1.15;

pub fn root(app: &App) -> Element<'_, Message> {
    let base: Element<'_, Message> = if app.mode == Mode::Deck {
        if app.detail.is_some() {
            detail::detail(app)
        } else {
            deck::deck_library(app)
        }
    } else if app.detail.is_some() {
        row![sidebar::sidebar(app), detail::detail(app)]
            .height(Fill)
            .into()
    } else {
        let page = match app.section {
            Section::Library => library::library(app),
            Section::Stores => sections::stores_page(app),
            Section::Runtimes => sections::runtimes_page(app),
            Section::Health => sections::health_page(app),
            Section::Settings => sections::settings_page(app),
        };
        row![sidebar::sidebar(app), page].height(Fill).into()
    };

    let base: Element<'_, Message> = if app.mode == Mode::Deck {
        let mut deck_col = column![container(base).height(Fill)];
        if let Some(banner) = deck::deck_status_banner(app) {
            deck_col = deck_col.push(banner);
        }
        deck_col.push(crate::panel_view::hint_bar(app)).into()
    } else {
        base
    };

    let mut layers = stack![container(base).width(Fill).height(Fill).style(canvas)];
    if app.inspector.open && app.detail.is_some() {
        layers = layers.push(crate::panel_view::inspector(app));
    }
    if app.artwork.open && app.detail.is_some() {
        layers = layers.push(crate::panel_view::artwork_picker(app));
    }
    if app.wizard.open {
        layers = layers.push(crate::panel_view::wizard(app));
    }
    if app.palette.open {
        layers = layers.push(palette::palette(app));
    }
    layers.into()
}
