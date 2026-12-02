//! Game detail page: hero stage, overview, achievements, sessions, snapshots, and logs.

use iced::Alignment::{self, Center};
use iced::Length::{Fill, FillPortion};
use iced::widget::{
    Space, button, column, container, image, opaque, progress_bar, row, scrollable, shader, stack,
    text, text_input,
};
use iced::{Color, Element, padding};
use sable_core::records::{MediaKind, SessionKind};
use sable_core::{InstallState, SessionState};
use sable_ipc::{LogStream, SessionInfo};

use crate::app::{AchievementFilter, App, DetailTab, Message, Mode, is_installable_store};
use crate::focus::Zone;
use crate::format;
use crate::icons;
use crate::inspector::Tab;
use crate::panels::{ArtworkMsg, InspectorMsg};
use crate::theme::{self, *};

use super::library::library;
use super::{
    HERO_HEIGHT, TOP_BAR, card_box, crash_hints_box, dot_badge, dropdown, hairline, heading,
    icon_label, img_handle, meta, mono, num, qbtn, sbtn, t, tabs_bar, toggle, vscroll,
};

pub(super) fn detail(app: &App) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return library(app);
    };
    let g = &d.game;
    let accent = app.accent();
    let summary_match = app.games.iter().find(|x| x.id == g.id);
    let sandbox_enabled = summary_match.is_some_and(|x| x.sandbox_enabled);

    let backdrop: Element<'_, Message> = match &app.hero {
        Some(art) => {
            let fallback = image(art.fallback_handle(3.8))
                .width(Fill)
                .height(HERO_HEIGHT)
                .content_fit(iced::ContentFit::Fill)
                .opacity(if art.crisp { 0.48_f32 } else { 0.32_f32 });
            let scrim = container(Space::new().width(Fill).height(HERO_HEIGHT)).style(fade([
                (0.0, Color { a: 0.25, ..CANVAS }),
                (0.55, Color { a: 0.68, ..CANVAS }),
                (1.0, CANVAS),
            ]));
            let gpu = shader(crate::hero::Backdrop {
                art: art.clone(),
                canvas: CANVAS,
                dim: 0.85,
            })
            .width(Fill)
            .height(HERO_HEIGHT);
            stack![fallback, scrim, gpu]
                .width(Fill)
                .height(HERO_HEIGHT)
                .into()
        }
        None => container(Space::new().width(Fill).height(HERO_HEIGHT))
            .style(fade([(0.0, Color { a: 0.24, ..accent }), (1.0, CANVAS)]))
            .into(),
    };

    let cover_el: Element<'_, Message> = match d.media.iter().find(|m| m.kind == MediaKind::Cover) {
        Some(m) => container(
            image(img_handle(&m.local_path))
                .width(160)
                .height(240)
                .content_fit(iced::ContentFit::Cover)
                .border_radius(10.0),
        )
        .width(160)
        .height(240)
        .clip(true)
        .style(panel(
            Some(SURFACE),
            (BORDER_STRONG, 1.0, 10.0),
            Some((0.55, 0.0, 12.0, 28.0)),
        ))
        .into(),
        None => container(icons::gamepad(36.0, TEXT_SUBTLE))
            .width(160)
            .height(240)
            .align_x(Center)
            .align_y(Center)
            .style(panel(Some(SURFACE), (BORDER, 1.0, 10.0), None))
            .into(),
    };

    let title_el: Element<'_, Message> = match d.media.iter().find(|m| m.kind == MediaKind::Logo) {
        Some(m) => image(img_handle(&m.local_path))
            .height(84)
            .content_fit(iced::ContentFit::Contain)
            .into(),
        None => text(g.title.clone())
            .size(SIZE_DISPLAY)
            .font(UI_SEMIBOLD)
            .color(TEXT)
            .line_height(1.05)
            .into(),
    };

    let running = app.running_session(g.id);
    let play_focused = app.mode == Mode::Deck && app.zone == Zone::Play;
    let can_store_install = d.sources.iter().any(|s| is_installable_store(&s.provider));
    let (cta_label, cta_icon, cta_msg) = match (running, g.install_state) {
        (Some(_), _) => (
            "Stop",
            icons::stop(14.0, on_accent(accent)),
            Some(Message::Stop),
        ),
        (None, InstallState::Installed) => (
            "Play",
            icons::play(14.0, on_accent(accent)),
            Some(Message::Play),
        ),
        (None, InstallState::Installing) => (
            "Installing...",
            icons::download(14.0, on_accent(accent)),
            None,
        ),
        (None, _) => (
            "Install",
            icons::download(14.0, on_accent(accent)),
            can_store_install.then(|| Message::StoreInstall(g.slug.clone())),
        ),
    };
    let cta = button(
        row![
            cta_icon,
            t(cta_label).font(UI_SEMIBOLD).color(on_accent(accent)),
        ]
        .spacing(8)
        .align_y(Center),
    )
    .padding([10, 22])
    .style(btn_ring(
        Btn::Primary(accent),
        play_focused && cta_msg.is_some(),
        TEXT,
    ))
    .on_press_maybe(cta_msg);

    let fav_icon = if g.favorite {
        icons::star_fill(15.0, WARN)
    } else {
        icons::star(15.0, TEXT_MUTED)
    };
    let fav_btn = button(icon_label(
        fav_icon,
        if g.favorite { "Favorited" } else { "Favorite" },
        if g.favorite { TEXT } else { TEXT_MUTED },
    ))
    .padding([9, 14])
    .style(btn_style(Btn::Surface))
    .on_press(Message::ToggleFavorite);

    let insp_focused = app.mode == Mode::Deck && app.zone == Zone::Inspect;
    let settings_btn = button(icon_label(icons::settings(15.0, TEXT), "Settings", TEXT))
        .padding([9, 14])
        .style(btn_ring(Btn::Surface, insp_focused, accent))
        .on_press(Message::Inspector(InspectorMsg::Open));

    let art_btn = button(icon_label(icons::image(15.0, TEXT), "Artwork", TEXT))
        .padding([9, 14])
        .style(btn_style(Btn::Surface))
        .on_press(Message::Artwork(ArtworkMsg::Open));

    let mut actions = row![cta, fav_btn, settings_btn, art_btn]
        .spacing(10)
        .align_y(Center);
    if sandbox_enabled {
        actions = actions.push(
            row![
                icons::shield(14.0, SANDBOX),
                text("Sandboxed")
                    .size(SIZE_SM)
                    .font(UI_MEDIUM)
                    .color(SANDBOX),
            ]
            .spacing(6)
            .align_y(Center),
        );
    }

    let mut facts_row = row![].spacing(8).align_y(Center);
    facts_row = match running {
        Some(s) => facts_row.push(
            row![
                dot_badge(RUNNING),
                num(format!(
                    "Running · {}",
                    format::elapsed((app.now - s.started_at).max(0))
                ))
                .color(RUNNING),
            ]
            .spacing(6)
            .align_y(Center),
        ),
        None if g.playtime_seconds > 0 => facts_row.push(
            row![
                icons::clock(13.0, TEXT_MUTED),
                num(format!("{} played", format::playtime(g.playtime_seconds))).color(TEXT_MUTED),
            ]
            .spacing(5)
            .align_y(Center),
        ),
        None => facts_row.push(num("Not played yet").color(TEXT_MUTED)),
    };
    if g.last_played_at.is_some() {
        facts_row = facts_row
            .push(num("·").color(TEXT_SUBTLE))
            .push(num(format::last_played(g.last_played_at, app.now)).color(TEXT_MUTED));
    }
    let runner_str = g.runner_kind.as_string();
    facts_row = facts_row.push(num("·").color(TEXT_SUBTLE)).push(
        row![
            icons::runner_icon(&runner_str, 13.0, TEXT_MUTED),
            num(format::runner_label(&runner_str)).color(TEXT_MUTED),
        ]
        .spacing(5)
        .align_y(Center),
    );
    if let Some(src) = d.sources.iter().find(|s| s.provider != "retroachievements") {
        let tint = mix(icons::store_color(&src.provider), TEXT_MUTED, 0.3);
        facts_row = facts_row.push(num("·").color(TEXT_SUBTLE)).push(
            row![
                icons::store_icon(&src.provider, 13.0, tint),
                num(format::store_label(&src.provider)).color(TEXT_MUTED),
            ]
            .spacing(5)
            .align_y(Center),
        );
    }

    let hero_fg = container(
        row![
            cover_el,
            column![title_el, facts_row, actions]
                .spacing(14)
                .width(Fill),
        ]
        .spacing(28)
        .align_y(Alignment::End),
    )
    .width(Fill)
    .height(HERO_HEIGHT)
    .padding(padding::top(68).bottom(24).left(48).right(48))
    .align_y(Alignment::End);

    let ach_total = d.achievements.len();
    let ach_unlocked = d.achievements.iter().filter(|a| a.unlocked).count();
    let ach_lbl = if ach_total > 0 {
        format!("Achievements ({ach_unlocked}/{ach_total})")
    } else {
        "Achievements".into()
    };
    let snaps_lbl = if !d.snapshots.is_empty() {
        format!("Saves ({})", d.snapshots.len())
    } else {
        "Saves".into()
    };

    let tab_focused = (app.mode == Mode::Deck)
        .then_some(app.zone)
        .and_then(|z| match z {
            Zone::Tab(i) => Some(i),
            _ => None,
        });
    let tab_color = |which: DetailTab| {
        if app.tab == which { accent } else { TEXT_MUTED }
    };
    let tabs = tabs_bar(
        app.tab,
        tab_focused,
        [
            (
                icons::sparkles(14.0, tab_color(DetailTab::Overview)),
                "Overview".into(),
                DetailTab::Overview,
            ),
            (
                icons::trophy(14.0, tab_color(DetailTab::Achievements)),
                ach_lbl,
                DetailTab::Achievements,
            ),
            (
                icons::clock(14.0, tab_color(DetailTab::Sessions)),
                "Sessions".into(),
                DetailTab::Sessions,
            ),
            (
                icons::hard_drive(14.0, tab_color(DetailTab::Snapshots)),
                snaps_lbl,
                DetailTab::Snapshots,
            ),
            (
                icons::terminal(14.0, tab_color(DetailTab::Logs)),
                "Logs".into(),
                DetailTab::Logs,
            ),
        ],
        Message::Tab,
        accent,
        12,
        12.0,
    );

    let body = match app.tab {
        DetailTab::Overview => overview(app, sandbox_enabled),
        DetailTab::Achievements => achievements_tab(app),
        DetailTab::Sessions => sessions(app),
        DetailTab::Snapshots => snapshots(app),
        DetailTab::Logs => logs(app),
    };

    let lower = container(
        column![
            tabs,
            hairline(),
            Space::new().height(24),
            body,
            Space::new().height(48),
        ]
        .max_width(1360),
    )
    .padding([0, 48])
    .width(Fill)
    .align_x(Center);

    let scroller =
        vscroll(column![stack![backdrop, hero_fg], lower]).on_scroll(Message::DetailScrolled);

    let targets: Vec<String> = d.targets.iter().map(|t| t.name.clone()).collect();
    let sel = app.target.clone().or_else(|| targets.first().cloned());
    let target_picker: Element<'_, Message> = if targets.len() > 1 {
        let pick = dropdown(targets, sel, accent, Message::Target)
            .font(UI)
            .padding([6, 10]);
        row![meta("Target").color(TEXT), pick]
            .spacing(8)
            .align_y(Center)
            .into()
    } else {
        Space::new().into()
    };

    let back_btn = button(icon_label(icons::chevron_left(16.0, TEXT), "Library", TEXT))
        .padding([6, 10])
        .style(btn_style(Btn::Quiet(false)))
        .on_press(Message::Back);

    let bar = row![back_btn, Space::new().width(Fill), target_picker]
        .spacing(8)
        .align_y(Center);

    let bar_bg = if app.detail_scrolled {
        Some(ELEVATED)
    } else {
        None
    };
    let bar_wrap = container(bar)
        .height(TOP_BAR)
        .width(Fill)
        .padding([0, 24])
        .align_y(Center)
        .style(box_bg(bar_bg, 0.0));
    let bar_layer: Element<'_, Message> = if app.detail_scrolled {
        opaque(bar_wrap)
    } else {
        bar_wrap.into()
    };

    stack![scroller, bar_layer].width(Fill).height(Fill).into()
}

