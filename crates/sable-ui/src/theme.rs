//! Design tokens and widget styles.
//!
//! A dark gallery surface where artwork supplies the colour. Two type families
//! (Inter for interface text, JetBrains Mono for logs, paths and environment
//! values), three body sizes, and hairline dividers instead of nested boxes.

use iced::widget::{button, container, overlay, pick_list, scrollable, text_input, toggler};
use iced::{Background, Border, Color, Font, Gradient, Shadow, Theme, Vector, font, gradient};

pub const fn hex(rgb: u32) -> Color {
    Color::from_rgb(
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
    )
}
pub const fn white(a: f32) -> Color {
    Color::from_rgba(1.0, 1.0, 1.0, a)
}
pub const fn black(a: f32) -> Color {
    Color::from_rgba(0.0, 0.0, 0.0, a)
}

pub const CANVAS: Color = hex(0x0B0D10);
pub const SIDEBAR: Color = hex(0x0F1217);
pub const CARD: Color = hex(0x151922);
pub const ELEVATED: Color = hex(0x181D27);
pub const HAIRLINE: Color = white(0.07);
pub const TEXT: Color = hex(0xF2F4F8);
pub const TEXT_SECONDARY: Color = hex(0x9AA3B2);
pub const TEXT_MUTED: Color = hex(0x6E788C);
pub const ACCENT_DEFAULT: Color = hex(0x7AA2F7);
pub const RUNNING: Color = hex(0x3ECF8E);
pub const INSTALLING: Color = hex(0xF5A623);
pub const ERROR: Color = hex(0xF25F5C);
pub const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/icons/dev.sable.Launcher.png");
pub const SCRIM: Color = Color::from_rgba(0.02, 0.02, 0.03, 0.62);

/// Body type scale. Hierarchy comes from weight and colour, not extra sizes.
pub const SIZE_HEADING: f32 = 18.0;
pub const SIZE_BODY: f32 = 14.0;
pub const SIZE_META: f32 = 13.0;
pub const SIZE_TABLE: f32 = 12.0;
pub const SIZE_WORDMARK: f32 = 20.0;
pub const SIZE_DISPLAY: f32 = 48.0;

pub const FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/InterTabular-Regular.ttf"),
    include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf"),
];

pub const UI: Font = Font::with_name("Inter");
pub const UI_MEDIUM: Font = Font {
    weight: font::Weight::Medium,
    ..UI
};
pub const UI_SEMIBOLD: Font = Font {
    weight: font::Weight::Semibold,
    ..UI
};
pub const NUMERIC: Font = Font::with_name("Inter Tabular");
pub const MONOSPACE: Font = Font::with_name("JetBrains Mono");

pub fn theme(accent: Color) -> Theme {
    let p = iced::theme::Palette {
        background: CANVAS,
        text: TEXT,
        primary: accent,
        success: RUNNING,
        warning: INSTALLING,
        danger: ERROR,
    };
    Theme::custom("Sable", p)
}

fn border(color: Color, width: f32, radius: f32) -> Border {
    Border {
        color,
        width,
        radius: radius.into(),
    }
}

fn shadow(a: f32, x: f32, y: f32, blur: f32) -> Shadow {
    Shadow {
        color: black(a),
        offset: Vector::new(x, y),
        blur_radius: blur,
    }
}

pub fn canvas(_: &Theme) -> container::Style {
    container::Style {
        background: Some(CANVAS.into()),
        text_color: Some(TEXT),
        ..Default::default()
    }
}

pub fn panel(
    bg: Option<Color>,
    b: (Color, f32, f32),
    sh: Option<(f32, f32, f32, f32)>,
) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: bg.map(Into::into),
        border: border(b.0, b.1, b.2),
        shadow: sh.map_or_else(Shadow::default, |(a, x, y, r)| shadow(a, x, y, r)),
        ..Default::default()
    }
}

pub fn box_bg(bg: Option<Color>, radius: f32) -> impl Fn(&Theme) -> container::Style {
    panel(bg, (Color::TRANSPARENT, 0.0, radius), None)
}

pub fn fade<const N: usize>(stops: [(f32, Color); N]) -> impl Fn(&Theme) -> container::Style {
    move |_| {
        let g = stops
            .into_iter()
            .fold(gradient::Linear::new(std::f32::consts::PI), |l, (o, c)| {
                l.add_stop(o, c)
            });
        container::Style {
            background: Some(Background::Gradient(Gradient::Linear(g))),
            ..Default::default()
        }
    }
}

pub fn progress_bar(_: &Theme) -> iced::widget::progress_bar::Style {
    iced::widget::progress_bar::Style {
        background: white(0.06).into(),
        bar: INSTALLING.into(),
        border: border(Color::TRANSPARENT, 0.0, 2.0),
    }
}

#[derive(Clone, Copy)]
pub enum Btn {
    Quiet(bool),
    Search,
    Primary(Color),
    Segment(bool),
    Tab(bool),
    Row(bool, Color),
    Nav(bool),
}

pub fn btn_style(kind: Btn) -> impl Fn(&Theme, button::Status) -> button::Style {
    btn_ring(kind, false, Color::TRANSPARENT)
}

