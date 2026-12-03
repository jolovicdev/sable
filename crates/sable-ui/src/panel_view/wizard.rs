//! Add-game and installer wizard modal view.

use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Space, button, column, container, image, row, text_input};
use iced::{Color, Element};
use sable_ipc::{ImportSource, PromptKind};

use crate::app::{App, Message};
use crate::format;
use crate::icons;
use crate::panels::{WizardField as WF, WizardKind, WizardMsg};
use crate::theme::*;
use crate::view::{
    dropdown, hairline, heading, icon_label, img_handle, list_btn, meta, modal_shell, mono,
    mono_input, pbtn, qbtn, t, toggle,
};

pub fn wizard(app: &App) -> Element<'_, Message> {
    wizard_view(app).map(Message::Wizard)
}

fn browse_row<'a>(
    placeholder: &str,
    value: &str,
    on_input: impl Fn(String) -> WizardMsg + 'a,
    submit_picked: bool,
) -> Element<'a, WizardMsg> {
    let mut input = mono_input(placeholder, value, on_input, [10, 12], Fill);
    if submit_picked {
        input = input.on_submit(WizardMsg::Picked(Some(value.to_string())));
    }
    let browse = button(icon_label(icons::folder(14.0, TEXT), "Browse", TEXT))
        .padding([10, 12])
        .style(btn_style(Btn::Surface))
        .on_press(WizardMsg::Browse);
    row![input, browse].spacing(8).align_y(Center).into()
}

fn exec_form<'a>(
    app: &'a App,
    labels: (&'static str, &str, &'static str),
    runners: &[&str],
    selected: Option<String>,
    status: Element<'a, WizardMsg>,
    extra: Element<'a, WizardMsg>,
) -> Element<'a, WizardMsg> {
    let (w, accent) = (&app.wizard, app.accent());
    let title_in = text_input("Title", &w.title)
        .on_input(|v| WizardMsg::Field(WF::Title, v))
        .size(SIZE_BODY)
        .padding([10, 12])
        .style(search_field);
    let pick = dropdown(
        runners.iter().map(|s| (*s).to_string()).collect(),
        selected,
        accent,
        |v| WizardMsg::Field(WF::Runner, v),
    )
    .width(220);
    column![
        heading(labels.0),
        browse_row(labels.1, &w.path, |v| WizardMsg::Field(WF::Path, v), true),
        status,
        title_in,
        row![meta("Runner").width(80), pick].align_y(Center),
        extra,
        row![
            Space::new().width(Fill),
            pbtn(labels.2, accent, [10, 18], WizardMsg::Submit)
        ],
    ]
    .spacing(12)
    .into()
}

fn lockout_item<'a>(
    active: bool,
    title: &'static str,
    detail: &'static str,
) -> Element<'a, WizardMsg> {
    let ico = if active {
        icons::check(14.0, SANDBOX)
    } else {
        icons::x(14.0, TEXT_SUBTLE)
    };
    let color = if active { TEXT } else { TEXT_SUBTLE };
    row![
        ico,
        column![t(title).font(UI_MEDIUM).color(color), meta(detail)].spacing(1),
    ]
    .spacing(10)
    .align_y(Center)
    .into()
}