fn fact_row<'a>(label: &'static str, value: Element<'a, Message>) -> Element<'a, Message> {
    column![
        row![meta(label).width(140), value]
            .padding([10, 0])
            .align_y(Center),
        hairline()
    ]
    .into()
}

fn session_result(s: &SessionInfo, compact: bool) -> (String, Color) {
    let muted = if compact { TEXT_SUBTLE } else { TEXT_MUTED };
    let (label, color) = match (s.state, s.exit_code, &s.failure_reason) {
        (st, _, _) if !st.is_terminal() => (
            if compact { "Running now" } else { "Running" }.into(),
            RUNNING,
        ),
        (SessionState::Failed, _, Some(r)) if !compact => (format::clip(r, 60), ERROR),
        (SessionState::Failed, _, _) => ("Failed to start".into(), ERROR),
        (_, Some(0), _) => ("Exited normally".into(), muted),
        (_, Some(code), _) => (format!("Exit code {code}"), muted),
        (_, None, Some(r)) if !compact => (format::clip(r, 60), muted),
        _ => (
            if compact { "Exited normally" } else { "Exited" }.into(),
            muted,
        ),
    };
    match &s.kind {
        SessionKind::Tool(name) if !compact => (format!("{name}: {label}"), color),
        _ => (label, color),
    }
}

