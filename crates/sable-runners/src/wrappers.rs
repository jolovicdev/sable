//! Compositor, overlay and performance wrappers applied around a game command.

use camino::Utf8Path;
use sable_core::ResolvedLaunchSpec;
use sable_core::config::{GamescopeSpec, MangoHudSpec, Upscaler, WindowMode};

/// Host tools available for wrapping.
#[derive(Clone, Debug, Default)]
pub struct Tools {
    pub gamescope: Option<camino::Utf8PathBuf>,
    pub mangohud: Option<camino::Utf8PathBuf>,
    pub gamemoderun: Option<camino::Utf8PathBuf>,
    pub bwrap: Option<camino::Utf8PathBuf>,
    /// Cached probe result for nested `bwrap` user/PID namespaces (required for Proton `umu-run`).
    /// `None` means unprobed (assumed supported in synthetic unit tests).
    pub bwrap_nested: Option<bool>,
    /// Cached probe result for `bwrap --clearenv` support (bubblewrap >= 0.5.0).
    /// `None` means unprobed (assumed supported in synthetic unit tests).
    pub bwrap_clearenv: Option<bool>,
}

impl Tools {
    pub fn detect() -> Self {
        let bwrap = sable_wine::which("bwrap");
        let bwrap_nested = bwrap
            .as_deref()
            .map(|b| crate::sandbox::probe_nested_bwrap(b).is_ok());
        let bwrap_clearenv = bwrap.as_deref().map(crate::sandbox::probe_bwrap_clearenv);
        Self {
            gamescope: sable_wine::which("gamescope"),
            mangohud: sable_wine::which("mangohud"),
            gamemoderun: sable_wine::which("gamemoderun"),
            bwrap,
            bwrap_nested,
            bwrap_clearenv,
        }
    }
}

pub fn gamescope_args(spec: &GamescopeSpec, mangohud: bool) -> Vec<String> {
    let mut args = Vec::new();
    let mut push = |flag: &str, value: Option<u32>| {
        if let Some(v) = value {
            args.push(flag.to_string());
            args.push(v.to_string());
        }
    };
    push("-W", spec.output_width);
    push("-H", spec.output_height);
    push("-w", spec.internal_width);
    push("-h", spec.internal_height);
    push("-r", spec.refresh_rate);
    if let Some(upscaler) = spec.upscaler {
        args.push("-F".into());
        args.push(
            match upscaler {
                Upscaler::Fsr => "fsr",
                Upscaler::Nis => "nis",
                Upscaler::Linear => "linear",
            }
            .into(),
        );
    }
    match spec.window_mode {
        WindowMode::Fullscreen => args.push("-f".into()),
        WindowMode::Borderless => args.push("-b".into()),
        WindowMode::Windowed => {}
    }
    if spec.hdr {
        args.push("--hdr-enabled".into());
    }
    if spec.grab_cursor {
        args.push("--force-grab-cursor".into());
    }
    if mangohud {
        args.push("--mangoapp".into());
    }
    args.push("--".into());
    args
}

