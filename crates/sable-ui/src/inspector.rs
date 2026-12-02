//! Provenance inspector: edits to a configuration layer.
//!
//! The inspector shows the resolved configuration with the layer each value
//! came from. Edits are written to the active layer only; resetting a field
//! removes it from that layer so the inherited value applies again.

use camino::Utf8PathBuf;
use sable_core::config::{GamescopeSpec, GpuSelector, HookCommand, MangoHudSpec, SandboxSpec};
use sable_core::{ConfigPatch, ConfigSource, EnvOp, ResolvedConfig};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Launch,
    Sandbox,
    Graphics,
    Environment,
    Saves,
}

impl Tab {
    pub const ALL: [Self; 5] = [
        Self::Launch,
        Self::Sandbox,
        Self::Graphics,
        Self::Environment,
        Self::Saves,
    ];

    /// The switches this tab shows, in the order controller focus visits them.
    pub fn switches(self) -> &'static [Switch] {
        match self {
            Self::Launch => &[
                Switch::Esync,
                Switch::Fsync,
                Switch::Ntsync,
                Switch::Gamemode,
                Switch::InhibitSleep,
            ],
            Self::Graphics => &[Switch::Wayland, Switch::Hdr],
            Self::Sandbox => &[
                Switch::Sandbox(SandboxToggle::Enabled),
                Switch::Sandbox(SandboxToggle::IsolateHome),
                Switch::Sandbox(SandboxToggle::IsolateNetwork),
                Switch::Sandbox(SandboxToggle::ReadOnlyGameDir),
                Switch::Sandbox(SandboxToggle::BlockX11),
                Switch::Sandbox(SandboxToggle::SandboxInstallers),
                Switch::Sandbox(SandboxToggle::AllowControllers),
            ],
            Self::Environment | Self::Saves => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    Esync,
    Fsync,
    Ntsync,
    Wayland,
    Hdr,
    Gamemode,
    InhibitSleep,
    Sandbox(SandboxToggle),
}

macro_rules! switches {
    ($(($v:ident, $f:ident, $label:expr, $desc:expr)),+ $(,)?) => {
        impl Switch {
            pub fn field(self) -> &'static str {
                match self {
                    $(Self::$v => stringify!($f),)+
                    Self::Sandbox(_) => "sandbox",
                }
            }

            pub fn label(self) -> &'static str {
                match self {
                    $(Self::$v => $label,)+
                    Self::Sandbox(t) => t.label(),
                }
            }

            pub fn description(self) -> &'static str {
                match self {
                    $(Self::$v => $desc,)+
                    Self::Sandbox(t) => t.description(),
                }
            }

            pub fn resolved(self, r: &ResolvedConfig) -> (bool, ConfigSource) {
                match self {
                    $(Self::$v => {
                        let s = &r.$f;
                        (s.value.unwrap_or(false), s.source)
                    })+
                    Self::Sandbox(t) => {
                        let sb = r.sandbox.value.clone().unwrap_or_default();
                        (t.get(&sb), r.sandbox.source)
                    }
                }
            }

            pub fn edit(self, r: Option<&ResolvedConfig>, value: bool) -> Edit {
                match self {
                    Self::Sandbox(toggle) => Edit::SandboxToggle {
                        toggle,
                        value,
                        base: r.and_then(|cfg| cfg.sandbox.value.clone()).unwrap_or_default(),
                    },
                    other => Edit::Switch(other, value),
                }
            }

            fn slot(self, p: &mut ConfigPatch) -> Option<&mut Option<bool>> {
                match self {
                    $(Self::$v => Some(&mut p.$f),)+
                    Self::Sandbox(_) => None,
                }
            }
        }
    };
}

