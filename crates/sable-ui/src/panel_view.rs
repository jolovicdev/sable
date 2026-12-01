//! Views of the inspector, the add/install wizard and the deck-mode hint bar.

use iced::Alignment::Center;
use iced::Length::{Fill, FillPortion};
use iced::widget::{Space, button, column, container, image, opaque, row, text, text_input};
use iced::{Color, Element, padding};
use sable_core::{ConfigSource, ResolvedConfig, WineTool};
use sable_ipc::{ImportSource, PromptKind};

use crate::app::{App, Message, Mode};
use crate::focus::Zone;
use crate::format;
use crate::gamepad::{Family, Pad};
use crate::inspector::{self, Edit, Switch, Tab};
use crate::panels::{InspectorField as IF, InspectorMsg, WizardField as WF, WizardKind, WizardMsg};
use crate::theme::*;
use crate::view::{
    crash_hints_box, dot_badge, dropdown, hairline, heading, img_handle, list_btn, meta,
    modal_shell, mono, mono_input, num, pbtn, qbtn, t, tabs_bar, toggle, vscroll,
};

/// Provenance label and, for overridden values, a reset action.
fn provenance<'a>(source: ConfigSource, field: &str) -> Element<'a, InspectorMsg> {
    let over = source == ConfigSource::Game;
    let label =
        meta(inspector::provenance(source)).color(if over { TEXT_SECONDARY } else { TEXT_MUTED });
    if !over {
        return label.into();
    }
    let reset = button(text("Reset").size(SIZE_META).font(UI_MEDIUM))
        .padding([2, 6])
        .style(btn_style(Btn::Quiet(false)))
        .on_press(InspectorMsg::Reset(field.into()));
    row![label, reset].spacing(4).align_y(Center).into()
}

fn field_row<'a>(
    label: &'static str,
    src: (ConfigSource, &str),
    control: Element<'a, InspectorMsg>,
    focused: bool,
    accent: Color,
) -> Element<'a, InspectorMsg> {
    let left = column![t(label).color(TEXT), provenance(src.0, src.1)].spacing(2);
    let ring = if focused { accent } else { Color::TRANSPARENT };
    container(
        row![left.width(Fill), control]
            .align_y(Center)
            .padding([10, 0]),
    )
    .padding([0, 8])
    .style(panel(None, (ring, 2.0, 6.0), None))
    .into()
}

fn field<'a>(
    label: &'static str,
    src: (ConfigSource, &str),
    control: Element<'a, InspectorMsg>,
) -> Element<'a, InspectorMsg> {
    field_row(label, src, control, false, Color::TRANSPARENT)
}

fn input_field<'a>(
    label: &'static str,
    src: (ConfigSource, &str),
    ph: &str,
    val: &'a str,
    kind: IF,
    commit: InspectorMsg,
) -> Element<'a, InspectorMsg> {
    let inp =
        mono_input(ph, val, move |v| InspectorMsg::Field(kind, v), [8, 10], 300).on_submit(commit);
    field(label, src, inp.into())
}

fn switch_row<'a>(app: &App, s: Switch) -> Element<'a, InspectorMsg> {
    let Some(r) = &app.inspector.resolved else {
        return Space::new().into();
    };
    let (on, source) = s.resolved(r);
    let position = app.inspector.tab.switches().iter().position(|&x| x == s);
    let focused =
        app.mode == Mode::Deck && matches!(app.zone, Zone::Inspector(i) if position == Some(i));
    let accent = app.accent();
    let ctrl = toggle(on, accent, move |v| InspectorMsg::Edit(Edit::Switch(s, v))).into();
    field_row(s.label(), (source, s.field()), ctrl, focused, accent)
}

