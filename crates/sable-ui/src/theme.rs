//! Obsidian-ink design tokens and widget styles.
//!
//! Two type families (Inter with tabular figures for UI, JetBrains Mono only for
//! filesystem paths, logs and environment values), three body sizes (`17`, `14`,
//! `13` px) plus exempt display/page titles, and crisp specular hairlines.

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

pub const CANVAS: Color = hex(0x090B10);
pub const SIDEBAR: Color = hex(0x0D1017);
pub const RAIL: Color = SIDEBAR;
pub const SURFACE: Color = hex(0x131722);
pub const CARD: Color = SURFACE;
pub const SURFACE_ALT: Color = hex(0x181D2B);
pub const ELEVATED: Color = hex(0x151A26);
pub const BORDER: Color = white(0.08);
pub const BORDER_STRONG: Color = white(0.16);
pub const HAIRLINE: Color = BORDER;

pub const TEXT: Color = hex(0xF3F5FA);
pub const TEXT_MUTED: Color = hex(0x98A2B8);
pub const TEXT_SUBTLE: Color = hex(0x68738A);
pub const TEXT_SECONDARY: Color = TEXT_MUTED;

pub const ACCENT_DEFAULT: Color = hex(0x4F8CFF);
pub const RUNNING: Color = hex(0x34D399);
pub const PASS: Color = RUNNING;
pub const WARN: Color = hex(0xFBBF24);
pub const INSTALLING: Color = WARN;
pub const ERROR: Color = hex(0xF87171);
pub const SANDBOX: Color = hex(0x38BDF8);

pub const PROTON_PLATINUM: Color = hex(0xA5F3FC);
pub const PROTON_GOLD: Color = hex(0xFBBF24);
pub const PROTON_SILVER: Color = hex(0xCBD5E1);
pub const PROTON_BRONZE: Color = hex(0xFB923C);
pub const PROTON_BORKED: Color = hex(0xF87171);

pub const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/icons/dev.sable.Launcher.png");
pub const SCRIM: Color = Color::from_rgba(0.02, 0.02, 0.04, 0.72);

pub const SIZE_HEADING: f32 = 17.0;
pub const SIZE_BODY: f32 = 14.0;
pub const SIZE_SM: f32 = 13.0;
pub const SIZE_WORDMARK: f32 = 19.0;
pub const SIZE_PAGE_TITLE: f32 = 24.0;
pub const SIZE_DISPLAY: f32 = 36.0;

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
        warning: WARN,
        danger: ERROR,
    };
    Theme::custom("Sable", p)
}

pub fn protondb_color(tier: &str) -> Color {
    match tier.to_ascii_lowercase().as_str() {
        "platinum" => PROTON_PLATINUM,
        "gold" => PROTON_GOLD,
        "silver" => PROTON_SILVER,
        "bronze" => PROTON_BRONZE,
        "borked" => PROTON_BORKED,
        _ => TEXT_MUTED,
    }
}

pub fn on_accent(c: Color) -> Color {
    let lum = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    if lum > 0.36 { CANVAS } else { TEXT }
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

pub fn surface_card() -> impl Fn(&Theme) -> container::Style {
    panel(Some(SURFACE), (BORDER, 1.0, 10.0), None)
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
        background: white(0.08).into(),
        bar: ACCENT_DEFAULT.into(),
        border: border(Color::TRANSPARENT, 0.0, 3.0),
    }
}

pub fn progress_bar_colored(color: Color) -> impl Fn(&Theme) -> iced::widget::progress_bar::Style {
    move |_| iced::widget::progress_bar::Style {
        background: white(0.08).into(),
        bar: color.into(),
        border: border(Color::TRANSPARENT, 0.0, 3.0),
    }
}

