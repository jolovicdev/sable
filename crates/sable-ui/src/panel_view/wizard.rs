//! Add-game and installer wizard modal view.

use iced::Alignment::Center;
use iced::Length::Fill;
use iced::widget::{Space, column, image, row, text_input};
use iced::{Color, Element};
use sable_ipc::{ImportSource, PromptKind};

use crate::app::{App, Message};
use crate::format;
use crate::icons;
use crate::panels::{WizardField as WF, WizardKind, WizardMsg};
use crate::theme::*;
use crate::view::{
    dropdown, heading, icon_label, img_handle, list_btn, meta, modal_shell, mono_input, pbtn, qbtn,
    t,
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
    let browse = iced::widget::button(icon_label(icons::folder(14.0, TEXT), "Browse", TEXT))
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
