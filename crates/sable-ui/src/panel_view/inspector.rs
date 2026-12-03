//! Settings inspector drawer view.

use iced::Alignment::Center;
use iced::Length::{Fill, FillPortion, Shrink};
use iced::widget::{Space, button, column, container, mouse_area, opaque, row, stack, text};
use iced::{Color, Element, padding};
use sable_core::{ConfigSource, ResolvedConfig, RunnerKind, WineTool};

use crate::app::{App, Message, Mode};
use crate::focus::Zone;
use crate::format;
use crate::icons;
use crate::inspector::{self, Edit, SandboxToggle, Switch, Tab};
use crate::panels::{InspectorField as IF, InspectorMsg};
use crate::theme::*;
use crate::view::{
    crash_hints_box, dot_badge, dropdown, hairline, heading, icon_label, meta, mono, mono_input,
    num, pbtn, qbtn, runner_sandbox_notice, sbtn, t, toggle, vscroll,
};

fn drawer_card<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    container(content)
        .padding(16)
        .width(Fill)
        .style(surface_card())
        .into()
}

fn card_heading<'a, M: 'a>(icon: Element<'a, M>, label: &'static str) -> Element<'a, M> {
    row![icon, heading(label)].spacing(8).align_y(Center).into()
}

fn browse_btn<'a>(msg: InspectorMsg) -> Element<'a, InspectorMsg> {
    button(icon_label(icons::folder(14.0, TEXT), "Browse", TEXT))
        .padding([8, 12])
        .style(btn_style(Btn::Surface))
        .on_press(msg)
        .into()
}

/// Provenance label and, for overridden values, a reset action.
fn provenance<'a>(
    source: ConfigSource,
    field: Option<(&str, &'static str)>,
    accent: Color,
) -> Element<'a, InspectorMsg> {
    let over = source == ConfigSource::Game;
    let label =
        meta(inspector::provenance(source)).color(if over { TEXT_MUTED } else { TEXT_SUBTLE });
    let Some((field, reset_label)) = field.filter(|_| over) else {
        return label.into();
    };
    let reset = button(
        text(reset_label)
            .size(SIZE_SM)
            .font(UI_MEDIUM)
            .color(accent),
    )
    .padding([2, 6])
    .style(btn_style(Btn::Quiet(false)))
    .on_press(InspectorMsg::Reset(field.into()));
    row![label, reset].spacing(6).align_y(Center).into()
}

fn field_row<'a>(
    label: &'static str,
    desc: Option<&'static str>,
    src: (ConfigSource, Option<(&str, &'static str)>),
    control: Element<'a, InspectorMsg>,
    focused: bool,
    accent: Color,
) -> Element<'a, InspectorMsg> {
    let mut left = column![
        row![
            t(label).font(UI_MEDIUM).color(TEXT),
            provenance(src.0, src.1, accent)
        ]
        .spacing(8)
        .align_y(Center),
    ]
    .spacing(3);
    if let Some(d) = desc {
        left = left.push(meta(d));
    }
    let ring = if focused { accent } else { Color::TRANSPARENT };
    container(
        row![left.width(Fill), control]
            .spacing(14)
            .align_y(Center)
            .padding([8, 0]),
    )
    .padding([0, 6])
    .style(panel(None, (ring, 2.0, 8.0), None))
    .into()
}

fn field<'a>(
    label: &'static str,
    desc: Option<&'static str>,
    src: (ConfigSource, &str),
    control: Element<'a, InspectorMsg>,
    accent: Color,
) -> Element<'a, InspectorMsg> {
    field_row(
        label,
        desc,
        (src.0, Some((src.1, "Reset"))),
        control,
        false,
        accent,
    )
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
    let edit_for = s.edit(Some(r), !on);
    let ctrl = toggle(on, accent, move |_| InspectorMsg::Edit(edit_for.clone())).into();
    let reset = match s {
        Switch::Sandbox(SandboxToggle::Enabled) => Some((s.field(), "Reset all")),
        Switch::Sandbox(_) => None,
        _ => Some((s.field(), "Reset")),
    };
    field_row(
        s.label(),
        Some(s.description()),
        (source, reset),
        ctrl,
        focused,
        accent,
    )
}

