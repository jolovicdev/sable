//! Management section views: Stores & imports, Runtimes, System health, and Global settings.

use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Space, button, column, container, row, text, toggler};
use iced::{Color, Element};
use sable_ipc::{CheckStatus, ServiceKind};

use crate::app::{App, GlobalEdit, Message};
use crate::format;
use crate::icons;
use crate::inspector::SandboxToggle;
use crate::theme::*;

use super::{
    card_box, dot_badge, dropdown, hairline, heading, icon_label, meta, mono, mono_input, pbtn,
    qbtn, t, vscroll,
};

fn page_header<'a>(
    title: &'static str,
    subtitle: &'static str,
    right: Element<'a, Message>,
) -> Element<'a, Message> {
    container(
        row![
            column![
                text(title)
                    .size(SIZE_PAGE_TITLE)
                    .font(UI_SEMIBOLD)
                    .color(TEXT),
                meta(subtitle),
            ]
            .spacing(2),
            Space::new().width(Fill),
            right,
        ]
        .align_y(Center),
    )
    .padding([16, 28])
    .width(Fill)
    .into()
}

pub(super) fn stores_page(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let import_all_fg = on_accent(accent);
    let header = page_header(
        "Stores & imports",
        "Import existing game libraries or connect store, artwork, and achievement accounts.",
        button(icon_label(
            icons::download(14.0, import_all_fg),
            "Import all",
            import_all_fg,
        ))
        .padding([8, 16])
        .style(btn_style(Btn::Primary(accent)))
        .on_press(Message::ImportAll)
        .into(),
    );

    let import_btn = |id: &'static str, label: &'static str, src: sable_ipc::ImportSource| {
        let tint = icons::store_color(id);
        button(icon_label(icons::store_icon(id, 16.0, tint), label, TEXT))
            .padding([8, 14])
            .style(btn_style(Btn::Surface))
            .on_press(Message::ImportSource(src))
    };
    let import_card = card_box(
        column![
            heading("Local library imports"),
            meta("Scan existing installations without copying or moving game files."),
            row![
                import_btn("steam", "Import Steam", sable_ipc::ImportSource::Steam),
                import_btn("lutris", "Import Lutris", sable_ipc::ImportSource::Lutris),
                import_btn("heroic", "Import Heroic", sable_ipc::ImportSource::Heroic),
            ]
            .spacing(10),
        ]
        .spacing(12),
    );

    let mut services_col = column![heading("Connected services")].spacing(12);
    if app.services_loading && app.services.is_empty() {
        services_col = services_col.push(card_box(meta("Loading services...")));
    } else if app.services.is_empty() {
        services_col = services_col.push(card_box(meta("No services reported by sabled.")));
    } else {
        for s in &app.services {
            let kind_label = match s.kind {
                ServiceKind::Store => "Store",
                ServiceKind::Artwork => "Artwork",
                ServiceKind::Achievements => "Achievements",
            };
            let kind_pill = container(
                text(kind_label)
                    .size(SIZE_SM)
                    .font(UI_MEDIUM)
                    .color(TEXT_MUTED),
            )
            .padding([2, 8])
            .style(panel(Some(SURFACE_ALT), (BORDER, 1.0, 10.0), None));
            let brand = icons::store_color(&s.id);
            let badge = container(icons::store_icon(&s.id, 20.0, brand))
                .width(40)
                .height(40)
                .align_x(Center)
                .align_y(Center)
                .style(box_bg(Some(Color { a: 0.14, ..brand }), 10.0));
            let status_el = if s.connected {
                row![
                    dot_badge(PASS),
                    text("Connected").size(SIZE_SM).font(UI_MEDIUM).color(PASS),
                ]
                .spacing(6)
                .align_y(Center)
            } else {
                row![dot_badge(TEXT_SUBTLE), meta("Not connected")]
                    .spacing(6)
                    .align_y(Center)
            };

            let mut btns = row![].spacing(8).align_y(Center);
            if s.connected {
                if s.kind == ServiceKind::Store {
                    btns = btns.push(
                        button(icon_label(icons::refresh(13.0, TEXT), "Sync", TEXT))
                            .padding([6, 12])
                            .style(btn_style(Btn::Surface))
                            .on_press(Message::ServiceSync(s.id.clone())),
                    );
                }
                btns = btns.push(qbtn(
                    "Disconnect",
                    [6, 12],
                    Message::ServiceLogout(s.id.clone()),
                ));
            } else {
                btns = btns.push(pbtn(
                    "Connect",
                    accent,
                    [6, 14],
                    Message::ServiceLoginOpen(s.id.clone()),
                ));
            }

            let mut card_col = column![
                row![
                    badge,
                    column![
                        row![
                            text(s.name.clone())
                                .size(SIZE_HEADING)
                                .font(UI_SEMIBOLD)
                                .color(TEXT),
                            kind_pill,
                        ]
                        .spacing(8)
                        .align_y(Center),
                        meta(s.detail.clone().unwrap_or_else(|| s.hint.clone())),
                    ]
                    .spacing(4)
                    .width(Fill),
                    status_el,
                    btns,
                ]
                .spacing(14)
                .align_y(Center),
            ]
            .spacing(12);

            if app.service_auth_open.as_deref() == Some(s.id.as_str()) {
                let mut auth_col = column![hairline()].spacing(8);
                if s.detail.is_some() {
                    auth_col = auth_col.push(meta(s.hint.clone()));
                }
                let submitting = app.service_auth_submitting;
                if let Some(url) = &s.login_url {
                    auth_col = auth_col.push(
                        row![
                            mono(format::clip(url, 64)).color(TEXT_MUTED).width(Fill),
                            button(icon_label(
                                icons::external_link(13.0, TEXT),
                                "Open login page",
                                TEXT,
                            ))
                            .padding([6, 12])
                            .style(btn_style(Btn::Surface))
                            .on_press(Message::OpenExternalUrl(url.clone())),
                        ]
                        .spacing(10)
                        .align_y(Center),
                    );
                    let mut input = mono_input(
                        "Paste authorization code or API key",
                        &app.service_auth_input,
                        Message::ServiceLoginInput,
                        [8, 12],
                        Fill,
                    );
                    if !submitting {
                        input = input.on_submit(Message::ServiceLoginSubmit(s.id.clone()));
                    }
                    let submit_lbl = if submitting {
                        "Signing in..."
                    } else {
                        "Submit"
                    };
                    let submit_btn =
                        button(t(submit_lbl).font(UI_SEMIBOLD).color(on_accent(accent)))
                            .padding([8, 14])
                            .style(btn_style(Btn::Primary(accent)))
                            .on_press_maybe(
                                (!submitting).then(|| Message::ServiceLoginSubmit(s.id.clone())),
                            );
                    auth_col = auth_col.push(
                        row![
                            input,
                            submit_btn,
                            qbtn("Cancel", [8, 12], Message::ServiceLoginCancel),
                        ]
                        .spacing(8)
                        .align_y(Center),
                    );
                } else {
                    let submit_lbl = if submitting {
                        "Signing in..."
                    } else if s.id == "amazon" {
                        "Sign in with nile"
                    } else {
                        "Start sign-in"
                    };
                    let submit_btn =
                        button(t(submit_lbl).font(UI_SEMIBOLD).color(on_accent(accent)))
                            .padding([8, 14])
                            .style(btn_style(Btn::Primary(accent)))
                            .on_press_maybe(
                                (!submitting).then(|| Message::ServiceLoginSubmit(s.id.clone())),
                            );
                    auth_col = auth_col.push(
                        row![
                            submit_btn,
                            qbtn("Cancel", [8, 12], Message::ServiceLoginCancel),
                        ]
                        .spacing(8)
                        .align_y(Center),
                    );
                }
                if let Some(err_msg) = &app.service_auth_error {
                    auth_col = auth_col.push(meta(err_msg.clone()).color(ERROR));
                }
                card_col = card_col.push(auth_col);
            }

            services_col = services_col.push(card_box(card_col));
        }
    }

    let body = column![import_card, services_col]
        .spacing(24)
        .max_width(1280);
    column![
        header,
        hairline(),
        vscroll(
            container(body)
                .width(Fill)
                .align_x(Center)
                .padding([24, 28]),
        ),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

pub(super) fn runtimes_page(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let ge_fg = on_accent(accent);
    let header = page_header(
        "Runtimes",
        "Manage Proton, Wine, umu-launcher, and emulator installations.",
        row![
            button(icon_label(
                icons::download(14.0, ge_fg),
                "Install GE-Proton",
                ge_fg,
            ))
            .padding([8, 14])
            .style(btn_style(Btn::Primary(accent)))
            .on_press(Message::InstallGeProton),
            button(icon_label(
                icons::download(14.0, TEXT),
                "Install umu-launcher",
                TEXT,
            ))
            .padding([8, 14])
            .style(btn_style(Btn::Surface))
            .on_press(Message::InstallUmu),
        ]
        .spacing(10)
        .into(),
    );

    let rt_card = if app.runtimes_loading && app.runtimes.is_empty() {
        card_box(meta("Loading installed runtimes..."))
    } else if app.runtimes.is_empty() {
        card_box(meta("No Proton or Wine runtimes detected yet."))
    } else {
        let list = app.runtimes.iter().fold(column![], |col, r| {
            let tag = if r.managed {
                "Managed by Sable"
            } else {
                "System"
            };
            let rt_tint = if r.managed { accent } else { TEXT_MUTED };
            let rt_badge = container(icons::runner_icon(&r.kind, 17.0, rt_tint))
                .width(34)
                .height(34)
                .align_x(Center)
                .align_y(Center)
                .style(box_bg(Some(Color { a: 0.14, ..rt_tint }), 8.0));
            col.push(
                row![
                    rt_badge,
                    column![
                        t(r.name.clone()).font(UI_MEDIUM).color(TEXT),
                        mono(r.path.as_str()).color(TEXT_MUTED),
                    ]
                    .spacing(2)
                    .width(Fill),
                    meta(r.kind.clone()),
                    meta(tag).color(if r.managed { SANDBOX } else { TEXT_SUBTLE }),
                ]
                .spacing(14)
                .padding([10, 0])
                .align_y(Center),
            )
            .push(hairline())
        });
        card_box(column![heading("Installed Proton & Wine runtimes"), list].spacing(8))
    };

    let emu_card = if app.emulators.is_empty() {
        card_box(meta("No emulator definitions loaded."))
    } else {
        let list = app.emulators.iter().fold(column![], |col, e| {
            let emu_tint = if e.installed.is_some() {
                PASS
            } else {
                TEXT_SUBTLE
            };
            let emu_badge = container(icons::emulator_icon(&e.id, 17.0, emu_tint))
                .width(34)
                .height(34)
                .align_x(Center)
                .align_y(Center)
                .style(box_bg(
                    Some(Color {
                        a: 0.14,
                        ..emu_tint
                    }),
                    8.0,
                ));
            let status: Element<'_, Message> = match &e.installed {
                Some(path) => row![dot_badge(PASS), mono(format::clip(path, 48)).color(PASS)]
                    .spacing(8)
                    .align_y(Center)
                    .into(),
                None => meta("Not installed").into(),
            };
            col.push(
                row![
                    emu_badge,
                    column![
                        t(e.display_name.clone()).font(UI_MEDIUM).color(TEXT),
                        meta(e.platforms.join(", ")),
                    ]
                    .spacing(2)
                    .width(Fill),
                    status,
                ]
                .spacing(14)
                .padding([10, 0])
                .align_y(Center),
            )
            .push(hairline())
        });
        card_box(column![heading("Emulators"), list].spacing(8))
    };

    let body = column![rt_card, emu_card].spacing(24).max_width(1280);
    column![
        header,
        hairline(),
        vscroll(
            container(body)
                .width(Fill)
                .align_x(Center)
                .padding([24, 28]),
        ),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

pub(super) fn health_page(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let rerun_fg = on_accent(accent);
    let header = page_header(
        "System health",
        "Check system dependencies, Wine/Proton support, and Bubblewrap sandboxing.",
        button(icon_label(
            icons::refresh(14.0, rerun_fg),
            "Re-run checks",
            rerun_fg,
        ))
        .padding([8, 14])
        .style(btn_style(Btn::Primary(accent)))
        .on_press(Message::DoctorRun)
        .into(),
    );

    let content: Element<'_, Message> = if app.doctor_loading && app.doctor.is_none() {
        card_box(meta("Running diagnostic checks..."))
    } else if let Some(rep) = &app.doctor {
        let list = rep.checks.iter().fold(column![].spacing(10), |col, chk| {
            let (ico, status_txt, status_col) = match chk.status {
                CheckStatus::Pass => (icons::check(16.0, PASS), "Pass", PASS),
                CheckStatus::Warn => (icons::alert(16.0, WARN), "Warning", WARN),
                CheckStatus::Fail => (icons::x(16.0, ERROR), "Fail", ERROR),
                CheckStatus::Info => (icons::sparkles(16.0, SANDBOX), "Info", SANDBOX),
            };
            let badge = container(ico)
                .width(34)
                .height(34)
                .align_x(Center)
                .align_y(Center)
                .style(box_bg(
                    Some(Color {
                        a: 0.14,
                        ..status_col
                    }),
                    8.0,
                ));
            let pill = container(
                text(status_txt)
                    .size(SIZE_SM)
                    .font(UI_MEDIUM)
                    .color(status_col),
            )
            .padding([3, 10])
            .style(panel(
                Some(Color {
                    a: 0.12,
                    ..status_col
                }),
                (
                    Color {
                        a: 0.30,
                        ..status_col
                    },
                    1.0,
                    12.0,
                ),
                None,
            ));
            let mut details = column![
                t(chk.title.clone()).font(UI_SEMIBOLD).color(TEXT),
                meta(chk.detail.clone()),
            ]
            .spacing(3)
            .width(Fill);
            if let Some(hint) = &chk.hint {
                details = details.push(meta(format!("Hint: {hint}")).color(TEXT));
            }
            col.push(card_box(
                row![badge, details, pill].spacing(14).align_y(Center),
            ))
        });
        list.into()
    } else {
        card_box(meta("No check results yet."))
    };

    column![
        header,
        hairline(),
        vscroll(
            container(container(content).max_width(1280))
                .width(Fill)
                .align_x(Center)
                .padding([24, 28]),
        ),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

fn setting_row<'a>(
    title: &'static str,
    desc: &'static str,
    ctrl: Element<'a, Message>,
) -> Element<'a, Message> {
    row![
        column![t(title).font(UI_MEDIUM).color(TEXT), meta(desc)]
            .spacing(2)
            .width(Fill),
        ctrl,
    ]
    .spacing(16)
    .padding([8, 0])
    .align_y(Center)
    .into()
}

pub(super) fn settings_page(app: &App) -> Element<'_, Message> {
    let accent = app.accent();
    let gs = &app.global_settings;
    let header = page_header(
        "Settings",
        "Global launch defaults, Bubblewrap sandbox policy, and library maintenance.",
        Space::new().width(0).into(),
    );

    if gs.loading {
        return column![
            header,
            hairline(),
            container(meta("Loading settings...")).padding([24, 28]),
        ]
        .width(Fill)
        .height(Fill)
        .into();
    }

    let enabled = gs.loaded;
    let avail: Vec<(String, String)> = gs
        .runtimes
        .iter()
        .filter(|x| x.kind != "umu" && x.kind != "wine")
        .map(|x| (x.name.clone(), x.id.clone()))
        .collect();
    let mut rt_opts = vec!["Automatic".to_string()];
    rt_opts.extend(avail.iter().map(|(n, _)| n.clone()));
    let rt_sel_str = gs.patch.runtime_id.as_ref().map_or_else(
        || "Automatic".to_string(),
        |id| {
            avail
                .iter()
                .find(|(_, i)| i == id)
                .map_or_else(|| id.clone(), |(n, _)| n.clone())
        },
    );
    let rt_ctrl: Element<'_, Message> = if enabled {
        dropdown(rt_opts, Some(rt_sel_str), accent, move |v| {
            let id = avail.iter().find(|(n, _)| *n == v).map(|(_, i)| i.clone());
            Message::GlobalEdit(GlobalEdit::Runtime(id))
        })
        .width(260)
        .into()
    } else {
        container(meta(rt_sel_str).color(TEXT_SUBTLE))
            .padding([8, 12])
            .width(260)
            .style(panel(Some(SURFACE), (BORDER, 1.0, 8.0), None))
            .into()
    };

    let g_toggle = |on: bool, f: fn(bool) -> GlobalEdit| {
        toggler(on)
            .style(switch(accent))
            .on_toggle_maybe(enabled.then_some(move |v| Message::GlobalEdit(f(v))))
    };

    let runtime_card = card_box(
        column![
            row![icons::sliders(15.0, accent), heading("Launch defaults")]
                .spacing(8)
                .align_y(Center),
            setting_row(
                "Default Proton runtime",
                "Used for Windows games unless overridden per game",
                rt_ctrl,
            ),
            hairline(),
            setting_row(
                "GameMode",
                "Request CPU performance mode and I/O priority while playing",
                g_toggle(gs.patch.gamemode.unwrap_or(false), GlobalEdit::GameMode).into(),
            ),
            hairline(),
            setting_row(
                "MangoHud performance overlay",
                "Show frame rate and hardware metrics on launch",
                g_toggle(
                    gs.patch.mangohud.as_ref().is_some_and(|m| m.enabled),
                    GlobalEdit::MangoHud,
                )
                .into(),
            ),
            hairline(),
            setting_row(
                "Keep the screen awake",
                "Inhibit idle sleep and screen dimming while a game is running",
                g_toggle(
                    gs.patch.inhibit_sleep.unwrap_or(true),
                    GlobalEdit::InhibitSleep,
                )
                .into(),
            ),
        ]
        .spacing(6),
    );

    let sb = gs.patch.sandbox.clone().unwrap_or_default();
    let sb_row =
        |title: &'static str, desc: &'static str, on: bool, which: SandboxToggle| {
            setting_row(
                title,
                desc,
                toggler(on)
                    .style(switch(accent))
                    .on_toggle_maybe(enabled.then_some(move |v| {
                        Message::GlobalEdit(GlobalEdit::SandboxToggle(which, v))
                    }))
                    .into(),
            )
        };
    let mut sb_home_in = mono_input(
        "Default sandbox root folder",
        &gs.sandbox_home,
        |v| Message::GlobalEdit(GlobalEdit::SandboxHomeField(v)),
        [8, 10],
        Fill,
    );
    if enabled {
        sb_home_in = sb_home_in.on_submit(Message::GlobalEdit(GlobalEdit::SandboxHomeSave));
    }
    let browse_root = button(icon_label(icons::folder(14.0, TEXT), "Browse", TEXT))
        .padding([8, 12])
        .style(btn_style(Btn::Surface))
        .on_press_maybe(enabled.then_some(Message::GlobalEdit(GlobalEdit::BrowseSandboxHome)));
    let save_root = button(t("Save").font(UI_SEMIBOLD).color(on_accent(accent)))
        .padding([8, 12])
        .style(btn_style(Btn::Primary(accent)))
        .on_press_maybe(enabled.then_some(Message::GlobalEdit(GlobalEdit::SandboxHomeSave)));
    let lockout_action: Element<'_, Message> = if sb.is_lockout() {
        let label = if sb.block_x11 {
            "Lockout active"
        } else {
            "Lockout active (X11 allowed)"
        };
        container(icon_label(icons::shield(12.0, SANDBOX), label, SANDBOX))
            .padding([5, 10])
            .style(panel(
                Some(Color { a: 0.14, ..SANDBOX }),
                (Color { a: 0.45, ..SANDBOX }, 1.0, 999.0),
                None,
            ))
            .into()
    } else {
        button(icon_label(
            icons::shield(13.0, on_accent(SANDBOX)),
            "Apply Lockout",
            on_accent(SANDBOX),
        ))
        .padding([6, 12])
        .style(btn_style(Btn::Primary(SANDBOX)))
        .on_press_maybe(enabled.then_some(Message::GlobalEdit(GlobalEdit::SandboxLockout)))
        .into()
    };
    let sandbox_card = card_box(
        column![
            row![
                icons::shield(15.0, SANDBOX),
                heading("Global Bubblewrap sandbox"),
                Space::new().width(Fill),
                lockout_action,
            ]
            .spacing(8)
            .align_y(Center),
            sb_row(
                "Enable Bubblewrap sandbox by default",
                "Isolate game processes from personal files and host services (including Proton via nested namespaces)",
                sb.enabled,
                SandboxToggle::Enabled,
            ),
            hairline(),
            sb_row(
                "Isolate home folder",
                "Mount a dedicated home directory instead of your real home folder",
                sb.isolate_home,
                SandboxToggle::IsolateHome,
            ),
            hairline(),
            sb_row(
                "Block network access",
                "Unshare the network namespace for offline games (blocks TCP, UDP, DNS, and LAN)",
                sb.isolate_network,
                SandboxToggle::IsolateNetwork,
            ),
            hairline(),
            sb_row(
                "Read-only game folder",
                "Prevent games from writing outside prefixes and save folders",
                sb.read_only_game_dir,
                SandboxToggle::ReadOnlyGameDir,
            ),
            hairline(),
            sb_row(
                "Block host X11",
                "Hide host X11 sockets to prevent keylogging (requires Wayland; X11-only games & Wine < 10 need gamescope or this off)",
                sb.block_x11,
                SandboxToggle::BlockX11,
            ),
            hairline(),
            sb_row(
                "Sandbox Windows installers",
                "Run setup.exe and .msi installers inside Bubblewrap with a read-only source folder",
                sb.sandbox_installers,
                SandboxToggle::SandboxInstallers,
            ),
            hairline(),
            sb_row(
                "Allow gamepads & controllers",
                "Pass through verified gamepad devices only (keyboards and security keys stay blocked)",
                sb.allow_controllers,
                SandboxToggle::AllowControllers,
            ),
            hairline(),
            column![
                t("Default sandbox root").font(UI_MEDIUM).color(TEXT),
                meta("Per-game subfolders are created automatically inside this root."),
                row![sb_home_in, browse_root, save_root]
                    .spacing(8)
                    .align_y(Center),
            ]
            .spacing(6)
            .padding([8, 0]),
        ]
        .spacing(6),
    );

    let maint_card = card_box(
        column![
            row![icons::refresh(15.0, accent), heading("Library maintenance")]
                .spacing(8)
                .align_y(Center),
            meta(
                "Fetch updated store metadata, artwork, or achievements across your whole library."
            ),
            row![
                button(icon_label(
                    icons::image(14.0, TEXT),
                    "Refresh all artwork",
                    TEXT,
                ))
                .padding([8, 14])
                .style(btn_style(Btn::Surface))
                .on_press(Message::GlobalEdit(GlobalEdit::RefreshAllMedia)),
                button(icon_label(
                    icons::refresh(14.0, TEXT),
                    "Refresh all metadata",
                    TEXT,
                ))
                .padding([8, 14])
                .style(btn_style(Btn::Surface))
                .on_press(Message::GlobalEdit(GlobalEdit::RefreshAllMetadata)),
                button(icon_label(
                    icons::trophy(14.0, TEXT),
                    "Sync all achievements",
                    TEXT,
                ))
                .padding([8, 14])
                .style(btn_style(Btn::Surface))
                .on_press(Message::GlobalEdit(GlobalEdit::SyncAllAchievements)),
            ]
            .spacing(10),
        ]
        .spacing(12),
    );

    let mut col = column![].spacing(20).max_width(1280);
    if !gs.loaded && gs.error.is_none() {
        col = col.push(meta("Loading settings..."));
    }
    col = col.push(runtime_card).push(sandbox_card).push(maint_card);
    if let Some(e) = &gs.error {
        col = col.push(meta(e.clone()).color(ERROR));
    }

    column![
        header,
        hairline(),
        vscroll(container(col).width(Fill).align_x(Center).padding([24, 28])),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}