/// MangoHud configuration file contents for a session.
pub fn mangohud_config(spec: &MangoHudSpec) -> String {
    let mut lines = Vec::new();
    if let Some(preset) = spec.preset {
        lines.push(format!("preset={preset}"));
    }
    for metric in &spec.metrics {
        lines.push(metric.clone());
    }
    if let Some(limit) = spec.fps_limit {
        lines.push(format!("fps_limit={limit}"));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// Applies display wrappers (`gamescope`, `mangohud`) around a game command.
/// Returns the MangoHud config file to write, if any.
///
/// Under gamescope MangoHud runs as `--mangoapp` instead of an injected layer.
pub fn apply_display(
    mut spec: ResolvedLaunchSpec,
    gamescope: Option<&GamescopeSpec>,
    mangohud: Option<&MangoHudSpec>,
    tools: &Tools,
    session_dir: &Utf8Path,
) -> (ResolvedLaunchSpec, Option<(camino::Utf8PathBuf, String)>) {
    let mut config_file = None;
    let mangohud = mangohud.filter(|m| m.enabled);
    if let Some(m) = mangohud {
        let path = session_dir.join("MangoHud.conf");
        spec.set_env("MANGOHUD_CONFIGFILE", path.as_str());
        config_file = Some((path, mangohud_config(m)));
    }
    let use_gamescope = gamescope.is_some() && tools.gamescope.is_some();
    if mangohud.is_some() && !use_gamescope {
        match &tools.mangohud {
            Some(bin) => spec = spec.wrap(bin.as_str(), Vec::new()),
            // Without the wrapper only the Vulkan layer can be enabled.
            None => spec.set_env("MANGOHUD", "1"),
        }
    }
    if let (Some(gs), Some(bin)) = (gamescope, &tools.gamescope) {
        spec = spec.wrap(bin.as_str(), gamescope_args(gs, mangohud.is_some()));
    }
    (spec, config_file)
}

/// Applies `gamemoderun` around the outermost launch command when enabled and installed.
pub fn apply_gamemode(
    mut spec: ResolvedLaunchSpec,
    gamemode: bool,
    tools: &Tools,
) -> ResolvedLaunchSpec {
    if gamemode && let Some(bin) = &tools.gamemoderun {
        spec = spec.wrap(bin.as_str(), Vec::new());
    }
    spec
}

/// Applies the configured wrappers. Returns the MangoHud config file to write, if any.
///
/// Order from the outside in: `gamemoderun`, `gamescope ... --`, `mangohud`, game.
/// Under gamescope MangoHud runs as `--mangoapp` instead of an injected layer.
pub fn apply(
    spec: ResolvedLaunchSpec,
    gamescope: Option<&GamescopeSpec>,
    mangohud: Option<&MangoHudSpec>,
    gamemode: bool,
    tools: &Tools,
    session_dir: &Utf8Path,
) -> (ResolvedLaunchSpec, Option<(camino::Utf8PathBuf, String)>) {
    let (spec, config_file) = apply_display(spec, gamescope, mangohud, tools, session_dir);
    (apply_gamemode(spec, gamemode, tools), config_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrappers_nest_in_order() {
        let tools = Tools {
            gamescope: Some("/usr/bin/gamescope".into()),
            mangohud: Some("/usr/bin/mangohud".into()),
            gamemoderun: Some("/usr/bin/gamemoderun".into()),
            ..Tools::default()
        };
        let gs = GamescopeSpec {
            output_width: Some(2560),
            output_height: Some(1440),
            refresh_rate: Some(165),
            upscaler: Some(Upscaler::Fsr),
            hdr: true,
            ..GamescopeSpec::default()
        };
        let mh = MangoHudSpec {
            enabled: true,
            preset: Some(2),
            metrics: vec!["gpu_temp".into()],
            fps_limit: Some(144),
        };
        let base = ResolvedLaunchSpec::new("/g/game", "/g").arg("-x");
        let (spec, conf) = apply(base, Some(&gs), Some(&mh), true, &tools, "/run/s".into());
        assert_eq!(spec.program, "/usr/bin/gamemoderun");
        assert_eq!(
            spec.args,
            [
                "/usr/bin/gamescope",
                "-W",
                "2560",
                "-H",
                "1440",
                "-r",
                "165",
                "-F",
                "fsr",
                "-f",
                "--hdr-enabled",
                "--mangoapp",
                "--",
                "/g/game",
                "-x"
            ]
        );
        let (path, text) = conf.unwrap();
        assert_eq!(path, "/run/s/MangoHud.conf");
        assert_eq!(text, "preset=2\ngpu_temp\nfps_limit=144\n");
        assert_eq!(
            spec.env["MANGOHUD_CONFIGFILE"].as_deref(),
            Some("/run/s/MangoHud.conf")
        );
    }

    #[test]
    fn mangohud_without_gamescope_uses_wrapper_and_missing_tools_are_skipped() {
        let tools = Tools {
            mangohud: Some("/usr/bin/mangohud".into()),
            ..Tools::default()
        };
        let mh = MangoHudSpec {
            enabled: true,
            ..MangoHudSpec::default()
        };
        let base = ResolvedLaunchSpec::new("/g/game", "/g");
        let (spec, _) = apply(
            base,
            Some(&GamescopeSpec::default()),
            Some(&mh),
            true,
            &tools,
            "/s".into(),
        );
        assert_eq!(spec.program, "/usr/bin/mangohud");
        assert_eq!(spec.args, ["/g/game"]);
    }
}
