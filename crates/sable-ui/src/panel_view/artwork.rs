//! Artwork picker modal view.

use iced::Alignment::Center;
use iced::Element;
use iced::Length::{Fill, Shrink};
use iced::widget::{Space, button, column, container, image, row, text, text_input};
use sable_core::records::MediaKind;

use crate::app::{App, Message};
use crate::format;
use crate::icons;
use crate::panels::ArtworkMsg;
use crate::theme::*;
use crate::view::{hairline, img_handle, meta, modal_shell, num, t, vscroll};

pub fn artwork_picker(app: &App) -> Element<'_, Message> {
    artwork_picker_view(app).map(Message::Artwork)
}

fn artwork_picker_view(app: &App) -> Element<'_, ArtworkMsg> {
    let a = &app.artwork;
    let accent = app.accent();
    let title = app
        .detail
        .as_ref()
        .map(|d| format!("Artwork · {}", d.game.title))
        .unwrap_or_else(|| "Artwork".into());

    let head = row![
        text(title).size(SIZE_HEADING).font(UI_SEMIBOLD).color(TEXT),
        Space::new().width(Fill),
        button(icons::x(16.0, TEXT_MUTED))
            .padding([6, 8])
            .style(btn_style(Btn::Quiet(false)))
            .on_press(ArtworkMsg::Close),
    ]
    .align_y(Center);

    let kinds: [(Element<'_, ArtworkMsg>, &'static str, MediaKind); 4] = [
        (
            icons::image(
                14.0,
                if a.kind == MediaKind::Cover {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            "Cover",
            MediaKind::Cover,
        ),
        (
            icons::sparkles(
                14.0,
                if a.kind == MediaKind::HeroBanner {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            "Hero banner",
            MediaKind::HeroBanner,
        ),
        (
            icons::star(
                14.0,
                if a.kind == MediaKind::Logo {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            "Logo",
            MediaKind::Logo,
        ),
        (
            icons::grid(
                14.0,
                if a.kind == MediaKind::Icon {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            "Icon",
            MediaKind::Icon,
        ),
    ];
    let kind_tabs = kinds
        .into_iter()
        .fold(row![].spacing(18), |r, (ico, lbl, k)| {
            let active = a.kind == k;
            let line = container(Space::new().height(2))
                .width(Fill)
                .height(2)
                .style(box_bg(active.then_some(accent), 0.0));
            let b = button(
                row![
                    ico,
                    t(lbl)
                        .font(if active { UI_SEMIBOLD } else { UI })
                        .color(if active { TEXT } else { TEXT_MUTED }),
                ]
                .spacing(6)
                .align_y(Center),
            )
            .padding([8, 0])
            .style(btn_style(Btn::Tab(active)))
            .on_press_maybe((!a.applying).then_some(ArtworkMsg::Kind(k)));
            r.push(column![b, line].width(Shrink))
        });

    let mut query_in = text_input("Search SteamGridDB...", &a.query)
        .on_input(ArtworkMsg::Query)
        .size(SIZE_BODY)
        .padding([8, 12])
        .width(Fill)
        .style(search_field);
    if !a.applying {
        query_in = query_in.on_submit(ArtworkMsg::Search);
    }

    let search_fg = on_accent(accent);
    let search_btn = button(
        row![
            icons::search(14.0, search_fg),
            t("Search").font(UI_SEMIBOLD).color(search_fg),
        ]
        .spacing(6)
        .align_y(Center),
    )
    .padding([8, 14])
    .style(btn_style(Btn::Primary(accent)))
    .on_press_maybe((!a.applying).then_some(ArtworkMsg::Search));
    let browse_btn = button(
        row![
            icons::folder(14.0, TEXT),
            t("Browse local image...").font(UI_MEDIUM).color(TEXT),
        ]
        .spacing(6)
        .align_y(Center),
    )
    .padding([8, 14])
    .style(btn_style(Btn::Surface))
    .on_press_maybe((!a.applying).then_some(ArtworkMsg::BrowseLocal));

    let search_bar = row![query_in, search_btn, browse_btn]
        .spacing(8)
        .align_y(Center);

    let (thumb_w, thumb_h) = match a.kind {
        MediaKind::Cover => (180.0, 240.0),
        MediaKind::HeroBanner => (384.0, 128.0),
        MediaKind::Logo => (248.0, 110.0),
        MediaKind::Icon => (136.0, 136.0),
    };
    let cols: usize = match a.kind {
        MediaKind::Cover => 4,
        MediaKind::HeroBanner => 2,
        MediaKind::Logo => 3,
        MediaKind::Icon => 5,
    };
    let max_chars = ((thumb_w / 8.0) as usize).max(12);

    let grid_body: Element<'_, ArtworkMsg> = if a.applying {
        container(meta("Downloading and applying artwork..."))
            .padding(32)
            .width(Fill)
            .align_x(Center)
            .into()
    } else if a.loading {
        container(meta("Searching artwork sources..."))
            .padding(32)
            .width(Fill)
            .align_x(Center)
            .into()
    } else if a.candidates.is_empty() {
        container(meta(
            "No candidates found. Try another search or browse a local image file.",
        ))
        .padding(32)
        .width(Fill)
        .align_x(Center)
        .into()
    } else {
        let mut grid_col = column![].spacing(12);
        for chunk in a.candidates.chunks(cols) {
            let mut r = row![].spacing(12);
            for cand in chunk {
                let pic: Element<'_, ArtworkMsg> = match &cand.thumb_path {
                    Some(p) => container(
                        image(img_handle(p))
                            .width(thumb_w)
                            .height(thumb_h)
                            .content_fit(iced::ContentFit::Contain)
                            .border_radius(6.0),
                    )
                    .width(thumb_w)
                    .height(thumb_h)
                    .align_x(Center)
                    .align_y(Center)
                    .clip(true)
                    .style(box_bg(Some(SURFACE_ALT), 6.0))
                    .into(),
                    None => container(icons::image(24.0, TEXT_SUBTLE))
                        .width(thumb_w)
                        .height(thumb_h)
                        .align_x(Center)
                        .align_y(Center)
                        .style(box_bg(Some(SURFACE_ALT), 6.0))
                        .into(),
                };
                let dims = match (cand.width, cand.height) {
                    (Some(w), Some(h)) => format!("{w}×{h}"),
                    _ => String::new(),
                };
                let src_tint = mix(icons::store_color(&cand.source), TEXT_MUTED, 0.20);
                let caption = row![
                    icons::store_icon(&cand.source, 12.0, src_tint),
                    meta(format::clip(
                        &cand.source,
                        max_chars.saturating_sub(10).max(8)
                    ))
                    .color(TEXT_MUTED),
                    Space::new().width(Fill),
                    num(dims).color(TEXT_SUBTLE),
                ]
                .spacing(5)
                .width(thumb_w)
                .align_y(Center);
                let card = button(column![pic, caption].spacing(6).width(thumb_w))
                    .padding(8)
                    .style(btn_style(Btn::Surface))
                    .on_press(ArtworkMsg::SelectUrl(cand.url.clone()));
                r = r.push(card);
            }
            grid_col = grid_col.push(r);
        }
        let rows = a.candidates.len().div_ceil(cols);
        let scroll_h =
            ((rows as f32) * (thumb_h + 44.0) + (rows.saturating_sub(1) as f32) * 12.0).min(420.0);
        vscroll(grid_col.width(Fill))
            .width(Fill)
            .height(scroll_h)
            .into()
    };

    let err_el: Element<'_, ArtworkMsg> = match &a.error {
        Some(e) => meta(e.clone()).color(ERROR).into(),
        None => Space::new().height(0).into(),
    };

    let content = column![head, kind_tabs, hairline(), search_bar, err_el, grid_body].spacing(12);
    modal_shell(content.into(), 880.0, 22, ArtworkMsg::Close, None)
}