fn lockout_confirm_view(app: &App) -> Element<'_, WizardMsg> {
    use WizardMsg::*;
    let w = &app.wizard;
    let is_setup = w.kind == WizardKind::Setup;
    let tone = if w.lockout_enabled { SANDBOX } else { WARN };
    let badge_icon = if w.lockout_enabled {
        icons::shield(22.0, SANDBOX)
    } else {
        icons::alert(22.0, WARN)
    };
    let badge = container(badge_icon)
        .width(44)
        .height(44)
        .align_x(Center)
        .align_y(Center)
        .style(panel(
            Some(Color { a: 0.16, ..tone }),
            (Color { a: 0.45, ..tone }, 1.0, 10.0),
            None,
        ));
    let subtitle = if is_setup {
        "You are about to run a Windows setup executable from outside a verified store. \
         Lockout isolates your files and network during installation and play."
    } else {
        "You are adding a Windows executable from outside a verified store. \
         Lockout isolates your files and network whenever you launch it."
    };
    let header = row![
        badge,
        column![
            heading("Lockout recommended"),
            meta(subtitle).color(TEXT_MUTED),
        ]
        .spacing(4)
        .width(Fill),
    ]
    .spacing(14)
    .align_y(Center);

    let exe_name = camino::Utf8Path::new(w.path.trim())
        .file_name()
        .unwrap_or_else(|| w.path.trim());
    let runner_id = if w.runner.is_empty() {
        "proton-umu"
    } else {
        w.runner.as_str()
    };
    let target_box = container(
        column![
            row![
                t(exe_name).font(UI_SEMIBOLD).color(TEXT),
                Space::new().width(Fill),
                container(meta(format::runner_label(runner_id)).color(TEXT_MUTED))
                    .padding([3, 8])
                    .style(box_bg(Some(ELEVATED), 6.0)),
            ]
            .align_y(Center),
            mono(format::clip(w.path.trim(), 72)).color(TEXT_SUBTLE),
        ]
        .spacing(4),
    )
    .padding([10, 12])
    .width(Fill)
    .style(panel(Some(SURFACE), (BORDER, 1.0, 10.0), None));

    let protections = container(
        column![
            lockout_item(
                w.lockout_enabled,
                "Hide personal home folder",
                "Mounts an isolated per-game home instead of your real home directory",
            ),
            lockout_item(
                w.lockout_enabled,
                "Block all network traffic",
                "Empty network namespace blocks TCP, UDP, DNS, and LAN connections",
            ),
            lockout_item(
                w.lockout_enabled && (is_setup || w.lockout_read_only_game_dir),
                if is_setup {
                    "Read-only setup source folder"
                } else if w.lockout_read_only_game_dir {
                    "Read-only game folder"
                } else {
                    "Writable game folder (portable saves allowed)"
                },
                if is_setup {
                    "Setup source files stay read-only; writes stay in the staging Wine prefix"
                } else if w.lockout_read_only_game_dir {
                    "Game folder is mounted read-only; saves must go to the Wine prefix or save paths"
                } else {
                    "Game folder stays writable for portable saves; personal files remain hidden"
                },
            ),
            lockout_item(
                w.lockout_enabled && w.lockout_block_x11,
                "Block host X11 & filter input",
                "Prevents X11 keylogging/screen capture and blocks keyboards/security keys",
            ),
        ]
        .spacing(8),
    )
    .padding(12)
    .width(Fill)
    .style(panel(
        Some(Color {
            a: if w.lockout_enabled { 0.07 } else { 0.03 },
            ..SANDBOX
        }),
        (
            Color {
                a: if w.lockout_enabled { 0.30 } else { 0.14 },
                ..SANDBOX
            },
            1.0,
            10.0,
        ),
        None,
    ));

    let main_toggle_label = if is_setup {
        "Run setup and game in Lockout mode (recommended)"
    } else {
        "Enable Lockout mode for this game (recommended)"
    };
    let mut controls = column![
        row![
            column![
                t(main_toggle_label).font(UI_MEDIUM).color(TEXT),
                meta(
                    "Turn this off manually if you trust this executable or need online features."
                ),
            ]
            .spacing(2)
            .width(Fill),
            toggle(w.lockout_enabled, SANDBOX, LockoutToggle),
        ]
        .spacing(12)
        .align_y(Center),
    ]
    .spacing(8);

    if w.lockout_enabled {
        let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let x11_hint = if has_wayland {
            "Uses native Wayland or gamescope; X11-only games and Wine < 10 need gamescope or this off"
        } else {
            "Wayland session not detected; disable this on pure X11 desktops"
        };
        controls = controls.push(hairline()).push(
            row![
                column![
                    t("Block host X11 sockets").font(UI_MEDIUM).color(TEXT),
                    meta(x11_hint),
                ]
                .spacing(2)
                .width(Fill),
                toggle(w.lockout_block_x11, SANDBOX, LockoutBlockX11),
            ]
            .spacing(12)
            .align_y(Center),
        );
        if !is_setup {
            controls = controls.push(hairline()).push(
                row![
                    column![
                        t("Read-only game folder").font(UI_MEDIUM).color(TEXT),
                        meta("Keep off for portable games that write saves or configs next to the .exe"),
                    ]
                    .spacing(2)
                    .width(Fill),
                    toggle(
                        w.lockout_read_only_game_dir,
                        SANDBOX,
                        LockoutReadOnlyGameDir,
                    ),
                ]
                .spacing(12)
                .align_y(Center),
            );
        }
    }

    let controls_box = container(controls).padding(12).width(Fill).style(panel(
        Some(SURFACE),
        (BORDER, 1.0, 10.0),
        None,
    ));

    let mut col = column![header, target_box, protections, controls_box].spacing(12);

    if !w.lockout_enabled {
        col = col.push(
            container(
                row![
                    icons::alert(16.0, WARN),
                    meta(
                        "Lockout is disabled. This Windows executable will have normal access \
                         to your home directory and internet connection."
                    )
                    .color(TEXT),
                ]
                .spacing(10)
                .align_y(Center),
            )
            .padding(12)
            .width(Fill)
            .style(panel(
                Some(Color { a: 0.12, ..WARN }),
                (Color { a: 0.40, ..WARN }, 1.0, 10.0),
                None,
            )),
        );
    }

    let confirm_btn: Element<'_, WizardMsg> = if w.lockout_enabled {
        let label = if is_setup {
            "Run setup in Lockout"
        } else {
            "Add with Lockout"
        };
        button(icon_label(
            icons::shield(14.0, on_accent(SANDBOX)),
            label,
            on_accent(SANDBOX),
        ))
        .padding([10, 18])
        .style(btn_style(Btn::Primary(SANDBOX)))
        .on_press(LockoutConfirm)
        .into()
    } else {
        let label = if is_setup {
            "Run without Lockout"
        } else {
            "Add without Lockout"
        };
        button(icon_label(icons::alert(14.0, WARN), label, TEXT))
            .padding([10, 18])
            .style(btn_style(Btn::Surface))
            .on_press(LockoutConfirm)
            .into()
    };

    col.push(
        row![
            qbtn("Back", [10, 14], LockoutBack),
            Space::new().width(Fill),
            confirm_btn,
        ]
        .spacing(8)
        .align_y(Center),
    )
    .into()
}