fn overview(app: &App, sandbox_enabled: bool) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    let g = &d.game;
    let accent = app.accent();

    // Left column (62%): Summary, Achievements preview, Recent sessions.
    let mut left_col = column![].spacing(20).width(FillPortion(62));

    let summary_body: Element<'_, Message> =
        if let Some(summary) = d.metadata.as_ref().and_then(|m| m.summary.as_deref()) {
            t(summary.to_string()).color(TEXT_MUTED).into()
        } else {
            row![
                meta("No game summary fetched yet."),
                Space::new().width(Fill),
                sbtn(
                    "Refresh metadata",
                    [6, 12],
                    Message::RefreshMetadata(Some(g.slug.clone())),
                ),
            ]
            .align_y(Center)
            .into()
        };
    left_col = left_col.push(card_box(
        column![heading("About"), summary_body].spacing(10),
    ));

    let ach_total = d.achievements.len();
    let ach_unlocked = d.achievements.iter().filter(|a| a.unlocked).count();
    let ach_block: Element<'_, Message> = if ach_total == 0 {
        row![
            meta("No achievements synced yet."),
            Space::new().width(Fill),
            sbtn(
                "Sync achievements",
                [6, 12],
                Message::SyncAchievements(Some(g.slug.clone())),
            ),
        ]
        .align_y(Center)
        .into()
    } else {
        let frac = ach_unlocked as f32 / ach_total as f32;
        let mut list = column![
            row![
                num(format!("{ach_unlocked} / {ach_total} unlocked")).color(TEXT),
                Space::new().width(Fill),
                qbtn("View all", [4, 10], Message::Tab(DetailTab::Achievements)),
            ]
            .align_y(Center),
            progress_bar(0.0..=1.0, frac)
                .girth(5)
                .style(theme::progress_bar_colored(accent)),
        ]
        .spacing(8);
        for ach in d.achievements.iter().take(4) {
            let ico = if ach.unlocked {
                icons::trophy(15.0, WARN)
            } else {
                icons::lock(15.0, TEXT_SUBTLE)
            };
            list = list.push(
                row![
                    ico,
                    t(ach.name.clone())
                        .font(UI_MEDIUM)
                        .color(if ach.unlocked { TEXT } else { TEXT_MUTED })
                        .width(Fill),
                    num(ach
                        .rarity_percent
                        .map(|r| format!("{r:.1}%"))
                        .unwrap_or_default()),
                ]
                .spacing(10)
                .padding([4, 0])
                .align_y(Center),
            );
        }
        list.into()
    };
    left_col = left_col.push(card_box(
        column![heading("Achievements"), ach_block].spacing(10),
    ));

    let played: Vec<&SessionInfo> = d.sessions.iter().filter(|s| s.kind.is_game()).collect();
    let sessions_block: Element<'_, Message> = if played.is_empty() {
        meta("Play once and recent sessions will appear here.").into()
    } else {
        played
            .iter()
            .take(5)
            .fold(column![], |col, s| {
                let (label, color) = session_result(s, false);
                let dur = if s.state.is_terminal() {
                    s.duration_seconds
                } else {
                    (app.now - s.started_at).max(0)
                };
                col.push(
                    row![
                        num(format::last_played(Some(s.started_at), app.now))
                            .color(TEXT)
                            .width(FillPortion(2)),
                        num(format::elapsed(dur)).width(FillPortion(2)),
                        meta(label).color(color).width(FillPortion(3)),
                    ]
                    .padding([8, 0])
                    .align_y(Center),
                )
                .push(hairline())
            })
            .into()
    };
    left_col = left_col.push(card_box(
        column![heading("Recent sessions"), sessions_block].spacing(10),
    ));

    // Right column (38%): Compatibility & Isolation, Details, Latest saves.
    let mut right_col = column![].spacing(20).width(FillPortion(38));

    let proton_val: Element<'_, Message> =
        match d.metadata.as_ref().and_then(|m| m.protondb_tier.as_deref()) {
            Some(tier) => row![
                dot_badge(protondb_color(tier)),
                t(format::protondb_label(tier))
                    .font(UI_MEDIUM)
                    .color(protondb_color(tier)),
            ]
            .spacing(8)
            .align_y(Center)
            .into(),
            None => meta("Unknown").into(),
        };
    let deck_val: Element<'_, Message> = match d
        .metadata
        .as_ref()
        .and_then(|m| m.steam_deck_status.as_deref())
    {
        Some(st) => {
            let deck_col = match st.to_ascii_lowercase().as_str() {
                "verified" => PASS,
                "playable" => WARN,
                "unsupported" => ERROR,
                _ => TEXT_MUTED,
            };
            row![
                icons::steam_deck(14.0, deck_col),
                t(format::deck_status_label(st))
                    .font(UI_MEDIUM)
                    .color(deck_col),
            ]
            .spacing(7)
            .align_y(Center)
            .into()
        }
        None => meta("Unknown").into(),
    };
    let sandbox_val: Element<'_, Message> = row![
        icons::shield(
            14.0,
            if sandbox_enabled {
                SANDBOX
            } else {
                TEXT_SUBTLE
            }
        ),
        t(if sandbox_enabled { "Enabled" } else { "Off" }).color(if sandbox_enabled {
            SANDBOX
        } else {
            TEXT_MUTED
        }),
        Space::new().width(Fill),
        qbtn(
            "Configure",
            [4, 8],
            Message::Inspector(InspectorMsg::OpenTab(Tab::Sandbox)),
        ),
    ]
    .spacing(6)
    .align_y(Center)
    .into();

    right_col = right_col.push(card_box(
        column![
            heading("Compatibility & isolation"),
            fact_row("ProtonDB", proton_val),
            fact_row("Steam Deck", deck_val),
            fact_row("Sandbox", sandbox_val),
        ]
        .spacing(4),
    ));

    let mut details_col = column![heading("Details")].spacing(4);
    if let Some(meta_rec) = &d.metadata {
        if !meta_rec.developers.is_empty() {
            details_col = details_col.push(fact_row(
                "Developer",
                t(meta_rec.developers.join(", ")).into(),
            ));
        }
        if !meta_rec.publishers.is_empty() {
            details_col = details_col.push(fact_row(
                "Publisher",
                t(meta_rec.publishers.join(", ")).into(),
            ));
        }
        if !meta_rec.genres.is_empty() {
            details_col =
                details_col.push(fact_row("Genres", t(meta_rec.genres.join(", ")).into()));
        }
    }
    let runner_id = g.runner_kind.as_string();
    details_col = details_col
        .push(fact_row(
            "Runner",
            row![
                icons::runner_icon(&runner_id, 14.0, TEXT_MUTED),
                t(format::runner_label(&runner_id)),
            ]
            .spacing(7)
            .align_y(Center)
            .into(),
        ))
        .push(fact_row(
            "Platform",
            row![
                icons::platform_icon(&g.platform, 14.0, TEXT_MUTED),
                t(format::platform_label(&g.platform)),
            ]
            .spacing(7)
            .align_y(Center)
            .into(),
        ))
        .push(fact_row(
            "Install folder",
            match &g.install_dir {
                Some(p) => row![
                    icons::folder(13.0, TEXT_MUTED),
                    mono(format::clip(p.as_str(), 40)).color(TEXT),
                ]
                .spacing(6)
                .align_y(Center)
                .into(),
                None => meta("Not installed").into(),
            },
        ));
    if !d.sources.is_empty() {
        let srcs = d
            .sources
            .iter()
            .fold(row![].spacing(12).align_y(Center), |r, src| {
                let tint = icons::store_color(&src.provider);
                r.push(
                    row![
                        icons::store_icon(&src.provider, 13.0, tint),
                        t(format::store_label(&src.provider)),
                    ]
                    .spacing(6)
                    .align_y(Center),
                )
            });
        details_col = details_col.push(fact_row("Sources", srcs.into()));
    }
    right_col = right_col.push(card_box(details_col));

    let saves_body: Element<'_, Message> = if d.snapshots.is_empty() {
        meta("No save snapshots yet.").into()
    } else {
        d.snapshots
            .iter()
            .take(3)
            .fold(column![], |col, snap| {
                let sz = format::bytes(u64::try_from(snap.byte_size).unwrap_or(0));
                col.push(
                    row![
                        column![
                            t(format::trigger_label(snap.trigger)).font(UI_MEDIUM),
                            num(format!("{} · {sz}", format::date(snap.created_at))),
                        ]
                        .spacing(2)
                        .width(Fill),
                        sbtn("Restore", [5, 10], Message::RestoreSnapshot(snap.id)),
                    ]
                    .padding([8, 0])
                    .align_y(Center),
                )
                .push(hairline())
            })
            .into()
    };
    right_col = right_col.push(card_box(
        column![heading("Latest saves"), saves_body].spacing(8),
    ));

    row![left_col, right_col].spacing(24).into()
}