fn wine_tools(app: &App) -> Element<'_, InspectorMsg> {
    use InspectorMsg::*;
    let Some(d) = &app.detail else {
        return Space::new().into();
    };
    if !d.game.runner_kind.uses_wine() {
        return Space::new().into();
    }
    let tool_btn = |label: &'static str, msg: InspectorMsg| sbtn(label, [6, 12], msg);
    let mut running = column![].spacing(6);
    for s in app
        .sessions
        .values()
        .filter(|s| s.game_id == d.game.id && !s.kind.is_game() && !s.state.is_terminal())
    {
        if let sable_core::records::SessionKind::Tool(name) = &s.kind {
            let r = row![
                dot_badge(RUNNING),
                t(format!("{name} is running")).size(SIZE_SM),
                Space::new().width(Fill),
                sbtn("Stop", [5, 10], StopTool(s.id))
            ]
            .spacing(8)
            .align_y(Center);
            running = running.push(r);
        }
    }
    let actions = [
        ("Winecfg", Tool(WineTool::Winecfg)),
        ("Registry", Tool(WineTool::Regedit)),
        ("Console", Tool(WineTool::Console)),
        ("Run program...", BrowseProgram),
    ]
    .into_iter()
    .fold(row![].spacing(8), |r, (l, m)| r.push(tool_btn(l, m)));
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

    drawer_card(
        column![
            card_heading(icons::wine(15.0, TEXT_MUTED), "Wine tools"),
            actions,
            row![tricks, tool_btn("Install", WinetricksRun)]
                .spacing(8)
                .align_y(Center),
            running,
            hairline(),
            kill,
        ]
        .spacing(12),
    )
}

fn removal(app: &App) -> Element<'_, InspectorMsg> {
    use crate::panels::RemoveFlag::*;
    use InspectorMsg::*;
    let s = &app.inspector;
    let Some(plan) = &s.uninstall else {
        return drawer_card(
            row![
                column![
                    t("Remove game").font(UI_MEDIUM).color(TEXT),
                    meta("Remove from Sable, optionally deleting local files or the Wine prefix"),
                ]
                .spacing(2)
                .width(Fill),
                button(icon_label(icons::trash(14.0, ERROR), "Remove...", ERROR))
                    .padding([8, 14])
                    .style(btn_style(Btn::Danger))
                    .on_press(AskRemove),
            ]
            .spacing(12)
            .align_y(Center),
        );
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
    let title = t(format!("Remove {}", plan.title))
        .size(SIZE_HEADING)
        .font(UI_SEMIBOLD);
    let mut col = column![title].spacing(10);
    for (label, item) in [("Game files", &plan.files), ("Wine prefix", &plan.prefix)] {
        let Some(item) = item else { continue };
        let verdict = match &item.reason {
            Some(reason) => meta(format!("Kept: {reason}")),
            None if s.delete_files => meta("Will be deleted").color(ERROR),
            None => meta("Kept"),
        };
        let top = row![
            t(label).font(UI_MEDIUM),
            Space::new().width(Fill),
            num(format::bytes(item.bytes))
        ];
        col = col
            .push(column![top, mono(item.path.to_string()).color(TEXT_MUTED), verdict].spacing(2));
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
            "Keep in library as not installed",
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
        button(t(lbl).font(UI_SEMIBOLD).color(CANVAS))
            .padding([8, 14])
            .style(btn_style(Btn::Primary(ERROR)))
            .on_press(ConfirmRemove)
            .into()
    };
    drawer_card(
        col.push(
            row![
                Space::new().width(Fill),
                qbtn("Cancel", [8, 12], CancelRemove),
                confirm
            ]
            .spacing(8)
            .align_y(Center),
        ),
    )
}

