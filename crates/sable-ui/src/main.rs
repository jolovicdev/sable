//! `sable`: the Sable desktop and controller interface.

use sable_ui::app::{self, App, Mode};
use sable_ui::theme;

fn main() -> iced::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let deck = args.iter().any(|a| a == "--deck");
    let mode = if deck { Mode::Deck } else { Mode::Grid };
    // `--screenshot <file> [--open <game>]` saves the window to a PNG once loaded, then exits.
    let capture = value("--screenshot").map(|p| app::CapturePlan::new(p.into(), value("--open")));
    let size = if deck {
        iced::Size::new(1280.0, 800.0)
    } else {
        iced::Size::new(1600.0, 960.0)
    };
    let app = iced::application(
        move || {
            let (mut state, task) = App::boot(mode);
            state.capture = capture.clone();
            (state, task)
        },
        app::update,
        app::view,
    )
    .title(App::title)
    .theme(App::theme)
    .subscription(App::subscription)
    .default_font(theme::UI)
    .antialiasing(true)
    .window_size(size);
    theme::FONTS.iter().fold(app, |a, f| a.font(*f)).run()
}
