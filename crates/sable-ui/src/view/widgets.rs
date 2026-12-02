//! Shared UI primitives and reusable components.

use iced::Alignment::Center;
use iced::Length::{self, Fill, Shrink};
use iced::widget::{
    Space, button, column, container, image, mouse_area, opaque, pick_list, row, scrollable, stack,
    text, text_input, toggler,
};
use iced::{Color, Element, padding};
use sable_core::RunnerKind;

use crate::format;
use crate::theme::{self, *};

pub(crate) fn t<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(SIZE_BODY).font(UI)
}

pub(crate) fn meta<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(SIZE_SM).font(UI).color(TEXT_MUTED)
}

pub(crate) fn num<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(SIZE_SM).font(NUMERIC).color(TEXT_MUTED)
}

pub(crate) fn mono<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(s).size(SIZE_SM).font(MONOSPACE)
}

pub(crate) fn img_handle(p: &camino::Utf8Path) -> image::Handle {
    image::Handle::from_path(p.as_std_path())
}

pub(crate) fn dot_badge<'a, M: 'a>(c: Color) -> Element<'a, M> {
    container(Space::new().width(8).height(8))
        .style(box_bg(Some(c), 4.0))
        .into()
}

pub(crate) fn heading<'a, M: 'a>(s: impl text::IntoFragment<'a>) -> Element<'a, M> {
    container(text(s).size(SIZE_HEADING).font(UI_SEMIBOLD).color(TEXT))
        .padding(padding::top(4).bottom(2))
        .into()
}

pub(crate) fn hairline<'a, M: 'a>() -> Element<'a, M> {
    container(Space::new().height(1))
        .width(Fill)
        .height(1)
        .style(box_bg(Some(BORDER), 0.0))
        .into()
}

pub(crate) fn card_box<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(surface_card())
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

pub(crate) fn sbtn<'a, M: Clone + 'a>(
    label: impl text::IntoFragment<'a>,
    pad: [u16; 2],
    msg: M,
) -> button::Button<'a, M> {
    button(t(label).font(UI_MEDIUM))
        .padding(pad)
        .style(btn_style(Btn::Surface))
        .on_press(msg)
}

pub(crate) fn pbtn<'a, M: Clone + 'a>(
    label: impl text::IntoFragment<'a>,
    accent: Color,
    pad: [u16; 2],
    msg: M,
) -> button::Button<'a, M> {
    button(t(label).font(UI_SEMIBOLD).color(on_accent(accent)))
        .padding(pad)
        .style(btn_style(Btn::Primary(accent)))
        .on_press(msg)
}

pub(crate) fn icon_label<'a, M: 'a>(
    icon: Element<'a, M>,
    label: impl text::IntoFragment<'a>,
    color: Color,
) -> Element<'a, M> {
    row![icon, t(label).font(UI_MEDIUM).color(color)]
        .spacing(8)
        .align_y(Center)
        .into()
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
    focused: Option<usize>,
    items: impl IntoIterator<Item = (Element<'a, M>, String, T)>,
    to_msg: fn(T) -> M,
    accent: Color,
    pad_y: u16,
    spacing: f32,
) -> Element<'a, M> {
    items
        .into_iter()
        .enumerate()
        .fold(row![].spacing(spacing), |r, (idx, (icon, label, which))| {
            let active = current == which;
            let ring = if focused == Some(idx) {
                accent
            } else {
                Color::TRANSPARENT
            };
            let line = container(Space::new().height(2))
                .width(Fill)
                .height(2)
                .style(box_bg(active.then_some(accent), 0.0));
            let b = button(
                row![
                    icon,
                    t(label)
                        .font(if active { UI_SEMIBOLD } else { UI })
                        .color(if active { TEXT } else { TEXT_MUTED }),
                ]
                .spacing(6)
                .align_y(Center),
            )
            .padding([pad_y, 0])
            .style(btn_style(Btn::Tab(active)))
            .on_press(to_msg(which));
            r.push(
                container(column![b, line].width(Shrink))
                    .padding([0, 6])
                    .style(panel(None, (ring, 2.0, 6.0), None)),
            )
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
        (BORDER_STRONG, 1.0, 12.0),
        Some((0.60, 0.0, 24.0, 64.0)),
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
        .size(SIZE_SM)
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
                    item.push(mono(format::clip(&h.evidence, 160)).color(TEXT_SUBTLE))
                } else {
                    item.padding([6, 0])
                })
            },
        )
        .into()
}

/// Primary storefront provider ID for a game, skipping achievement-only providers like RetroAchievements.
pub(crate) fn primary_store_id(providers: &[String]) -> &str {
    providers
        .iter()
        .find(|p| p.as_str() != "retroachievements")
        .map(String::as_str)
        .unwrap_or("local")
}

/// Primary storefront label for a game, skipping achievement-only providers like RetroAchievements.
pub(crate) fn primary_store_label(providers: &[String]) -> &str {
    format::store_label(primary_store_id(providers))
}

/// Notice whether a runner already provides its own sandbox or container.
pub(crate) fn runner_sandbox_notice(runner: &RunnerKind) -> Option<&'static str> {
    match runner {
        RunnerKind::Steam => Some(
            "Steam manages its own container runtime (Steam Linux Runtime). Enabling Bubblewrap around Steam may prevent games from launching.",
        ),
        RunnerKind::Flatpak => Some(
            "Flatpak already runs inside its own sandbox. Wrapping flatpak inside Bubblewrap is not supported.",
        ),
        RunnerKind::ProtonUmu => Some(
            "Bubblewrap sandboxing is not supported on Proton (umu-run) because pressure-vessel already creates an internal container. Use standalone Wine if outer Bubblewrap isolation is needed.",
        ),
        _ => None,
    }
}