fn tab_launch<'a>(app: &'a App, r: &ResolvedConfig, accent: Color) -> Element<'a, InspectorMsg> {
    let s = &app.inspector;
    let runner_kind = app.detail.as_ref().map(|d| &d.game.runner_kind);
    let avail: Vec<(String, String)> = s
        .runtimes
        .iter()
        .filter(|x| match runner_kind {
            Some(RunnerKind::ProtonUmu) => x.kind != "umu" && x.kind != "wine",
            Some(RunnerKind::Wine) => x.kind == "wine",
            _ => x.kind != "umu",
        })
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
    .width(260);

    let prefix_input = mono_input(
        "Default location",
        &s.prefix,
        |v| InspectorMsg::Field(IF::Prefix, v),
        [8, 10],
        Fill,
    )
    .on_submit(InspectorMsg::PrefixSave);
    let prefix_controls = column![
        row![
            t("Wine prefix folder").font(UI_MEDIUM).color(TEXT),
            provenance(r.prefix_path.source, Some(("prefix_path", "Reset")), accent),
        ]
        .spacing(8)
        .align_y(Center),
        meta("Leave blank to use Sable's managed prefix directory."),
        row![
            prefix_input,
            browse_btn(InspectorMsg::BrowsePrefix),
            pbtn("Save", accent, [8, 12], InspectorMsg::PrefixSave),
        ]
        .spacing(8)
        .align_y(Center),
    ]
    .spacing(6);

    let runtime_card = drawer_card(
        column![
            field(
                "Runtime",
                None,
                (r.runtime_id.source, "runtime_id"),
                rt_pick.into(),
                accent,
            ),
            hairline(),
            prefix_controls,
        ]
        .spacing(10),
    );

    let sync_card = drawer_card(
        column![
            card_heading(icons::zap(15.0, accent), "Synchronization & performance"),
            switch_row(app, Switch::Esync),
            hairline(),
            switch_row(app, Switch::Fsync),
            hairline(),
            switch_row(app, Switch::Ntsync),
            hairline(),
            switch_row(app, Switch::Gamemode),
            hairline(),
            switch_row(app, Switch::InhibitSleep),
        ]
        .spacing(4),
    );

    column![runtime_card, sync_card, wine_tools(app)]
        .spacing(14)
        .into()
}