fn wine_tools(app: &App) -> Element<'_, InspectorMsg> {
    use InspectorMsg::*;
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    if !d.game.runner_kind.uses_wine() {
        return Space::new().into();
    }
    let tool_btn = |label: &'static str, msg: InspectorMsg| {
        button(t(label).size(SIZE_META))
            .padding([7, 12])
            .style(btn_style(Btn::Quiet(false)))
            .on_press(msg)
    };
    let mut running = column![].spacing(6);
    for s in app
        .sessions
        .values()
        .filter(|s| s.game_id == d.game.id && !s.kind.is_game() && !s.state.is_terminal())
    {
        if let sable_core::records::SessionKind::Tool(name) = &s.kind {
            let r = row![
                dot_badge(RUNNING),
                t(format!("{name} is running")).size(SIZE_META),
                Space::new().width(Fill),
                tool_btn("Stop", StopTool(s.id))
            ]
            .spacing(8)
            .align_y(Center);
            running = running.push(r);
        }
    }
    let actions = [
        ("Configuration", Tool(WineTool::Winecfg)),
        ("Registry", Tool(WineTool::Regedit)),
        ("Console", Tool(WineTool::Console)),
        ("Run a program…", BrowseProgram),
    ]
    .into_iter()
    .fold(row![].spacing(6), |r, (l, m)| r.push(tool_btn(l, m)));
    let tricks = mono_input(
        "winetricks verbs, e.g. vcrun2022 d3dcompiler_47",
        &app.inspector.winetricks,
        |v| Field(IF::Winetricks, v),
        [8, 10],
        Fill,
    )
    .on_submit(WinetricksRun);
    let kill = row![
        meta("Stops every Windows program in this prefix"),
        Space::new().width(Fill),
        tool_btn("Stop wineserver", KillWineServer)
    ]
    .align_y(Center);
    column![
        hairline(),
        meta("Wine tools").font(UI_MEDIUM),
        actions,
        row![tricks, tool_btn("Install", WinetricksRun)]
            .spacing(6)
            .align_y(Center),
        running,
        kill,
    ]
    .spacing(10)
    .padding([4, 0])
    .into()
}

fn removal(app: &App) -> Element<'_, InspectorMsg> {
    use crate::panels::RemoveFlag::*;
    use InspectorMsg::*;
    let s = &app.inspector;
    let Some(plan) = &s.uninstall else {
        let r = row![
            meta("Remove the game from Sable, optionally with its files"),
            Space::new().width(Fill),
            qbtn("Remove…", [8, 12], AskRemove),
        ]
        .align_y(Center);
        return column![hairline(), r].spacing(12).into();
    };
    let accent = app.accent();
    let toggle_row = |label: &'static str, on: bool, flag| {
        row![
            t(label),
            Space::new().width(Fill),
            toggle(on, accent, move |v| RemoveFlag(flag, v))
        ]
        .align_y(Center)
    };
    let title = t(format!("Remove {}", plan.title)).font(UI_MEDIUM);
    let mut col = column![hairline(), title].spacing(10);
    for (label, item) in [("Game files", &plan.files), ("Wine prefix", &plan.prefix)] {
        let Some(item) = item else { continue };
        let verdict = match &item.reason {
            Some(reason) => meta(format!("Kept: {reason}")),
            None if s.delete_files => meta("Will be deleted").color(ERROR),
            None => meta("Kept"),
        };
        let top = row![
            t(label),
            Space::new().width(Fill),
            num(format::bytes(item.bytes))
        ];
        col = col.push(
            column![
                top,
                mono(item.path.to_string()).color(TEXT_SECONDARY),
                verdict
            ]
            .spacing(2),
        );
    }
    if [&plan.files, &plan.prefix]
        .into_iter()
        .flatten()
        .any(|p| p.removable)
    {
        col = col.push(toggle_row(
            "Delete these files",
            s.delete_files,
            DeleteFiles,
        ));
    }
    if plan.can_keep_in_library {
        col = col.push(toggle_row(
            "Keep it in the library as not installed",
            s.keep_in_library,
            KeepInLibrary,
        ));
    }
    let confirm: Element<'_, InspectorMsg> = if plan.running {
        meta("Stop the game and its tools first")
            .color(ERROR)
            .into()
    } else {
        let lbl = if s.delete_files {
            "Delete and remove"
        } else {
            "Remove"
        };
        button(t(lbl).color(CANVAS))
            .padding([8, 14])
            .style(btn_style(Btn::Primary(ERROR)))
            .on_press(ConfirmRemove)
            .into()
    };
    col.push(
        row![
            Space::new().width(Fill),
            qbtn("Cancel", [8, 12], CancelRemove),
            confirm
        ]
        .spacing(8)
        .align_y(Center),
    )
    .into()
}