switches!(
    (
        Esync,
        esync,
        "Esync",
        "Eventfd-based Wine synchronization for lower CPU overhead"
    ),
    (
        Fsync,
        fsync,
        "Fsync",
        "Futex-based synchronization; requires Linux 5.16 or newer"
    ),
    (
        Ntsync,
        ntsync,
        "NTSYNC",
        "Kernel NT synchronization driver; disables Esync and Fsync when active"
    ),
    (
        Wayland,
        wine_wayland,
        "Native Wayland",
        "Run Wine windows directly on Wayland instead of XWayland"
    ),
    (
        Hdr,
        hdr,
        "HDR",
        "Enable HDR output when running under a compatible Wayland compositor"
    ),
    (
        Gamemode,
        gamemode,
        "GameMode",
        "Request CPU performance governor and I/O priority while playing"
    ),
    (
        InhibitSleep,
        inhibit_sleep,
        "Keep the screen awake",
        "Prevent display dimming or system sleep during a session"
    ),
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxToggle {
    Enabled,
    IsolateHome,
    IsolateNetwork,
    ReadOnlyGameDir,
    BlockX11,
    SandboxInstallers,
    AllowControllers,
}

impl SandboxToggle {
    pub fn label(self) -> &'static str {
        match self {
            Self::Enabled => "Enable Bubblewrap sandbox",
            Self::IsolateHome => "Isolate home folder",
            Self::IsolateNetwork => "Block network access",
            Self::ReadOnlyGameDir => "Read-only game folder",
            Self::BlockX11 => "Block host X11",
            Self::SandboxInstallers => "Sandbox Windows installers",
            Self::AllowControllers => "Allow gamepads & controllers",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Enabled => "Isolate the game process using Linux namespaces and bind mounts",
            Self::IsolateHome => {
                "Prevent the game from reading or modifying your real home directory"
            }
            Self::IsolateNetwork => {
                "Unshare the network namespace so the game cannot reach the internet"
            }
            Self::ReadOnlyGameDir => "Mount the install directory read-only during play",
            Self::BlockX11 => {
                "Hide host X11 sockets to prevent keylogging (requires Wayland or gamescope)"
            }
            Self::SandboxInstallers => {
                "Run Windows setup.exe and .msi installers inside Bubblewrap"
            }
            Self::AllowControllers => {
                "Pass through verified gamepad devices only (keyboards and security keys are blocked)"
            }
        }
    }

    pub fn get(self, spec: &SandboxSpec) -> bool {
        match self {
            Self::Enabled => spec.enabled,
            Self::IsolateHome => spec.isolate_home,
            Self::IsolateNetwork => spec.isolate_network,
            Self::ReadOnlyGameDir => spec.read_only_game_dir,
            Self::BlockX11 => spec.block_x11,
            Self::SandboxInstallers => spec.sandbox_installers,
            Self::AllowControllers => spec.allow_controllers,
        }
    }

    pub fn set(self, spec: &mut SandboxSpec, value: bool) {
        match self {
            Self::Enabled => spec.enabled = value,
            Self::IsolateHome => spec.isolate_home = value,
            Self::IsolateNetwork => spec.isolate_network = value,
            Self::ReadOnlyGameDir => spec.read_only_game_dir = value,
            Self::BlockX11 => spec.block_x11 = value,
            Self::SandboxInstallers => spec.sandbox_installers = value,
            Self::AllowControllers => spec.allow_controllers = value,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Switch(Switch, bool),
    Runtime(Option<String>),
    Prefix(String),
    /// Output resolution for gamescope; `None` turns gamescope off.
    Gamescope(Option<(u32, u32)>),
    MangoHud {
        enabled: bool,
        base: MangoHudSpec,
    },
    FpsLimit(Option<u32>),
    Gpu(Option<GpuSelector>),
    EnvSet(String, String),
    EnvUnset(String),
    SavePaths(Vec<String>),
    PreLaunch(String),
    PostExit(String),
    SandboxToggle {
        toggle: SandboxToggle,
        value: bool,
        base: SandboxSpec,
    },
    SandboxLockout {
        base: SandboxSpec,
        block_x11: bool,
    },
    SandboxBinds {
        ro: Vec<Utf8PathBuf>,
        rw: Vec<Utf8PathBuf>,
        base: SandboxSpec,
    },
    SandboxHome(String),
}

/// Save paths as one line for a single-line input, separated by semicolons.
pub fn save_paths_line(paths: &[String]) -> String {
    paths.join("; ")
}

/// The paths in a line written by [`save_paths_line`] or typed by the user.
pub fn split_save_paths(line: &str) -> Vec<String> {
    line.split(';').map(str::to_string).collect()
}

pub fn utf8_paths_line(paths: &[Utf8PathBuf]) -> String {
    paths
        .iter()
        .map(|p| p.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn split_utf8_paths(line: &str) -> Vec<Utf8PathBuf> {
    line.split(';')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(Utf8PathBuf::from)
        .collect()
}

/// A hook as one editable line: the program and its arguments, each quoted when it
/// needs to be, so the line splits back into the same words.
pub fn hook_line(hook: &HookCommand) -> String {
    std::iter::once(&hook.program)
        .chain(&hook.args)
        .map(|word| {
            let plain = !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%$".contains(c));
            if plain {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Splits a hook line into words: whitespace separates them, quotes group them, and a
/// backslash outside single quotes takes the next character literally.
fn split_words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quote, mut started) = (Vec::new(), String::new(), None, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            ('\'' | '"', None) => (quote, started) = (Some(c), true),
            (q, Some(open)) if q == open => quote = None,
            ('\\', q) if q != Some('\'') => {
                word.extend(chars.next());
                started = true;
            }
            (c, None) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (c, _) => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// Sets a hook's program and arguments from an edited line. The working directory and
/// timeout, which the line does not show, are kept.
fn edit_hook(hook: &mut Option<HookCommand>, line: &str) {
    let mut words = split_words(line).into_iter();
    let Some(program) = words.next() else {
        *hook = None;
        return;
    };
    let args = words.collect();
    match hook {
        Some(h) => (h.program, h.args) = (program, args),
        None => {
            *hook = Some(HookCommand {
                program,
                args,
                working_dir: None,
                timeout_ms: None,
            });
        }
    }
}

/// Applies an edit to the configuration layer.
pub fn apply(patch: &mut ConfigPatch, edit: Edit) {
    match edit {
        Edit::Switch(s, on) => match s {
            Switch::Sandbox(toggle) => {
                let spec = patch.sandbox.get_or_insert_with(SandboxSpec::default);
                toggle.set(spec, on);
            }
            _ => {
                if let Some(slot) = s.slot(patch) {
                    *slot = Some(on);
                }
            }
        },
        Edit::Runtime(id) => patch.runtime_id = id,
        Edit::Prefix(p) => patch.prefix_path = (!p.trim().is_empty()).then(|| p.trim().into()),
        Edit::Gamescope(Some((w, h))) => {
            let spec = patch.gamescope.get_or_insert_with(Default::default);
            (spec.output_width, spec.output_height) = (Some(w), Some(h));
        }
        Edit::Gamescope(None) => patch.gamescope = None,
        Edit::MangoHud { enabled, base } => {
            patch.mangohud.get_or_insert(base).enabled = enabled;
        }
        Edit::FpsLimit(limit) => {
            let spec = patch.mangohud.get_or_insert_with(|| MangoHudSpec {
                enabled: true,
                ..MangoHudSpec::default()
            });
            spec.fps_limit = limit;
        }
        Edit::Gpu(gpu) => patch.gpu_preference = gpu,
        Edit::EnvSet(k, v) if !k.trim().is_empty() => {
            patch.env.insert(k.trim().to_string(), EnvOp::set(v));
        }
        Edit::EnvSet(_, _) => {}
        Edit::EnvUnset(k) => {
            patch.env.insert(k, EnvOp::Unset);
        }
        Edit::SavePaths(paths) => {
            let paths: Vec<String> = paths
                .into_iter()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            patch.save_paths = (!paths.is_empty()).then_some(paths);
        }
        Edit::PreLaunch(line) => edit_hook(&mut patch.pre_launch_cmd, &line),
        Edit::PostExit(line) => edit_hook(&mut patch.post_exit_cmd, &line),
        Edit::SandboxToggle {
            toggle,
            value,
            base,
        } => {
            let spec = patch.sandbox.get_or_insert(base);
            toggle.set(spec, value);
        }
        Edit::SandboxLockout { base, block_x11 } => {
            let spec = patch.sandbox.get_or_insert(base);
            let mut lockout = sable_core::config::SandboxPatch::lockout();
            lockout.block_x11 = Some(block_x11);
            spec.apply_patch(&lockout);
        }
        Edit::SandboxBinds { ro, rw, base } => {
            let spec = patch.sandbox.get_or_insert(base);
            spec.extra_ro_binds = ro;
            spec.extra_rw_binds = rw;
        }
        Edit::SandboxHome(path) => {
            patch.sandbox_home = (!path.trim().is_empty()).then(|| path.trim().into());
        }
    }
}

/// Muted provenance label shown next to a value.
pub fn provenance(source: ConfigSource) -> &'static str {
    source.label()
}

pub fn gamescope_size(spec: &Option<GamescopeSpec>) -> Option<(u32, u32)> {
    let s = spec.as_ref()?;
    Some((s.output_width?, s.output_height?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sable_core::{ResolvedEnv, resolve_config};

    #[test]
    fn override_then_reset_returns_to_the_inherited_value() {
        let runner = ConfigPatch {
            esync: Some(false),
            ..ConfigPatch::default()
        };
        let mut game = ConfigPatch::default();
        let resolve = |g: &ConfigPatch| {
            resolve_config(
                &ConfigPatch::builtin_defaults(),
                None,
                Some(&runner),
                Some(g),
                None,
            )
        };
        let before = resolve(&game);
        assert_eq!(
            Switch::Esync.resolved(&before),
            (false, ConfigSource::Runner)
        );
        apply(&mut game, Edit::Switch(Switch::Esync, true));
        assert_eq!(
            Switch::Esync.resolved(&resolve(&game)),
            (true, ConfigSource::Game)
        );
        assert_eq!(provenance(ConfigSource::Game), "Overridden");
        assert!(game.clear(Switch::Esync.field()));
        assert_eq!(resolve(&game), before);
        assert!(game.is_empty());
    }

    #[test]
    fn environment_and_hooks() {
        let global = ConfigPatch {
            env: [("DXVK_HUD".to_string(), EnvOp::set("fps"))].into(),
            ..ConfigPatch::default()
        };
        let mut game = ConfigPatch::default();
        apply(&mut game, Edit::EnvUnset("DXVK_HUD".into()));
        apply(&mut game, Edit::EnvSet(" PROTON_LOG ".into(), "1".into()));
        apply(
            &mut game,
            Edit::PreLaunch("/usr/bin/notify-send starting".into()),
        );
        apply(
            &mut game,
            Edit::SavePaths(vec!["$GAMEDIR/saves".into(), " ".into()]),
        );
        let resolve = |g: &ConfigPatch| {
            resolve_config(&ConfigPatch::default(), Some(&global), None, Some(g), None)
        };
        let r = resolve(&game);
        assert_eq!(r.env["DXVK_HUD"].value, ResolvedEnv::Unset);
        assert_eq!(r.env["PROTON_LOG"].source, ConfigSource::Game);
        assert_eq!(r.pre_launch_cmd.value.unwrap().args, ["starting"]);
        assert_eq!(r.save_paths.value.unwrap(), ["$GAMEDIR/saves"]);
        assert!(game.clear("env.DXVK_HUD"));
        assert_eq!(resolve(&game).env["DXVK_HUD"].source, ConfigSource::Global);
    }

    #[test]
    fn several_save_paths_fit_one_line() {
        let paths = vec![
            "$GAMEDIR/saves".to_string(),
            "$PREFIX/drive_c/users/steamuser/Saved Games/Game".to_string(),
        ];
        let mut game = ConfigPatch::default();
        let mut line = save_paths_line(&paths);
        line.push_str("; $HOME/.config/game ;");
        apply(&mut game, Edit::SavePaths(split_save_paths(&line)));
        let mut expected = paths;
        expected.push("$HOME/.config/game".into());
        assert_eq!(game.save_paths, Some(expected));
    }

    #[test]
    fn hooks_round_trip_through_their_line() {
        let stored = HookCommand {
            program: "/opt/My Tools/notify".into(),
            args: vec![
                "game started".into(),
                "it's".into(),
                String::new(),
                "$HOME".into(),
            ],
            working_dir: Some("/tmp".into()),
            timeout_ms: Some(1500),
        };
        let mut game = ConfigPatch {
            pre_launch_cmd: Some(stored.clone()),
            ..ConfigPatch::default()
        };
        apply(&mut game, Edit::PreLaunch(hook_line(&stored)));
        assert_eq!(game.pre_launch_cmd.as_ref(), Some(&stored));

        apply(
            &mut game,
            Edit::PreLaunch(r#"echo "two words" a\ b"#.into()),
        );
        let edited = game.pre_launch_cmd.clone().unwrap();
        assert_eq!(edited.args, ["two words", "a b"]);
        assert_eq!(
            (edited.working_dir, edited.timeout_ms),
            (stored.working_dir, Some(1500))
        );

        apply(&mut game, Edit::PreLaunch("  ".into()));
        assert!(game.pre_launch_cmd.is_none());
    }

    #[test]
    fn gamescope_and_mangohud_edits_compose() {
        let mut game = ConfigPatch::default();
        apply(&mut game, Edit::Gamescope(Some((2560, 1440))));
        apply(&mut game, Edit::FpsLimit(Some(141)));
        assert_eq!(gamescope_size(&game.gamescope), Some((2560, 1440)));
        assert_eq!(
            game.mangohud.as_ref().map(|m| (m.enabled, m.fps_limit)),
            Some((true, Some(141)))
        );
        apply(&mut game, Edit::Gamescope(None));
        assert!(game.gamescope.is_none());
    }

    #[test]
    fn sandbox_edits_preserve_siblings_and_reset() {
        let mut game = ConfigPatch::default();
        let base = SandboxSpec::default();
        apply(
            &mut game,
            Edit::SandboxToggle {
                toggle: SandboxToggle::Enabled,
                value: true,
                base: base.clone(),
            },
        );
        apply(
            &mut game,
            Edit::SandboxToggle {
                toggle: SandboxToggle::IsolateNetwork,
                value: true,
                base: base.clone(),
            },
        );
        apply(
            &mut game,
            Edit::SandboxBinds {
                ro: split_utf8_paths("/opt/mods; /usr/share/fonts"),
                rw: split_utf8_paths("/home/u/saves"),
                base,
            },
        );
        apply(&mut game, Edit::SandboxHome("/home/u/sandbox".into()));
        let spec = game.sandbox.as_ref().unwrap();
        assert!(spec.enabled);
        assert!(spec.isolate_network);
        assert!(spec.isolate_home);
        assert!(spec.allow_controllers);
        assert_eq!(spec.extra_ro_binds.len(), 2);
        assert_eq!(spec.extra_rw_binds.len(), 1);
        assert_eq!(
            game.sandbox_home.as_ref().map(|p| p.as_str()),
            Some("/home/u/sandbox")
        );
        assert!(game.clear("sandbox"));
        assert!(game.clear("sandbox_home"));
        assert!(game.is_empty());
    }
}