fn achievements_tab(app: &App) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    let accent = app.accent();
    let total = d.achievements.len();
    let unlocked = d.achievements.iter().filter(|a| a.unlocked).count();
    let frac = if total > 0 {
        unlocked as f32 / total as f32
    } else {
        0.0
    };

    let seg = [
        ("All", AchievementFilter::All),
        ("Unlocked", AchievementFilter::Unlocked),
        ("Locked", AchievementFilter::Locked),
    ]
    .into_iter()
    .fold(row![].spacing(2), |r, (lbl, f)| {
        let active = app.achievement_filter == f;
        r.push(
            button(t(lbl).font(if active { UI_MEDIUM } else { UI }))
                .padding([6, 12])
                .style(btn_style(Btn::Segment(active)))
                .on_press(Message::AchievementFilter(f)),
        )
    });
    let seg_wrap = container(seg)
        .padding(3)
        .style(panel(Some(SURFACE), (BORDER, 1.0, 8.0), None));

    let sync_btn = sbtn(
        "Sync now",
        [8, 14],
        Message::SyncAchievements(Some(d.game.slug.clone())),
    );

    let top = card_box(
        column![
            row![
                num(format!("{unlocked} / {total} unlocked")).color(TEXT),
                Space::new().width(Fill),
                seg_wrap,
                sync_btn,
            ]
            .spacing(12)
            .align_y(Center),
            progress_bar(0.0..=1.0, frac)
                .girth(6)
                .style(theme::progress_bar_colored(accent)),
        ]
        .spacing(12),
    );

    let filtered: Vec<_> = d
        .achievements
        .iter()
        .filter(|a| match app.achievement_filter {
            AchievementFilter::All => true,
            AchievementFilter::Unlocked => a.unlocked,
            AchievementFilter::Locked => !a.unlocked,
        })
        .collect();

    if filtered.is_empty() {
        return column![top, card_box(meta("No achievements in this view."))]
            .spacing(16)
            .into();
    }

    let list = filtered.into_iter().fold(column![], |col, a| {
        let ico = if a.unlocked {
            icons::trophy(18.0, WARN)
        } else {
            icons::lock(18.0, TEXT_SUBTLE)
        };
        let desc = if a.hidden && !a.unlocked {
            "Hidden achievement".to_string()
        } else {
            a.description.clone().unwrap_or_default()
        };
        let right = column![
            num(a
                .unlocked_at
                .map(format::date)
                .unwrap_or_else(|| if a.unlocked {
                    "Unlocked".into()
                } else {
                    "Locked".into()
                }))
            .color(if a.unlocked { RUNNING } else { TEXT_SUBTLE }),
            num(a
                .rarity_percent
                .map(|r| format!("{r:.1}% of players"))
                .unwrap_or_default()),
        ]
        .spacing(2)
        .align_x(Alignment::End);

        col.push(
            row![
                ico,
                column![
                    t(a.name.clone()).font(UI_MEDIUM).color(if a.unlocked {
                        TEXT
                    } else {
                        TEXT_MUTED
                    }),
                    meta(desc),
                ]
                .spacing(3)
                .width(Fill),
                right,
            ]
            .spacing(14)
            .padding([12, 4])
            .align_y(Center),
        )
        .push(hairline())
    });

    column![top, card_box(list)].spacing(16).into()
}