fn tab_sandbox<'a>(app: &'a App, r: &ResolvedConfig, accent: Color) -> Element<'a, InspectorMsg> {
    let s = &app.inspector;

    let mut col = column![].spacing(14);

    if let Some(d) = &app.detail
        && let Some(notice) = runner_sandbox_notice(&d.game.runner_kind)
    {
        col = col.push(
            container(
                row![icons::alert(16.0, WARN), meta(notice).color(TEXT)]
                    .spacing(10)
                    .align_y(Center),
            )
            .padding(14)
            .width(Fill)
            .style(panel(
                Some(Color { a: 0.10, ..WARN }),
                (Color { a: 0.35, ..WARN }, 1.0, 10.0),
                None,
            )),
        );
    }

    let resolved_sb = r.sandbox.value.clone().unwrap_or_default();
    let lockout_action: Element<'_, InspectorMsg> = if resolved_sb.is_lockout() {
        let label = if resolved_sb.block_x11 {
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
        let block_x11 = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        button(icon_label(
            icons::shield(13.0, on_accent(SANDBOX)),
            "Enable Lockout",
            on_accent(SANDBOX),
        ))
        .padding([6, 12])
        .style(btn_style(Btn::Primary(SANDBOX)))
        .on_press(InspectorMsg::Edit(Edit::SandboxLockout {
            base: resolved_sb,
            block_x11,
        }))
        .into()
    };

    col = col.push(drawer_card(
        column![
            switch_row(app, Switch::Sandbox(SandboxToggle::Enabled)),
            hairline(),
            row![
                column![
                    t("Lockout mode").font(UI_MEDIUM).color(TEXT),
                    meta("One-click strict isolation: private home, no network, read-only game dir, and X11 blocked on Wayland."),
                ]
                .spacing(2)
                .width(Fill),
                lockout_action,
            ]
            .spacing(12)
            .align_y(Center)
            .padding([4, 0]),
        ]
        .spacing(4),
    ));

    col = col.push(drawer_card(
        column![
            card_heading(icons::shield(15.0, SANDBOX), "Isolation rules"),
            switch_row(app, Switch::Sandbox(SandboxToggle::IsolateHome)),
            hairline(),
            switch_row(app, Switch::Sandbox(SandboxToggle::IsolateNetwork)),
            hairline(),
            switch_row(app, Switch::Sandbox(SandboxToggle::ReadOnlyGameDir)),
            hairline(),
            switch_row(app, Switch::Sandbox(SandboxToggle::BlockX11)),
            hairline(),
            switch_row(app, Switch::Sandbox(SandboxToggle::SandboxInstallers)),
            hairline(),
            switch_row(app, Switch::Sandbox(SandboxToggle::AllowControllers)),
        ]
        .spacing(4),
    ));

    let sb_home_in = mono_input(
        "Default sandbox home",
        &s.sandbox_home,
        |v| InspectorMsg::Field(IF::SandboxHome, v),
        [8, 10],
        Fill,
    )
    .on_submit(InspectorMsg::SandboxHomeSave);

    let ro_in = mono_input(
        "/path/to/mods; /path/to/assets",
        &s.sandbox_ro,
        |v| InspectorMsg::Field(IF::SandboxRo, v),
        [8, 10],
        Fill,
    )
    .on_submit(InspectorMsg::SandboxBindsSave);

    let rw_in = mono_input(
        "/path/to/shared-saves",
        &s.sandbox_rw,
        |v| InspectorMsg::Field(IF::SandboxRw, v),
        [8, 10],
        Fill,
    )
    .on_submit(InspectorMsg::SandboxBindsSave);

    col = col.push(drawer_card(
        column![
            card_heading(
                icons::folder(15.0, TEXT_MUTED),
                "Sandbox folders & extra binds"
            ),
            row![
                t("Sandbox home").font(UI_MEDIUM).color(TEXT),
                provenance(
                    r.sandbox_home.source,
                    Some(("sandbox_home", "Reset")),
                    accent,
                ),
            ]
            .spacing(8)
            .align_y(Center),
            row![
                sb_home_in,
                browse_btn(InspectorMsg::BrowseSandboxHome),
                pbtn("Save", accent, [8, 12], InspectorMsg::SandboxHomeSave),
            ]
            .spacing(8)
            .align_y(Center),
            hairline(),
            t("Extra read-only folders").font(UI_MEDIUM).color(TEXT),
            meta("Semicolon-separated paths exposed read-only inside the sandbox."),
            row![ro_in, browse_btn(InspectorMsg::BrowseSandboxRo)]
                .spacing(8)
                .align_y(Center),
            t("Extra read-write folders").font(UI_MEDIUM).color(TEXT),
            meta("Semicolon-separated paths the game is allowed to write to."),
            row![rw_in, browse_btn(InspectorMsg::BrowseSandboxRw)]
                .spacing(8)
                .align_y(Center),
            row![
                Space::new().width(Fill),
                pbtn(
                    "Save folder binds",
                    accent,
                    [8, 14],
                    InspectorMsg::SandboxBindsSave
                ),
            ],
        ]
        .spacing(8),
    ));

    col.into()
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
    .width(260);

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
    .width(180);

    let mango_base = r.mangohud.value.clone().unwrap_or_default();
    let mango = toggle(
        r.mangohud.value.as_ref().is_some_and(|m| m.enabled),
        accent,
        move |v| {
            InspectorMsg::Edit(Edit::MangoHud {
                enabled: v,
                base: mango_base.clone(),
            })
        },
    );

    column![
        drawer_card(
            column![
                card_heading(icons::sliders(15.0, accent), "Display & compositor"),
                switch_row(app, Switch::Wayland),
                hairline(),
                switch_row(app, Switch::Hdr),
                hairline(),
                field(
                    "Gamescope",
                    Some("Run inside a nested micro-compositor at a fixed output resolution"),
                    (r.gamescope.source, "gamescope"),
                    gs_pick.into(),
                    accent,
                ),
            ]
            .spacing(4),
        ),
        drawer_card(
            column![
                card_heading(icons::cpu(15.0, TEXT_MUTED), "Overlay & GPU"),
                field(
                    "MangoHud",
                    Some("Show FPS, frametimes, and GPU/CPU metrics during gameplay"),
                    (r.mangohud.source, "mangohud"),
                    mango.into(),
                    accent,
                ),
                hairline(),
                field(
                    "GPU preference",
                    Some("Select a Vulkan physical device for multi-GPU systems"),
                    (r.gpu_preference.source, "gpu_preference"),
                    gpu_pick.into(),
                    accent,
                ),
            ]
            .spacing(4),
        ),
    ]
    .spacing(14)
    .into()
}