fn tab_launch<'a>(app: &'a App, r: &ResolvedConfig, accent: Color) -> Element<'a, InspectorMsg> {
    let s = &app.inspector;
    let avail: Vec<(String, String)> = s
        .runtimes
        .iter()
        .filter(|x| x.kind != "umu")
        .map(|x| (x.name.clone(), x.id.clone()))
        .collect();
    let mut runtimes = vec!["Default".into()];
    runtimes.extend(avail.iter().map(|(n, _)| n.clone()));
    let sel = Some(r.runtime_id.value.as_ref().map_or_else(
        || "Default".into(),
        |id| {
            avail
                .iter()
                .find(|(_, i)| i == id)
                .map_or_else(|| id.clone(), |(n, _)| n.clone())
        },
    ));
    let rt_pick = dropdown(runtimes, sel, accent, move |v| {
        let id = avail.iter().find(|(n, _)| *n == v).map(|(_, i)| i.clone());
        InspectorMsg::Edit(Edit::Runtime(id))
    })
    .width(300);
    column![
        field(
            "Runtime",
            (r.runtime_id.source, "runtime_id"),
            rt_pick.into()
        ),
        hairline(),
        input_field(
            "Prefix",
            (r.prefix_path.source, "prefix_path"),
            "Default location",
            &s.prefix,
            IF::Prefix,
            InspectorMsg::Edit(Edit::Prefix(s.prefix.clone())),
        ),
        wine_tools(app),
        hairline(),
        switch_row(app, Switch::Esync),
        switch_row(app, Switch::Fsync),
        switch_row(app, Switch::Ntsync),
        hairline(),
        switch_row(app, Switch::Gamemode),
        switch_row(app, Switch::InhibitSleep),
    ]
    .into()
}

fn tab_graphics<'a>(app: &'a App, r: &ResolvedConfig, accent: Color) -> Element<'a, InspectorMsg> {
    let s = &app.inspector;
    let mut gpus = vec!["Automatic".into()];
    gpus.extend(s.gpus.iter().map(|g| g.name.clone()));
    let gpu_sel = Some(
        r.gpu_preference
            .value
            .as_ref()
            .and_then(|g| g.name.clone())
            .unwrap_or_else(|| "Automatic".into()),
    );
    let gpu_list = s.gpus.clone();
    let gpu_pick = dropdown(gpus, gpu_sel, accent, move |v| {
        let sel = gpu_list
            .iter()
            .find(|g| g.name == v)
            .map(|g| sable_core::config::GpuSelector {
                vendor_id: g.vendor_id,
                device_id: g.device_id,
                pci_bus: g.pci_bus.clone(),
                device_uuid: Some(g.device_uuid.clone()),
                name: Some(g.name.clone()),
            });
        InspectorMsg::Edit(Edit::Gpu(sel))
    })
    .width(300);
    let res: Vec<String> = ["Off", "1280x800", "1920x1080", "2560x1440", "3840x2160"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let res_sel = Some(
        inspector::gamescope_size(&r.gamescope.value)
            .map_or_else(|| "Off".into(), |(w, h)| format!("{w}x{h}")),
    );
    let gs_pick = dropdown(res, res_sel, accent, |v| {
        let sz = v
            .split_once('x')
            .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
        InspectorMsg::Edit(Edit::Gamescope(sz))
    })
    .width(200);
    let mango = toggle(
        r.mangohud.value.as_ref().is_some_and(|m| m.enabled),
        accent,
        |v| InspectorMsg::Edit(Edit::MangoHud(v)),
    );
    column![
        switch_row(app, Switch::Wayland),
        switch_row(app, Switch::Hdr),
        hairline(),
        field(
            "Gamescope",
            (r.gamescope.source, "gamescope"),
            gs_pick.into()
        ),
        field(
            "Performance overlay",
            (r.mangohud.source, "mangohud"),
            mango.into()
        ),
        hairline(),
        field(
            "GPU",
            (r.gpu_preference.source, "gpu_preference"),
            gpu_pick.into()
        ),
    ]
    .into()
}

fn tab_env<'a>(app: &'a App, r: &ResolvedConfig) -> Element<'a, InspectorMsg> {
    use InspectorMsg::*;
    let s = &app.inspector;
    let mut col = column![];
    for (key, value) in &r.env {
        let shown = match &value.value {
            sable_core::ResolvedEnv::Set { value } => value.clone(),
            sable_core::ResolvedEnv::Unset => "unset".into(),
            sable_core::ResolvedEnv::Extend {
                prepend, append, ..
            } => format!("{}…{}", prepend.join(":"), append.join(":")),
        };
        let row = row![
            mono(key.clone()).color(TEXT).width(FillPortion(2)),
            mono(shown).color(TEXT_SECONDARY).width(FillPortion(3)),
            container(provenance(value.source, &format!("env.{key}"))).width(FillPortion(2)),
        ]
        .padding([8, 0])
        .align_y(Center);
        col = col.push(row).push(hairline());
    }
    if r.env.is_empty() {
        col = col.push(meta("No environment variables"));
    }
    let add_row = row![
        mono_input("NAME", &s.env_key, EnvKey, [8, 10], FillPortion(2)),
        mono_input("value", &s.env_value, EnvValue, [8, 10], FillPortion(3)).on_submit(EnvAdd),
        qbtn("Add", [8, 12], EnvAdd),
    ]
    .spacing(8);
    column![
        col,
        Space::new().height(12),
        add_row,
        Space::new().height(20),
        heading("Hooks"),
        input_field(
            "Before launch",
            (r.pre_launch_cmd.source, "pre_launch_cmd"),
            "Command",
            &s.pre_launch,
            IF::PreLaunch,
            HooksCommit
        ),
        input_field(
            "After exit",
            (r.post_exit_cmd.source, "post_exit_cmd"),
            "Command",
            &s.post_exit,
            IF::PostExit,
            HooksCommit
        ),
    ]
    .into()
}