fn wizard_body(app: &App, accent: Color) -> Element<'_, WizardMsg> {
    use WizardMsg::*;
    let w = &app.wizard;
    if let Some(prompt) = &w.prompt {
        let mut col = column![
            heading("The installer needs an answer"),
            t(prompt.message.clone()).color(TEXT_MUTED)
        ]
        .spacing(12);
        match &prompt.kind {
            PromptKind::Choice { options, .. } => {
                for (value, label) in options {
                    col = col.push(list_btn(
                        t(label.clone()),
                        w.answer == *value,
                        accent,
                        [10, 14],
                        AnswerText(value.clone()),
                    ));
                }
            }
            PromptKind::File | PromptKind::Disc { .. } => {
                col = col.push(browse_row("Path", &w.answer, AnswerText, false));
            }
        }
        let btns = row![
            Space::new().width(Fill),
            qbtn("Cancel install", [10, 14], Answer(None)),
            pbtn("Continue", accent, [10, 18], Answer(Some(w.answer.clone()))),
        ]
        .spacing(8);
        return col.push(btns).into();
    }
    if let Some(slug) = &w.done {
        return column![
            heading("Installed"),
            t(format!("The game is in your library as {slug}.")).color(TEXT_MUTED),
            row![
                Space::new().width(Fill),
                pbtn("Done", accent, [10, 18], Close)
            ],
        ]
        .spacing(12)
        .into();
    }
    if let Some(progress) = &w.progress {
        return column![
            heading("Installing"),
            t(progress.clone()).color(TEXT_MUTED),
            iced::widget::progress_bar(0.0..=1.0, 0.5)
                .girth(4)
                .style(progress_bar),
            meta("You can hide this window while the installer runs."),
            row![
                Space::new().width(Fill),
                qbtn("Cancel install", [8, 12], Cancel)
            ],
        ]
        .spacing(12)
        .into();
    }
    if w.lockout_prompt {
        return lockout_confirm_view(app);
    }
    match w.kind {
        WizardKind::Choose => {
            let choices: [(&str, &str, Element<'_, WizardMsg>, WizardKind); 4] = [
                (
                    "Add a program on this computer",
                    "A game or launcher that is already installed",
                    icons::hard_drive(18.0, accent),
                    WizardKind::AddLocal,
                ),
                (
                    "Install from a setup program",
                    "A Windows setup.exe or .msi; Sable locates the installed game",
                    icons::package(18.0, accent),
                    WizardKind::Setup,
                ),
                (
                    "Install with an installer script",
                    "A sable.install.toml or Lutris script, or lutris:<slug>",
                    icons::terminal(18.0, accent),
                    WizardKind::InstallFile,
                ),
                (
                    "Import a library",
                    "Lutris, Heroic, or Steam without moving existing files",
                    icons::store(18.0, accent),
                    WizardKind::Import,
                ),
            ];
            choices
                .into_iter()
                .fold(
                    column![heading("Add a game")].spacing(8),
                    |c, (l, hint, ico, kind)| {
                        let badge = iced::widget::container(ico)
                            .width(36)
                            .height(36)
                            .align_x(Center)
                            .align_y(Center)
                            .style(box_bg(Some(Color { a: 0.14, ..accent }), 8.0));
                        c.push(list_btn(
                            row![
                                badge,
                                column![t(l).font(UI_MEDIUM).color(TEXT), meta(hint)].spacing(3),
                            ]
                            .spacing(12)
                            .align_y(Center),
                            false,
                            accent,
                            [12, 14],
                            Choose(kind),
                        ))
                    },
                )
                .into()
        }
        WizardKind::AddLocal => {
            let detected: Element<'_, WizardMsg> = match &w.detected {
                Some(info) => {
                    let mut r = row![];
                    if let Some(p) = &info.icon {
                        r = r.push(image(img_handle(p)).width(40).height(40));
                    }
                    let desc = match info.kind.as_str() {
                        "windows-x64" => "64-bit Windows program, runs with Proton".into(),
                        "windows-x86" => "32-bit Windows program, runs with Proton".into(),
                        "linux" => "Native Linux program".into(),
                        "script" => "Launch script".into(),
                        _ => format!("Runs with {}", format::runner_label(&info.runner)),
                    };
                    r.push(meta(desc)).spacing(12).align_y(Center).into()
                }
                None => Space::new().into(),
            };
            let args =
                mono_input("Arguments", &w.args, |v| Field(WF::Args, v), [10, 12], Fill).into();
            exec_form(
                app,
                ("Add a program", "Executable", "Add to library"),
                &["linux-native", "proton-umu", "wine"],
                (!w.runner.is_empty()).then(|| w.runner.clone()),
                detected,
                args,
            )
        }
        WizardKind::Setup => {
            let kind = w
                .detected
                .as_ref()
                .and_then(|i| i.installer.as_deref())
                .map(|k| match k {
                    "inno-setup" => "Inno Setup installer",
                    "nsis" => "NSIS installer",
                    "msi" => "Windows Installer package",
                    _ => "Setup program",
                });
            let runner = if w.runner == "wine" {
                "wine"
            } else {
                "proton-umu"
            };
            let note = meta(
                "The setup opens in its own window inside a fresh Wine prefix. \
                 Keep the suggested install folder if offered.",
            );
            exec_form(
                app,
                (
                    "Install from a setup program",
                    "setup.exe or .msi",
                    "Run setup",
                ),
                &["proton-umu", "wine"],
                Some(runner.into()),
                meta(kind.unwrap_or("")).into(),
                note.into(),
            )
        }
        WizardKind::InstallFile => column![
            heading("Install from script"),
            browse_row(
                "Installer file or lutris:<slug>",
                &w.path,
                |v| Field(WF::Path, v),
                false
            ),
            meta("Prompts from the installer appear here while it runs."),
            row![
                Space::new().width(Fill),
                pbtn("Install", accent, [10, 18], Submit)
            ],
        ]
        .spacing(12)
        .into(),
        WizardKind::Import => [
            (
                "lutris",
                "Lutris",
                "Import games and runners from Lutris",
                ImportSource::Lutris,
            ),
            (
                "heroic",
                "Heroic",
                "Import Epic, GOG, and Amazon titles from Heroic",
                ImportSource::Heroic,
            ),
            (
                "steam",
                "Steam",
                "Import installed Steam libraries without moving files",
                ImportSource::Steam,
            ),
        ]
        .into_iter()
        .fold(
            column![heading("Import a library")].spacing(8),
            |c, (id, l, hint, src)| {
                let brand = icons::store_color(id);
                let badge = iced::widget::container(icons::store_icon(id, 18.0, brand))
                    .width(36)
                    .height(36)
                    .align_x(Center)
                    .align_y(Center)
                    .style(box_bg(Some(Color { a: 0.14, ..brand }), 8.0));
                c.push(list_btn(
                    row![
                        badge,
                        column![t(l).font(UI_MEDIUM).color(TEXT), meta(hint)].spacing(3),
                    ]
                    .spacing(12)
                    .align_y(Center),
                    false,
                    accent,
                    [12, 14],
                    Import(src),
                ))
            },
        )
        .into(),
    }
}

fn wizard_view(app: &App) -> Element<'_, WizardMsg> {
    let error: Element<'_, WizardMsg> = match &app.wizard.error {
        Some(e) => meta(e.clone()).color(ERROR).into(),
        None => Space::new().into(),
    };
    let running =
        app.wizard.task.is_some() && app.wizard.done.is_none() && app.wizard.error.is_none();
    let close_label = if running { "Hide" } else { "Close" };
    let content = column![
        wizard_body(app, app.accent()),
        error,
        row![
            Space::new().width(Fill),
            qbtn(close_label, [6, 10], WizardMsg::Close)
        ],
    ]
    .spacing(12);
    modal_shell(content.into(), 620.0, 24, WizardMsg::Close, None)
}