fn sessions(app: &App) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    if d.sessions.is_empty() {
        return card_box(meta("No sessions recorded yet."));
    }
    let header = row![
        meta("Started").width(FillPortion(3)),
        meta("Duration").width(FillPortion(2)),
        meta("Result").width(FillPortion(3)),
    ]
    .padding([8, 0]);
    let list = d
        .sessions
        .iter()
        .fold(column![header, hairline()], |col, s| {
            let (label, color) = session_result(s, false);
            let dur = if s.state.is_terminal() {
                s.duration_seconds
            } else {
                (app.now - s.started_at).max(0)
            };
            let when = format!(
                "{} {}",
                format::date(s.started_at),
                format::elapsed(s.started_at.rem_euclid(86_400))
            );
            let r = row![
                num(when).color(TEXT).width(FillPortion(3)),
                num(format::elapsed(dur)).width(FillPortion(2)),
                meta(label).color(color).width(FillPortion(3)),
            ]
            .padding([10, 0]);
            col.push(r).push(hairline())
        });
    card_box(list)
}

fn snapshots(app: &App) -> Element<'_, Message> {
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    if d.snapshots.is_empty() {
        return card_box(meta(
            "No save snapshots yet. Add save locations in Settings to capture saves automatically.",
        ));
    }
    let list = d.snapshots.iter().fold(column![], |col, s| {
        let sz = format::bytes(u64::try_from(s.byte_size).unwrap_or(0));
        let r = row![
            num(format::date(s.created_at)).color(TEXT).width(140),
            t(format::trigger_label(s.trigger)).width(Fill),
            num(sz).width(100),
            sbtn("Restore", [5, 12], Message::RestoreSnapshot(s.id)),
        ]
        .spacing(12)
        .padding([10, 0])
        .align_y(Center);
        col.push(r).push(hairline())
    });
    card_box(list)
}