fn tab_saves<'a>(app: &'a App, r: &ResolvedConfig) -> Element<'a, InspectorMsg> {
    use InspectorMsg::*;
    let s = &app.inspector;
    let mut col = column![
        input_field(
            "Save locations",
            (r.save_paths.source, "save_paths"),
            "$GAMEDIR/saves; $PREFIX/drive_c/…",
            &s.save_paths,
            IF::SavePaths,
            Edit(inspector::Edit::SavePaths(inspector::split_save_paths(
                &s.save_paths
            ))),
        ),
        hairline(),
        heading("Snapshots"),
    ];
    let snaps = app
        .detail
        .as_ref()
        .map_or(&[][..], |d| d.snapshots.as_slice());
    if snaps.is_empty() {
        col = col.push(meta("No snapshots yet"));
    }
    for snap in snaps.iter().take(8) {
        let sz = format::bytes(u64::try_from(snap.byte_size).unwrap_or(0));
        let r = row![
            num(format::date(snap.created_at)).color(TEXT).width(110),
            t(format::trigger_label(snap.trigger)).width(Fill),
            num(sz),
            qbtn("Restore", [4, 10], Restore(snap.id)),
        ]
        .spacing(12)
        .padding([6, 0])
        .align_y(Center);
        col = col.push(r);
    }
    let diag: Element<'_, InspectorMsg> = if s.hints.is_empty() {
        meta("No known problems in the last session log").into()
    } else {
        crash_hints_box(&s.hints, false)
    };
    col.push(Space::new().height(12))
        .push(heading("Diagnostics"))
        .push(diag)
        .push(Space::new().height(8))
        .push(qbtn("Copy redacted diagnostic report", [8, 12], Report))
        .push(removal(app))
        .into()
}

pub fn inspector(app: &App) -> Element<'_, Message> {
    inspector_view(app).map(Message::Inspector)
}