fn tab_env<'a>(app: &'a App, r: &ResolvedConfig, accent: Color) -> Element<'a, InspectorMsg> {
    use InspectorMsg::*;
    let s = &app.inspector;
    let mut env_rows = column![card_heading(
        icons::terminal(15.0, accent),
        "Environment variables"
    )]
    .spacing(6);
    for (key, value) in &r.env {
        let shown = match &value.value {
            sable_core::ResolvedEnv::Set { value } => value.clone(),
            sable_core::ResolvedEnv::Unset => "unset".into(),
            sable_core::ResolvedEnv::Extend {
                prepend, append, ..
            } => format!("{}...{}", prepend.join(":"), append.join(":")),
        };
        let env_field = format!("env.{key}");
        let row = row![
            mono(key.clone()).color(TEXT).width(FillPortion(2)),
            mono(shown).color(TEXT_MUTED).width(FillPortion(3)),
            container(provenance(
                value.source,
                Some((&env_field, "Reset")),
                accent
            ))
            .width(FillPortion(2)),
        ]
        .padding([6, 0])
        .align_y(Center);
        env_rows = env_rows.push(row).push(hairline());
    }
    if r.env.is_empty() {
        env_rows = env_rows.push(meta("No environment overrides configured."));
    }
    let add_row = row![
        mono_input("NAME", &s.env_key, EnvKey, [8, 10], FillPortion(2)).on_submit(EnvAdd),
        mono_input("value", &s.env_value, EnvValue, [8, 10], FillPortion(3)).on_submit(EnvAdd),
        pbtn("Add", accent, [8, 14], EnvAdd),
    ]
    .spacing(8)
    .align_y(Center);

    let hooks_card = drawer_card(
        column![
            card_heading(icons::zap(15.0, TEXT_MUTED), "Lifecycle hooks"),
            meta("External commands executed before launch or after the game exits."),
            row![
                t("Before launch").font(UI_MEDIUM).color(TEXT),
                provenance(
                    r.pre_launch_cmd.source,
                    Some(("pre_launch_cmd", "Reset")),
                    accent,
                ),
            ]
            .spacing(8)
            .align_y(Center),
            mono_input(
                "Command",
                &s.pre_launch,
                |v| Field(IF::PreLaunch, v),
                [8, 10],
                Fill,
            )
            .on_submit(HooksCommit),
            row![
                t("After exit").font(UI_MEDIUM).color(TEXT),
                provenance(
                    r.post_exit_cmd.source,
                    Some(("post_exit_cmd", "Reset")),
                    accent,
                ),
            ]
            .spacing(8)
            .align_y(Center),
            mono_input(
                "Command",
                &s.post_exit,
                |v| Field(IF::PostExit, v),
                [8, 10],
                Fill,
            )
            .on_submit(HooksCommit),
            row![
                Space::new().width(Fill),
                pbtn("Save hooks", accent, [8, 14], HooksCommit),
            ],
        ]
        .spacing(8),
    );

    column![
        drawer_card(column![env_rows, Space::new().height(6), add_row].spacing(8)),
        hooks_card
    ]
    .spacing(14)
    .into()
}

fn tab_saves<'a>(app: &'a App, r: &ResolvedConfig, accent: Color) -> Element<'a, InspectorMsg> {
    use InspectorMsg::*;
    let s = &app.inspector;

    let save_in = mono_input(
        "$GAMEDIR/saves; $PREFIX/drive_c/...",
        &s.save_paths,
        |v| Field(IF::SavePaths, v),
        [8, 10],
        Fill,
    )
    .on_submit(SavePathsSave);

    let save_card = drawer_card(
        column![
            row![
                t("Save locations").font(UI_MEDIUM).color(TEXT),
                provenance(r.save_paths.source, Some(("save_paths", "Reset")), accent),
            ]
            .spacing(8)
            .align_y(Center),
            meta("Semicolon-separated paths; $GAMEDIR, $PREFIX, and $HOME expand automatically."),
            row![save_in, pbtn("Save", accent, [8, 14], SavePathsSave)]
                .spacing(8)
                .align_y(Center),
        ]
        .spacing(8),
    );

    let snaps = app
        .detail
        .as_ref()
        .map_or(&[][..], |d| d.snapshots.as_slice());
    let mut snaps_col =
        column![card_heading(icons::hard_drive(15.0, accent), "Snapshots")].spacing(6);
    if snaps.is_empty() {
        snaps_col = snaps_col.push(meta("No snapshots captured yet."));
    }
    for snap in snaps.iter().take(8) {
        let sz = format::bytes(u64::try_from(snap.byte_size).unwrap_or(0));
        let r = row![
            num(format::date(snap.created_at)).color(TEXT).width(105),
            t(format::trigger_label(snap.trigger)).width(Fill),
            num(sz),
            sbtn("Restore", [5, 10], Restore(snap.id)),
        ]
        .spacing(10)
        .padding([6, 0])
        .align_y(Center);
        snaps_col = snaps_col.push(r).push(hairline());
    }

    let diag: Element<'_, InspectorMsg> = if s.hints.is_empty() {
        meta("No known issues in the last session log.").into()
    } else {
        crash_hints_box(&s.hints, false)
    };
    let diag_card = drawer_card(
        column![
            card_heading(icons::activity(15.0, TEXT_MUTED), "Diagnostics"),
            diag,
            row![
                Space::new().width(Fill),
                sbtn("Copy diagnostic report", [8, 12], Report),
            ],
        ]
        .spacing(10),
    );

    column![save_card, drawer_card(snaps_col), diag_card, removal(app)]
        .spacing(14)
        .into()
}