fn logs(app: &App) -> Element<'_, Message> {
    let Some(session) = app.log_session() else {
        return card_box(meta("No game session logs available yet."));
    };
    let filter = app.log_filter.to_lowercase();
    let lines = app.logs.get(&session.id);
    let mut col = column![].spacing(2);
    if let Some(lines) = lines {
        let mut shown: Vec<_> = lines
            .iter()
            .rev()
            .filter(|l| !(app.hide_fixme && l.text.contains("fixme:")))
            .filter(|l| filter.is_empty() || l.text.to_lowercase().contains(&filter))
            .take(400)
            .collect();
        shown.reverse();
        for l in shown {
            let color = match l.stream {
                LogStream::Sable => TEXT_SUBTLE,
                LogStream::Stderr if l.text.contains("err:") || l.text.contains("error") => ERROR,
                LogStream::Stderr => TEXT_MUTED,
                LogStream::Stdout => TEXT,
            };
            col = col.push(mono(l.text.clone()).color(color));
        }
    }
    let hints = lines
        .map(|l| sable_core::diagnostics::crash_hints(l.iter().map(|x| x.text.as_str())))
        .unwrap_or_default();
    let filter_in = text_input("Filter log lines...", &app.log_filter)
        .on_input(Message::LogFilter)
        .size(SIZE_BODY)
        .padding([8, 12])
        .width(320)
        .style(search_field);
    let fixme = toggle(app.hide_fixme, app.accent(), Message::ToggleFixme)
        .label("Hide Wine fixme lines")
        .text_size(SIZE_SM);
    let report = sbtn(
        "Copy diagnostic report",
        [8, 12],
        Message::Inspector(InspectorMsg::Report),
    );
    let log_area = container(scrollable(col).height(460).anchor_bottom().style(scrollbar))
        .padding(16)
        .style(panel(Some(SIDEBAR), (BORDER, 1.0, 8.0), None));
    column![
        crash_hints_box(&hints, true),
        row![filter_in, fixme, Space::new().width(Fill), report]
            .spacing(16)
            .align_y(Center),
        log_area,
    ]
    .spacing(14)
    .into()
}