fn inspector_view(app: &App) -> Element<'_, InspectorMsg> {
    let s = &app.inspector;
    let accent = app.accent();
    let tabs = tabs_bar(
        s.tab,
        [
            ("Launch & runtime".into(), Tab::Launch),
            ("Graphics & display".into(), Tab::Graphics),
            ("Environment & hooks".into(), Tab::Environment),
            ("Saves & diagnostics".into(), Tab::Saves),
        ],
        InspectorMsg::Tab,
        accent,
        10,
        16.0,
    );
    let body = match (&s.resolved, s.tab) {
        (None, _) => meta(
            s.error
                .as_deref()
                .unwrap_or("Loading configuration")
                .to_string(),
        )
        .into(),
        (Some(r), Tab::Launch) => tab_launch(app, r, accent),
        (Some(r), Tab::Graphics) => tab_graphics(app, r, accent),
        (Some(r), Tab::Environment) => tab_env(app, r),
        (Some(r), Tab::Saves) => tab_saves(app, r),
    };
    let title = app
        .detail
        .as_ref()
        .map(|d| d.game.title.clone())
        .unwrap_or_default();
    let head = row![
        text(title).size(SIZE_HEADING).font(UI_SEMIBOLD).color(TEXT),
        Space::new().width(Fill),
        qbtn("Close", [6, 10], InspectorMsg::Close),
    ]
    .align_y(Center);
    let body_scroll = vscroll(container(body).padding(padding::top(12).right(12)));
    let drawer = container(column![head, tabs, hairline(), body_scroll].spacing(8))
        .width(640)
        .height(Fill)
        .padding([20, 24])
        .style(panel(
            Some(ELEVATED),
            (HAIRLINE, 1.0, 0.0),
            Some((0.5, -12.0, 0.0, 48.0)),
        ));
    row![Space::new().width(Fill), opaque(drawer)].into()
}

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
    row![input, qbtn("Browse", [10, 12], WizardMsg::Browse)]
        .spacing(8)
        .into()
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
            t(prompt.message.clone()).color(TEXT_SECONDARY)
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
        let done = button(t("Done"))
            .padding([10, 18])
            .style(btn_style(Btn::Primary(accent)))
            .on_press(Close);
        return column![
            heading("Installed"),
            t(format!("The game is in your library as {slug}.")).color(TEXT_SECONDARY),
            row![Space::new().width(Fill), done],
        ]
        .spacing(12)
        .into();
    }
    if let Some(progress) = &w.progress {
        return column![
            heading("Installing"),
            t(progress.clone()).color(TEXT_SECONDARY),
            iced::widget::progress_bar(0.0..=1.0, 0.5).girth(4),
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
        WizardKind::Choose => [
            (
                "Add a program on this computer",
                "A game or launcher that is already installed",
                WizardKind::AddLocal,
            ),
            (
                "Install from a setup program",
                "A Windows game's setup.exe or .msi; Sable finds the game when it finishes",
                WizardKind::Setup,
            ),
            (
                "Install with an installer script",
                "A sable.install.toml or Lutris script, or lutris:<slug>",
                WizardKind::InstallFile,
            ),
            (
                "Import a library",
                "Lutris, Heroic or Steam, without changing their files",
                WizardKind::Import,
            ),
        ]
        .into_iter()
        .fold(
            column![heading("Add a game")].spacing(8),
            |c, (l, hint, kind)| {
                c.push(list_btn(
                    column![t(l).font(UI_MEDIUM).color(TEXT), meta(hint)].spacing(4),
                    false,
                    accent,
                    [14, 16],
                    Choose(kind),
                ))
            },
        )
        .into(),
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
                "The setup opens in its own window, in a new Wine prefix for this game. \
                 Keep the suggested folder if it offers one. When it finishes, Sable finds \
                 the game and adds it, or asks which program starts it.",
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
            heading("Install"),
            browse_row(
                "Installer file or lutris:<slug>",
                &w.path,
                |v| Field(WF::Path, v),
                false
            ),
            meta("Questions the installer asks appear here while it runs."),
            row![
                Space::new().width(Fill),
                pbtn("Install", accent, [10, 18], Submit)
            ],
        ]
        .spacing(12)
        .into(),
        WizardKind::Import => [
            ("Lutris", ImportSource::Lutris),
            ("Heroic", ImportSource::Heroic),
            ("Steam", ImportSource::Steam),
        ]
        .into_iter()
        .fold(
            column![heading("Import a library")].spacing(8),
            |c, (l, src)| {
                c.push(list_btn(
                    t(l).font(UI_MEDIUM).color(TEXT),
                    false,
                    accent,
                    [14, 16],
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

/// Controller hints along the bottom of deck mode.
pub fn hint_bar(app: &App) -> Element<'_, Message> {
    let family = app.pad.unwrap_or(Family::Xbox);
    let glyph = |p: Pad| {
        container(
            text(family.glyph(p))
                .size(16)
                .font(UI_SEMIBOLD)
                .color(CANVAS),
        )
        .padding([2, 8])
        .style(box_bg(Some(TEXT), 11.0))
    };
    let label = |s: &'static str| text(s).size(18).font(UI_MEDIUM).color(TEXT);
    let item = |p: Pad, s: &'static str| row![glyph(p), label(s)].spacing(10).align_y(Center);
    let detail = app.detail.is_some();
    let mut r = row![
        Space::new().width(Fill),
        item(Pad::Confirm, if detail { "Play" } else { "Open" })
    ]
    .spacing(28)
    .align_y(Center);
    if detail {
        r = r
            .push(item(Pad::Inspect, "Inspect"))
            .push(item(Pad::Back, "Back"));
    }
    let tabs = row![
        glyph(Pad::PrevTab),
        glyph(Pad::NextTab),
        label(if detail { "Tabs" } else { "Views" })
    ]
    .spacing(8)
    .align_y(Center);
    container(r.push(item(Pad::Search, "Search")).push(tabs))
        .width(Fill)
        .height(64)
        .padding([0, 32])
        .align_y(Center)
        .style(panel(Some(ELEVATED), (HAIRLINE, 1.0, 0.0), None))
        .into()
}