pub fn inspector(app: &App) -> Element<'_, Message> {
    inspector_view(app).map(Message::Inspector)
}

fn inspector_view(app: &App) -> Element<'_, InspectorMsg> {
    let s = &app.inspector;
    let accent = app.accent();

    let tab_items = [
        (
            "Launch",
            icons::play(
                14.0,
                if s.tab == Tab::Launch {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            Tab::Launch,
        ),
        (
            "Sandbox",
            icons::shield(
                14.0,
                if s.tab == Tab::Sandbox {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            Tab::Sandbox,
        ),
        (
            "Graphics",
            icons::sliders(
                14.0,
                if s.tab == Tab::Graphics {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            Tab::Graphics,
        ),
        (
            "Environment",
            icons::terminal(
                14.0,
                if s.tab == Tab::Environment {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            Tab::Environment,
        ),
        (
            "Saves & tools",
            icons::hard_drive(
                14.0,
                if s.tab == Tab::Saves {
                    accent
                } else {
                    TEXT_MUTED
                },
            ),
            Tab::Saves,
        ),
    ];
    let tabs = tab_items
        .into_iter()
        .fold(row![].spacing(16), |r, (label, ico, which)| {
            let active = s.tab == which;
            let line = container(Space::new().height(2))
                .width(Fill)
                .height(2)
                .style(box_bg(active.then_some(accent), 0.0));
            let b = button(
                row![
                    ico,
                    t(label)
                        .size(SIZE_SM)
                        .font(if active { UI_SEMIBOLD } else { UI })
                        .color(if active { TEXT } else { TEXT_MUTED }),
                ]
                .spacing(6)
                .align_y(Center),
            )
            .padding([8, 0])
            .style(btn_style(Btn::Tab(active)))
            .on_press(InspectorMsg::Tab(which));
            r.push(column![b, line].width(Shrink))
        });

    let body = match (&s.resolved, s.tab) {
        (None, _) => drawer_card(meta(
            s.error
                .as_deref()
                .unwrap_or("Loading configuration...")
                .to_string(),
        )),
        (Some(r), Tab::Launch) => tab_launch(app, r, accent),
        (Some(r), Tab::Sandbox) => tab_sandbox(app, r, accent),
        (Some(r), Tab::Graphics) => tab_graphics(app, r, accent),
        (Some(r), Tab::Environment) => tab_env(app, r, accent),
        (Some(r), Tab::Saves) => tab_saves(app, r, accent),
    };
    let title = app
        .detail
        .as_ref()
        .map(|d| format!("{} settings", d.game.title))
        .unwrap_or_else(|| "Settings".into());
    let head = row![
        icons::sliders(16.0, accent),
        text(title).size(SIZE_HEADING).font(UI_SEMIBOLD).color(TEXT),
        Space::new().width(Fill),
        button(icons::x(16.0, TEXT_MUTED))
            .padding([6, 8])
            .style(btn_style(Btn::Quiet(false)))
            .on_press(InspectorMsg::Close),
    ]
    .spacing(10)
    .align_y(Center);

    let body_scroll = vscroll(container(body).padding(padding::top(12).right(8)));
    let drawer = container(column![head, tabs, hairline(), body_scroll].spacing(8))
        .width(640)
        .height(Fill)
        .padding([20, 24])
        .style(panel(
            Some(ELEVATED),
            (BORDER_STRONG, 1.0, 0.0),
            Some((0.55, -12.0, 0.0, 48.0)),
        ));
    let scrim = mouse_area(
        container(Space::new().width(Fill).height(Fill))
            .width(Fill)
            .height(Fill)
            .style(box_bg(Some(Color { a: 0.44, ..CANVAS }), 0.0)),
    )
    .on_press(InspectorMsg::Close);
    stack![scrim, row![Space::new().width(Fill), opaque(drawer)]].into()
}