#[derive(Clone, Copy)]
pub enum Btn {
    Quiet(bool),
    Surface,
    Search,
    Primary(Color),
    Danger,
    Segment(bool),
    Tab(bool),
    Row(bool, Color),
    Nav(bool),
    PlayPill,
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
        let (hov, press) = (matches!(st, Hovered), matches!(st, Pressed));
        let fg_if = |on| if on { TEXT } else { TEXT_MUTED };
        let (bg, fg, radius, border_col, border_w) = match kind {
            Btn::Quiet(a) => (
                if a {
                    Some(white(0.09))
                } else if press {
                    Some(white(0.08))
                } else if hov {
                    Some(white(0.05))
                } else {
                    None
                },
                fg_if(a || hov || press),
                8.0,
                if a { BORDER_STRONG } else { Color::TRANSPARENT },
                if a { 1.0 } else { 0.0 },
            ),
            Btn::Surface => (
                Some(if press {
                    SURFACE_ALT
                } else if hov {
                    hex(0x1E2536)
                } else {
                    SURFACE
                }),
                TEXT,
                8.0,
                if hov { BORDER_STRONG } else { BORDER },
                1.0,
            ),
            Btn::Search => (
                Some(if hov { white(0.06) } else { white(0.04) }),
                fg_if(hov || press),
                8.0,
                BORDER,
                1.0,
            ),
            Btn::Primary(c) => {
                let bg = match st {
                    Active => c,
                    Hovered => mix(c, TEXT, 0.12),
                    Pressed => mix(c, CANVAS, 0.15),
                    Disabled => Color { a: 0.4, ..c },
                };
                (Some(bg), on_accent(c), 8.0, Color::TRANSPARENT, 0.0)
            }
            Btn::Danger => {
                let bg = match st {
                    Active => Color { a: 0.16, ..ERROR },
                    Hovered => Color { a: 0.26, ..ERROR },
                    Pressed => Color { a: 0.34, ..ERROR },
                    Disabled => Color { a: 0.08, ..ERROR },
                };
                (Some(bg), ERROR, 8.0, Color { a: 0.35, ..ERROR }, 1.0)
            }
            Btn::Segment(s) => {
                let c = if s {
                    SURFACE_ALT
                } else if hov {
                    white(0.05)
                } else {
                    Color::TRANSPARENT
                };
                (
                    Some(c),
                    fg_if(s || hov),
                    6.0,
                    if s { BORDER_STRONG } else { Color::TRANSPARENT },
                    if s { 1.0 } else { 0.0 },
                )
            }
            Btn::Tab(a) => (None, fg_if(a || hov), 0.0, Color::TRANSPARENT, 0.0),
            Btn::Row(s, c) => (
                if s {
                    Some(Color { a: 0.15, ..c })
                } else if hov {
                    Some(white(0.04))
                } else {
                    None
                },
                TEXT,
                8.0,
                if s {
                    Color { a: 0.35, ..c }
                } else {
                    Color::TRANSPARENT
                },
                if s { 1.0 } else { 0.0 },
            ),
            Btn::Nav(a) => (
                if a {
                    Some(white(0.08))
                } else if hov {
                    Some(white(0.04))
                } else {
                    None
                },
                fg_if(a || hov),
                8.0,
                Color::TRANSPARENT,
                0.0,
            ),
            Btn::PlayPill => (
                Some(if press {
                    Color::from_rgba(0.05, 0.07, 0.10, 0.92)
                } else if hov {
                    Color::from_rgba(0.08, 0.10, 0.15, 0.88)
                } else {
                    Color::from_rgba(0.05, 0.07, 0.10, 0.76)
                }),
                TEXT,
                22.0,
                BORDER_STRONG,
                1.0,
            ),
        };
        let b = if focused {
            border(ring, 2.0, radius)
        } else {
            border(border_col, border_w, radius)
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
        background: if f { SURFACE_ALT } else { SURFACE }.into(),
        border: border(if f { ACCENT_DEFAULT } else { BORDER }, 1.0, 8.0),
        icon: TEXT_MUTED,
        placeholder: TEXT_SUBTLE,
        value: TEXT,
        selection: Color {
            a: 0.32,
            ..ACCENT_DEFAULT
        },
    }
}

pub fn bare_input(_: &Theme, _: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: Color::TRANSPARENT.into(),
        border: Border::default(),
        icon: TEXT_MUTED,
        placeholder: TEXT_SUBTLE,
        value: TEXT,
        selection: Color {
            a: 0.32,
            ..ACCENT_DEFAULT
        },
    }
}

pub fn scrollbar(_: &Theme, status: scrollable::Status) -> scrollable::Style {
    let active = !matches!(status, scrollable::Status::Active { .. });
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: white(if active { 0.22 } else { 0.10 }).into(),
            border: border(Color::TRANSPARENT, 0.0, 4.0),
        },
    };
    let auto_scroll = scrollable::AutoScroll {
        background: ELEVATED.into(),
        border: Border::default(),
        shadow: Shadow::default(),
        icon: TEXT_MUTED,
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
        placeholder_color: TEXT_SUBTLE,
        handle_color: TEXT_MUTED,
        background: if h { SURFACE_ALT } else { SURFACE }.into(),
        border: border(if h { BORDER_STRONG } else { BORDER }, 1.0, 8.0),
    }
}

pub fn dropdown_menu(accent: Color) -> impl Fn(&Theme) -> overlay::menu::Style {
    move |_| overlay::menu::Style {
        background: ELEVATED.into(),
        border: border(BORDER_STRONG, 1.0, 8.0),
        text_color: TEXT_MUTED,
        selected_text_color: TEXT,
        selected_background: Color { a: 0.20, ..accent }.into(),
        shadow: shadow(0.55, 0.0, 12.0, 32.0),
    }
}

pub fn switch(accent: Color) -> impl Fn(&Theme, toggler::Status) -> toggler::Style {
    use toggler::Status::*;
    move |_, st| {
        let (on, disabled, hov) = match st {
            Active { is_toggled } => (is_toggled, false, false),
            Hovered { is_toggled } => (is_toggled, false, true),
            Disabled { is_toggled } => (is_toggled, true, false),
        };
        let bg = match (on, disabled) {
            (true, false) => accent,
            (true, true) => Color { a: 0.40, ..accent },
            (false, false) => white(if hov { 0.18 } else { 0.12 }),
            (false, true) => white(0.07),
        };
        let fg = if disabled {
            TEXT_SUBTLE
        } else if on {
            on_accent(accent)
        } else {
            TEXT
        };
        toggler::Style {
            background: bg.into(),
            background_border_width: 0.0,
            background_border_color: Color::TRANSPARENT,
            foreground: fg.into(),
            foreground_border_width: 0.0,
            foreground_border_color: Color::TRANSPARENT,
            text_color: Some(if disabled { TEXT_SUBTLE } else { TEXT }),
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