pub fn btn_ring(
    kind: Btn,
    focused: bool,
    ring: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    use button::Status::*;
    move |_, st| {
        let (hov, press) = (matches!(st, Hovered), matches!(st, Hovered | Pressed));
        let fg_if = |on| if on { TEXT } else { TEXT_SECONDARY };
        let (bg, fg, radius) = match kind {
            Btn::Quiet(a) => ((press && !a).then(|| white(0.04)), fg_if(a || press), 6.0),
            Btn::Search => (Some(white(0.04)), fg_if(press), 8.0),
            Btn::Primary(c) => {
                let a = match st {
                    Active => c.a,
                    Hovered => 0.9,
                    Pressed => 0.8,
                    Disabled => 0.4,
                };
                (Some(Color { a, ..c }), CANVAS, 8.0)
            }
            Btn::Segment(s) => {
                let c = if s {
                    white(0.10)
                } else if hov {
                    white(0.04)
                } else {
                    Color::TRANSPARENT
                };
                (Some(c), fg_if(s), 6.0)
            }
            Btn::Tab(a) => (None, fg_if(a || hov), 0.0),
            Btn::Row(s, c) => (
                if s {
                    Some(Color { a: 0.14, ..c })
                } else {
                    hov.then(|| white(0.04))
                },
                TEXT,
                6.0,
            ),
            Btn::Nav(a) => ((!a && hov).then(|| white(0.035)), fg_if(a), 6.0),
        };
        let b = if focused {
            border(ring, 2.0, 8.0)
        } else if matches!(kind, Btn::Search) {
            border(HAIRLINE, 1.0, 8.0)
        } else {
            border(Color::TRANSPARENT, 0.0, radius)
        };
        button::Style {
            background: bg.map(Into::into),
            text_color: fg,
            border: b,
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

pub fn search_field(_: &Theme, status: text_input::Status) -> text_input::Style {
    let f = matches!(status, text_input::Status::Focused { .. });
    text_input::Style {
        background: white(if f { 0.06 } else { 0.04 }).into(),
        border: border(if f { white(0.16) } else { HAIRLINE }, 1.0, 8.0),
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT,
        selection: Color::from_rgba(0.48, 0.64, 0.97, 0.35),
    }
}

pub fn scrollbar(_: &Theme, status: scrollable::Status) -> scrollable::Style {
    let active = !matches!(status, scrollable::Status::Active { .. });
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: white(if active { 0.18 } else { 0.08 }).into(),
            border: border(Color::TRANSPARENT, 0.0, 4.0),
        },
    };
    let auto_scroll = scrollable::AutoScroll {
        background: ELEVATED.into(),
        border: Border::default(),
        shadow: Shadow::default(),
        icon: TEXT_SECONDARY,
    };
    scrollable::Style {
        container: Default::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll,
    }
}

/// Interface accent from an artwork palette (OKLCH), or the default accent.
pub fn accent_from(oklch: Option<[f32; 3]>) -> Color {
    let Some([l, c, h]) = oklch else {
        return ACCENT_DEFAULT;
    };
    let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let enc = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    Color::from_rgb(
        enc(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_),
        enc(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_),
        enc(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_),
    )
}

pub fn dropdown(_: &Theme, status: pick_list::Status) -> pick_list::Style {
    let h = matches!(
        status,
        pick_list::Status::Hovered | pick_list::Status::Opened { .. }
    );
    pick_list::Style {
        text_color: TEXT,
        placeholder_color: TEXT_MUTED,
        handle_color: TEXT_SECONDARY,
        background: white(if h { 0.07 } else { 0.04 }).into(),
        border: border(if h { white(0.14) } else { HAIRLINE }, 1.0, 8.0),
    }
}

pub fn dropdown_menu(accent: Color) -> impl Fn(&Theme) -> overlay::menu::Style {
    move |_| overlay::menu::Style {
        background: ELEVATED.into(),
        border: border(white(0.10), 1.0, 8.0),
        text_color: TEXT_SECONDARY,
        selected_text_color: TEXT,
        selected_background: Color { a: 0.18, ..accent }.into(),
        shadow: shadow(0.5, 0.0, 12.0, 32.0),
    }
}

pub fn switch(accent: Color) -> impl Fn(&Theme, toggler::Status) -> toggler::Style {
    use toggler::Status::*;
    move |_, st| {
        let on = matches!(
            st,
            Active { is_toggled: true } | Hovered { is_toggled: true }
        );
        let hov = matches!(st, Hovered { .. });
        let bg = if on {
            accent
        } else {
            white(if hov { 0.16 } else { 0.10 })
        };
        toggler::Style {
            background: bg.into(),
            background_border_width: 0.0,
            background_border_color: Color::TRANSPARENT,
            foreground: if on { CANVAS } else { TEXT_SECONDARY }.into(),
            foreground_border_width: 0.0,
            foreground_border_color: Color::TRANSPARENT,
            text_color: None,
            border_radius: None,
            padding_ratio: 0.18,
        }
    }
}

/// Linear interpolation between two colours.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x, y| x + (y - x) * t;
    Color::from_rgba(
        lerp(a.r, b.r),
        lerp(a.g, b.g),
        lerp(a.b, b.b),
        lerp(a.a, b.a),
    )
}
