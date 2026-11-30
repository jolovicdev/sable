//! Provenance inspector: edits to a game's configuration layer.
//!
//! The inspector shows the resolved configuration with the layer each value
//! came from. Edits are written to the game layer only; resetting a field
//! removes it from the game layer so the inherited value applies again.

use sable_core::config::{GamescopeSpec, GpuSelector, HookCommand, MangoHudSpec};
use sable_core::{ConfigPatch, ConfigSource, EnvOp, ResolvedConfig};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Launch,
    Graphics,
    Environment,
    Saves,
}

impl Tab {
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
}

macro_rules! switches {
    ($(($v:ident, $f:ident, $label:expr)),+ $(,)?) => {
        impl Switch {
            pub fn field(self) -> &'static str {
                match self { $(Self::$v => stringify!($f)),+ }
            }

            pub fn label(self) -> &'static str {
                match self { $(Self::$v => $label),+ }
            }

            pub fn resolved(self, r: &ResolvedConfig) -> (bool, ConfigSource) {
                let s = match self { $(Self::$v => &r.$f),+ };
                (s.value.unwrap_or(false), s.source)
            }

            fn slot(self, p: &mut ConfigPatch) -> &mut Option<bool> {
                match self { $(Self::$v => &mut p.$f),+ }
            }
        }
    };
}

switches!(
    (Esync, esync, "Esync"),
    (Fsync, fsync, "Fsync"),
    (Ntsync, ntsync, "NTSYNC"),
    (Wayland, wine_wayland, "Native Wayland"),
    (Hdr, hdr, "HDR"),
    (Gamemode, gamemode, "GameMode"),
    (InhibitSleep, inhibit_sleep, "Keep the screen awake"),
);

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Switch(Switch, bool),
    Runtime(Option<String>),
    Prefix(String),
    /// Output resolution for gamescope; `None` turns gamescope off.
    Gamescope(Option<(u32, u32)>),
    MangoHud(bool),
    FpsLimit(Option<u32>),
    Gpu(Option<GpuSelector>),
    EnvSet(String, String),
    EnvUnset(String),
    SavePaths(Vec<String>),
    PreLaunch(String),
    PostExit(String),
}

/// Save paths as one line for a single-line input, separated by semicolons.
pub fn save_paths_line(paths: &[String]) -> String {
    paths.join("; ")
}

/// The paths in a line written by [`save_paths_line`] or typed by the user.
pub fn split_save_paths(line: &str) -> Vec<String> {
    line.split(';').map(str::to_string).collect()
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

/// Applies an edit to the game layer.
pub fn apply(patch: &mut ConfigPatch, edit: Edit) {
    match edit {
        Edit::Switch(s, on) => *s.slot(patch) = Some(on),
        Edit::Runtime(id) => patch.runtime_id = id,
        Edit::Prefix(p) => patch.prefix_path = (!p.trim().is_empty()).then(|| p.trim().into()),
        Edit::Gamescope(Some((w, h))) => {
            let spec = patch.gamescope.get_or_insert_with(Default::default);
            (spec.output_width, spec.output_height) = (Some(w), Some(h));
        }
        Edit::Gamescope(None) => patch.gamescope = None,
        Edit::MangoHud(on) => patch.mangohud.get_or_insert_with(Default::default).enabled = on,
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
}
