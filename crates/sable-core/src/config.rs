//! Layered launch configuration.
//!
//! Configuration is stored as sparse [`ConfigPatch`] layers (defaults, global,
//! runner, game, launch target). [`resolve_config`] folds them into a
//! [`ResolvedConfig`] where every value remembers which layer supplied it.

use std::collections::BTreeMap;

use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};

use crate::game::string_enum;

/// Operation applied to one environment variable by a configuration layer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EnvOp {
    Set { value: String },
    Unset,
    PrependPath { separator: char, value: String },
    AppendPath { separator: char, value: String },
}

impl EnvOp {
    pub fn set(value: impl Into<String>) -> Self {
        Self::Set {
            value: value.into(),
        }
    }
}

/// Layer that supplied a resolved value, ordered from lowest to highest precedence.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    Default,
    Global,
    Runner,
    Game,
    LaunchTarget,
}

impl ConfigSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Global => "From global settings",
            Self::Runner => "From runner",
            Self::Game => "Overridden",
            Self::LaunchTarget => "From launch target",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Sourced<T> {
    pub value: T,
    pub source: ConfigSource,
}

impl<T: Default> Default for Sourced<T> {
    fn default() -> Self {
        Self {
            value: T::default(),
            source: ConfigSource::Default,
        }
    }
}

fn sourced<T>(value: T, source: ConfigSource) -> Sourced<T> {
    Sourced { value, source }
}

string_enum!(WineArch { Win64 => "win64", Win32 => "win32" });

/// Wine DLL override load order, as written to `WINEDLLOVERRIDES`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum DllOverrideMode {
    Native,
    Builtin,
    NativeBuiltin,
    BuiltinNative,
    Disabled,
}

impl DllOverrideMode {
    pub fn wine_value(self) -> &'static str {
        match self {
            Self::Native => "n",
            Self::Builtin => "b",
            Self::NativeBuiltin => "n,b",
            Self::BuiltinNative => "b,n",
            Self::Disabled => "",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Upscaler {
    Fsr,
    Nis,
    Linear,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    #[default]
    Fullscreen,
    Borderless,
    Windowed,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct GamescopeSpec {
    pub output_width: Option<u32>,
    pub output_height: Option<u32>,
    pub internal_width: Option<u32>,
    pub internal_height: Option<u32>,
    pub refresh_rate: Option<u32>,
    pub upscaler: Option<Upscaler>,
    pub hdr: bool,
    pub window_mode: WindowMode,
    pub grab_cursor: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MangoHudSpec {
    pub enabled: bool,
    pub preset: Option<u8>,
    pub metrics: Vec<String>,
    pub fps_limit: Option<u32>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SandboxSpec {
    pub enabled: bool,
    pub isolate_network: bool,
    #[serde(default = "default_true")]
    pub isolate_home: bool,
    pub read_only_game_dir: bool,
    #[serde(default = "default_true")]
    pub allow_controllers: bool,
    /// Block host X11 (`/tmp/.X11-unix` and `XAUTHORITY`) to prevent keylogging and input-injection escapes.
    /// Requires a Wayland session (native Wayland Wine/Proton or nested `gamescope`).
    #[serde(default)]
    pub block_x11: bool,
    /// Run Windows setup installers (`setup.exe`, `.msi`, `wineboot`, `winetricks`) inside the sandbox.
    #[serde(default)]
    pub sandbox_installers: bool,
    #[serde(default)]
    pub extra_ro_binds: Vec<Utf8PathBuf>,
    #[serde(default)]
    pub extra_rw_binds: Vec<Utf8PathBuf>,
    /// Additional host environment variable names to forward through `--clearenv`.
    #[serde(default)]
    pub pass_env: Vec<String>,
}

impl Default for SandboxSpec {
    fn default() -> Self {
        Self {
            enabled: false,
            isolate_network: false,
            isolate_home: true,
            read_only_game_dir: false,
            allow_controllers: true,
            block_x11: false,
            sandbox_installers: false,
            extra_ro_binds: Vec::new(),
            extra_rw_binds: Vec::new(),
            pass_env: Vec::new(),
        }
    }
}

/// Partial update to a [`SandboxSpec`]; only `Some` fields are applied.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SandboxPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolate_network: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolate_home: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only_game_dir: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_controllers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_x11: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox_installers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_ro_binds: Option<Vec<Utf8PathBuf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_rw_binds: Option<Vec<Utf8PathBuf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass_env: Option<Vec<String>>,
}

impl SandboxPatch {
    /// Patch that enables the full Lockout profile (preserving custom read-only binds
    /// while clearing any extra writable host bind mounts).
    pub fn lockout() -> Self {
        Self {
            enabled: Some(true),
            isolate_network: Some(true),
            isolate_home: Some(true),
            read_only_game_dir: Some(true),
            allow_controllers: Some(true),
            block_x11: Some(true),
            sandbox_installers: Some(true),
            extra_ro_binds: None,
            extra_rw_binds: Some(Vec::new()),
            pass_env: None,
        }
    }
}

impl SandboxSpec {
    /// Hardened Lockout preset for untrusted offline games and installers.
    pub fn lockout() -> Self {
        Self {
            enabled: true,
            isolate_network: true,
            isolate_home: true,
            read_only_game_dir: true,
            allow_controllers: true,
            block_x11: true,
            sandbox_installers: true,
            extra_ro_binds: Vec::new(),
            extra_rw_binds: Vec::new(),
            pass_env: Vec::new(),
        }
    }

    /// Whether core Lockout isolation rules are active (without extra writable host binds).
    pub fn is_lockout(&self) -> bool {
        self.enabled
            && self.isolate_network
            && self.isolate_home
            && self.read_only_game_dir
            && self.sandbox_installers
            && self.extra_rw_binds.is_empty()
    }

    pub fn apply_patch(&mut self, patch: &SandboxPatch) {
        if let Some(v) = patch.enabled {
            self.enabled = v;
        }
        if let Some(v) = patch.isolate_network {
            self.isolate_network = v;
        }
        if let Some(v) = patch.isolate_home {
            self.isolate_home = v;
        }
        if let Some(v) = patch.read_only_game_dir {
            self.read_only_game_dir = v;
        }
        if let Some(v) = patch.allow_controllers {
            self.allow_controllers = v;
        }
        if let Some(v) = patch.block_x11 {
            self.block_x11 = v;
        }
        if let Some(v) = patch.sandbox_installers {
            self.sandbox_installers = v;
        }
        if let Some(v) = &patch.extra_ro_binds {
            self.extra_ro_binds = v.clone();
        }
        if let Some(v) = &patch.extra_rw_binds {
            self.extra_rw_binds = v.clone();
        }
        if let Some(v) = &patch.pass_env {
            self.pass_env = v.clone();
        }
    }
}

/// Physical GPU selected for a launch, matched against Vulkan device properties.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GpuSelector {
    pub vendor_id: u32,
    pub device_id: u32,
    #[serde(default)]
    pub pci_bus: Option<String>,
    #[serde(default)]
    pub device_uuid: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

string_enum!(PowerProfile {
    PowerSaver => "power-saver",
    Balanced => "balanced",
    Performance => "performance",
});

/// External command run before launch or after exit. Arguments are passed as-is, never shell-split.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HookCommand {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub working_dir: Option<Utf8PathBuf>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Effective value of one environment variable after all layers are applied.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResolvedEnv {
    Set {
        value: String,
    },
    /// The variable is removed from the inherited host environment.
    Unset,
    /// Components are joined around the inherited host value at launch time.
    Extend {
        separator: char,
        prepend: Vec<String>,
        append: Vec<String>,
    },
}

impl ResolvedEnv {
    /// Final value given the variable's value in the inherited environment.
    pub fn apply(&self, inherited: Option<&str>) -> Option<String> {
        match self {
            Self::Set { value } => Some(value.clone()),
            Self::Unset => None,
            Self::Extend {
                separator,
                prepend,
                append,
            } => {
                let base = inherited
                    .map(|v| split_path(v, *separator))
                    .unwrap_or_default();
                let all = prepend
                    .iter()
                    .cloned()
                    .chain(base)
                    .chain(append.iter().cloned());
                Some(join_path(all, *separator))
            }
        }
    }

    fn extend(self, op: &EnvOp) -> Self {
        match op {
            EnvOp::Set { value } => Self::Set {
                value: value.clone(),
            },
            EnvOp::Unset => Self::Unset,
            EnvOp::PrependPath { separator, value } | EnvOp::AppendPath { separator, value } => {
                let pre = matches!(op, EnvOp::PrependPath { .. });
                let add = split_path(value, *separator);
                match self {
                    Self::Set { value: base } => {
                        let base = split_path(&base, *separator);
                        let it = if pre {
                            add.into_iter().chain(base)
                        } else {
                            base.into_iter().chain(add)
                        };
                        Self::Set {
                            value: join_path(it, *separator),
                        }
                    }
                    Self::Unset => Self::Set {
                        value: join_path(add, *separator),
                    },
                    Self::Extend {
                        prepend, append, ..
                    } => {
                        let (prepend, append) = if pre {
                            (dedup(add.into_iter().chain(prepend)), append)
                        } else {
                            (prepend, dedup(append.into_iter().chain(add)))
                        };
                        Self::Extend {
                            separator: *separator,
                            prepend,
                            append,
                        }
                    }
                }
            }
        }
    }
}

fn split_path(value: &str, sep: char) -> Vec<String> {
    dedup(
        value
            .split(sep)
            .filter(|p| !p.is_empty())
            .map(str::to_string),
    )
}

fn dedup(parts: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for p in parts {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn join_path(parts: impl IntoIterator<Item = String>, sep: char) -> String {
    dedup(parts).join(&sep.to_string())
}

fn apply_map<V: Clone>(
    dst: &mut BTreeMap<String, Sourced<V>>,
    src: &BTreeMap<String, Option<V>>,
    source: ConfigSource,
) {
    for (k, v) in src {
        if let Some(v) = v {
            dst.insert(k.clone(), sourced(v.clone(), source));
        } else {
            dst.remove(k);
        }
    }
}

macro_rules! config_fields {
    ($($(#[$meta:meta])* $name:ident: $ty:ty,)*) => {
        /// Sparse configuration layer. `None` means "inherit from the layer below".
        #[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
        #[serde(default, deny_unknown_fields)]
        pub struct ConfigPatch {
            $($(#[$meta])* #[serde(skip_serializing_if = "Option::is_none")] pub $name: Option<$ty>,)*
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            pub env: BTreeMap<String, EnvOp>,
            /// `None` removes an override inherited from a lower layer.
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            pub dll_overrides: BTreeMap<String, Option<DllOverrideMode>>,
            /// Runner-specific options declared by runner manifests. `None` removes an inherited value.
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            pub runner_options: BTreeMap<String, Option<serde_json::Value>>,
        }

        /// Fully resolved configuration where each value records the layer that supplied it.
        #[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
        #[serde(default)]
        pub struct ResolvedConfig {
            $(pub $name: Sourced<Option<$ty>>,)*
            pub env: BTreeMap<String, Sourced<ResolvedEnv>>,
            pub dll_overrides: BTreeMap<String, Sourced<DllOverrideMode>>,
            pub runner_options: BTreeMap<String, Sourced<serde_json::Value>>,
        }

        impl ConfigPatch {
            pub fn is_empty(&self) -> bool {
                true $(&& self.$name.is_none())*
                    && self.env.is_empty()
                    && self.dll_overrides.is_empty()
                    && self.runner_options.is_empty()
            }

            /// Resets one setting so it is inherited again. Accepts a scalar field name,
            /// `env.<KEY>`, `dll_overrides.<DLL>` or `runner_options.<KEY>`.
            pub fn clear(&mut self, field: &str) -> bool {
                match field.split_once('.') {
                    Some(("env", k)) => self.env.remove(k).is_some(),
                    Some(("dll_overrides", k)) => self.dll_overrides.remove(k).is_some(),
                    Some(("runner_options", k)) => self.runner_options.remove(k).is_some(),
                    _ => match field {
                        $(stringify!($name) => self.$name.take().is_some(),)*
                        _ => false,
                    },
                }
            }

            /// Copies every `Some` scalar field and map entry from `other` into `self`.
            pub fn merge_from(&mut self, other: &Self) {
                $(if let Some(v) = &other.$name {
                    self.$name = Some(v.clone());
                })*
                for (k, v) in &other.env {
                    self.env.insert(k.clone(), v.clone());
                }
                for (k, v) in &other.dll_overrides {
                    self.dll_overrides.insert(k.clone(), *v);
                }
                for (k, v) in &other.runner_options {
                    self.runner_options.insert(k.clone(), v.clone());
                }
            }
        }

        fn resolve_layers<'a>(layers: impl IntoIterator<Item = (ConfigSource, &'a ConfigPatch)>) -> ResolvedConfig {
            let mut r = ResolvedConfig {
                $($name: sourced(None, ConfigSource::Default),)*
                env: BTreeMap::new(),
                dll_overrides: BTreeMap::new(),
                runner_options: BTreeMap::new(),
            };
            for (src, patch) in layers {
                $(if let Some(v) = &patch.$name { r.$name = sourced(Some(v.clone()), src); })*
                for (k, op) in &patch.env {
                    let prev = r.env.remove(k).map(|s| s.value).unwrap_or(ResolvedEnv::Extend {
                        separator: ':', prepend: Vec::new(), append: Vec::new(),
                    });
                    r.env.insert(k.clone(), sourced(prev.extend(op), src));
                }
                apply_map(&mut r.dll_overrides, &patch.dll_overrides, src);
                apply_map(&mut r.runner_options, &patch.runner_options, src);
            }
            r
        }
    };
}

config_fields! {
    runtime_id: String,
    prefix_path: Utf8PathBuf,
    wine_arch: WineArch,
    wine_wayland: bool,
    hdr: bool,
    esync: bool,
    fsync: bool,
    ntsync: bool,
    gamescope: GamescopeSpec,
    mangohud: MangoHudSpec,
    gamemode: bool,
    sandbox: SandboxSpec,
    gpu_preference: GpuSelector,
    power_profile: PowerProfile,
    inhibit_sleep: bool,
    sandbox_home: Utf8PathBuf,
    locale_override: String,
    pre_launch_cmd: HookCommand,
    post_exit_cmd: HookCommand,
    include_process_names: Vec<String>,
    exclude_process_names: Vec<String>,
    graceful_drain_ms: u64,
    /// Save directories or files captured in snapshots. `$GAMEDIR`, `$PREFIX` and `$HOME` expand.
    save_paths: Vec<String>,
}

impl ConfigPatch {
    /// Built-in defaults used as the lowest layer.
    pub fn builtin_defaults() -> Self {
        Self {
            wine_arch: Some(WineArch::Win64),
            wine_wayland: Some(false),
            hdr: Some(false),
            esync: Some(true),
            fsync: Some(true),
            ntsync: Some(false),
            gamemode: Some(false),
            inhibit_sleep: Some(true),
            graceful_drain_ms: Some(5000),
            ..Self::default()
        }
    }
}

/// Folds configuration layers in precedence order `Default < Global < Runner < Game < LaunchTarget`.
pub fn resolve_config(
    defaults: &ConfigPatch,
    global: Option<&ConfigPatch>,
    runner: Option<&ConfigPatch>,
    game: Option<&ConfigPatch>,
    target: Option<&ConfigPatch>,
) -> ResolvedConfig {
    let slots = [
        (ConfigSource::Default, Some(defaults)),
        (ConfigSource::Global, global),
        (ConfigSource::Runner, runner),
        (ConfigSource::Game, game),
        (ConfigSource::LaunchTarget, target),
    ];
    resolve_layers(slots.into_iter().filter_map(|(s, p)| p.map(|p| (s, p))))
}

impl ResolvedConfig {
    /// `WINEDLLOVERRIDES` value for the resolved overrides, or `None` when there are none.
    pub fn wine_dll_overrides(&self) -> Option<String> {
        (!self.dll_overrides.is_empty()).then(|| {
            self.dll_overrides
                .iter()
                .map(|(dll, m)| format!("{dll}={}", m.value.wine_value()))
                .collect::<Vec<_>>()
                .join(";")
        })
    }

    pub fn graceful_drain_ms(&self) -> u64 {
        self.graceful_drain_ms.value.unwrap_or(5000)
    }

    /// Resolved environment applied over an inherited environment lookup.
    pub fn apply_env<'a>(
        &self,
        inherited: impl Fn(&str) -> Option<&'a str>,
    ) -> BTreeMap<String, Option<String>> {
        self.env
            .iter()
            .map(|(k, op)| (k.clone(), op.value.apply(inherited(k))))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::ConfigSource::*;
    use super::*;

    fn patch(f: impl FnOnce(&mut ConfigPatch)) -> ConfigPatch {
        let mut p = ConfigPatch::default();
        f(&mut p);
        p
    }

    fn env_p(k: &str, op: EnvOp) -> ConfigPatch {
        patch(|p| _ = p.env.insert(k.into(), op))
    }

    fn pre(v: &str) -> EnvOp {
        EnvOp::PrependPath {
            separator: ':',
            value: v.into(),
        }
    }

    fn app(v: &str) -> EnvOp {
        EnvOp::AppendPath {
            separator: ':',
            value: v.into(),
        }
    }

    fn res(
        g: Option<&ConfigPatch>,
        r: Option<&ConfigPatch>,
        gm: Option<&ConfigPatch>,
        t: Option<&ConfigPatch>,
    ) -> ResolvedConfig {
        resolve_config(&ConfigPatch::default(), g, r, gm, t)
    }

    #[test]
    fn higher_layers_win_and_record_provenance() {
        let g = patch(|p| {
            p.esync = Some(false);
            p.runtime_id = Some("ge-proton:GE-Proton10-1".into());
        });
        let rn = patch(|p| p.runtime_id = Some("ge-proton:GE-Proton10-34".into()));
        let gm = patch(|p| p.fsync = Some(false));
        let defs = ConfigPatch::builtin_defaults();
        let r = resolve_config(&defs, Some(&g), Some(&rn), Some(&gm), None);
        assert_eq!((r.esync.value, r.esync.source), (Some(false), Global));
        assert_eq!(
            (r.runtime_id.value.as_deref(), r.runtime_id.source),
            (Some("ge-proton:GE-Proton10-34"), Runner)
        );
        assert_eq!((r.fsync.value, r.fsync.source), (Some(false), Game));
        assert_eq!(
            (r.graceful_drain_ms.value, r.graceful_drain_ms.source),
            (Some(5000), Default)
        );
        assert_eq!(r.locale_override.value, None);
    }

    #[test]
    fn launch_target_layer_has_highest_precedence() {
        let gm = patch(|p| p.hdr = Some(false));
        let t = patch(|p| p.hdr = Some(true));
        let r = res(None, None, Some(&gm), Some(&t));
        assert_eq!((r.hdr.value, r.hdr.source), (Some(true), LaunchTarget));
    }

    #[test]
    fn unset_removes_lower_layer_value() {
        let g = env_p("DXVK_HUD", EnvOp::set("fps"));
        let gm = env_p("DXVK_HUD", EnvOp::Unset);
        let e = &res(Some(&g), None, Some(&gm), None).env["DXVK_HUD"];
        assert_eq!((&e.value, e.source), (&ResolvedEnv::Unset, Game));
        assert_eq!(e.value.apply(Some("devinfo")), None);
    }

    #[test]
    fn prepend_path_orders_layers_without_empty_components() {
        let g = env_p("PATH", pre("/opt/global/bin:"));
        let rn = env_p("PATH", pre(":/opt/runner/bin"));
        let gm = env_p("PATH", app("/opt/game/bin::/opt/global/bin"));
        let v = &res(Some(&g), Some(&rn), Some(&gm), None).env["PATH"].value;
        let with_host = v.apply(Some("/usr/bin::/bin:")).unwrap();
        assert_eq!(
            with_host,
            "/opt/runner/bin:/opt/global/bin:/usr/bin:/bin:/opt/game/bin"
        );
        assert_eq!(
            v.apply(None).unwrap(),
            "/opt/runner/bin:/opt/global/bin:/opt/game/bin"
        );
    }

    #[test]
    fn prepend_after_set_folds_into_a_fixed_value() {
        let g = env_p("LD_LIBRARY_PATH", EnvOp::set("/a:/b"));
        let gm = env_p("LD_LIBRARY_PATH", pre("/c"));
        let v = &res(Some(&g), None, Some(&gm), None).env["LD_LIBRARY_PATH"].value;
        assert_eq!(
            *v,
            ResolvedEnv::Set {
                value: "/c:/a:/b".into()
            }
        );
        assert_eq!(v.apply(Some("/host")).unwrap(), "/c:/a:/b");
    }

    #[test]
    fn prepend_after_unset_ignores_host_value() {
        let g = env_p("PATH", EnvOp::Unset);
        let gm = env_p("PATH", pre("/only"));
        let v = &res(Some(&g), None, Some(&gm), None).env["PATH"].value;
        assert_eq!(v.apply(Some("/usr/bin")).unwrap(), "/only");
    }

    #[test]
    fn dll_override_none_removes_inherited_entry() {
        let rn = patch(|p| {
            p.dll_overrides
                .insert("d3d11".into(), Some(DllOverrideMode::Native));
            p.dll_overrides
                .insert("dxgi".into(), Some(DllOverrideMode::NativeBuiltin));
        });
        let gm = patch(|p| _ = p.dll_overrides.insert("d3d11".into(), None));
        let r = res(None, Some(&rn), Some(&gm), None);
        assert!(!r.dll_overrides.contains_key("d3d11"));
        assert_eq!(r.wine_dll_overrides().as_deref(), Some("dxgi=n,b"));
    }

    #[test]
    fn clear_resets_field_to_inherited() {
        let mut gm = env_p("A", EnvOp::set("1"));
        gm.gamemode = Some(true);
        assert!(gm.clear("gamemode") && !gm.clear("gamemode"));
        assert!(gm.clear("env.A") && gm.is_empty() && !gm.clear("no_such_field"));
    }

    #[test]
    fn patch_json_is_sparse_and_rejects_unknown_fields() {
        let p = patch(|p| p.fsync = Some(false));
        assert_eq!(serde_json::to_string(&p).unwrap(), r#"{"fsync":false}"#);
        assert!(serde_json::from_str::<ConfigPatch>(r#"{"fsnyc":false}"#).is_err());
    }

    #[test]
    fn sandbox_lockout_preset_and_backwards_compatible_serde() {
        let old: SandboxSpec =
            serde_json::from_str(r#"{"enabled":true,"isolate_network":true}"#).unwrap();
        assert!(old.enabled);
        assert!(old.isolate_home);
        assert!(old.isolate_network);
        assert!(old.allow_controllers);
        assert!(!old.block_x11);
        assert!(!old.sandbox_installers);
        assert!(!old.is_lockout());

        let mut custom = SandboxSpec {
            extra_ro_binds: vec!["/mods".into()],
            extra_rw_binds: vec!["/host-rw".into()],
            ..SandboxSpec::default()
        };
        custom.apply_patch(&SandboxPatch::lockout());
        assert!(custom.is_lockout());
        assert_eq!(custom.extra_ro_binds, vec![Utf8PathBuf::from("/mods")]);
        assert!(custom.extra_rw_binds.is_empty());

        // Adding an extra writable bind invalidates the Lockout badge.
        custom.extra_rw_binds.push("/host-rw".into());
        assert!(!custom.is_lockout());
        custom.extra_rw_binds.clear();
        // X11-allowed Lockout still counts as Lockout active.
        custom.block_x11 = false;
        assert!(custom.is_lockout());
        assert!(SandboxSpec::lockout().is_lockout());
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn layer_strategy() -> impl Strategy<Value = Option<ConfigPatch>> {
            use proptest::option::of;
            let strat = (of(any::<bool>()), of(0u64..100_000), of("[a-z]{1,8}"));
            of(
                strat.prop_map(|(esync, graceful_drain_ms, locale_override)| ConfigPatch {
                    esync,
                    graceful_drain_ms,
                    locale_override,
                    ..ConfigPatch::default()
                }),
            )
        }

        fn path_op() -> impl Strategy<Value = EnvOp> {
            let parts = proptest::collection::vec("(/[a-z]{1,4}){1,2}", 0..4);
            prop_oneof![
                parts.clone().prop_map(|p| pre(&p.join(":"))),
                parts.clone().prop_map(|p| app(&p.join("::"))),
                parts.prop_map(|p| EnvOp::set(p.join(":"))),
                Just(EnvOp::Unset),
            ]
        }

        proptest! {
            #[test]
            fn topmost_defined_layer_wins(layers in proptest::collection::vec(layer_strategy(), 4)) {
                let d = ConfigPatch::builtin_defaults();
                let r = resolve_config(&d, layers[0].as_ref(), layers[1].as_ref(), layers[2].as_ref(), layers[3].as_ref());
                let (mut exp_e, mut exp_l) = ((d.esync, Default), (None, Default));
                for (l, s) in layers.iter().zip([Global, Runner, Game, LaunchTarget]) {
                    if let Some(v) = l.as_ref().and_then(|x| x.esync) { exp_e = (Some(v), s); }
                    if let Some(v) = l.as_ref().and_then(|x| x.locale_override.clone()) { exp_l = (Some(v), s); }
                }
                prop_assert_eq!((r.esync.value, r.esync.source), exp_e);
                prop_assert_eq!((r.locale_override.value, r.locale_override.source), exp_l);
            }

            #[test]
            fn path_values_never_contain_empty_components(
                ops in proptest::collection::vec(path_op(), 1..5),
                host in proptest::option::of("(:?/[a-z]{1,3}:?){0,3}"),
            ) {
                // A Set in the top layer is the final value exactly as written, repeats included.
                let verbatim = matches!(ops.last(), Some(EnvOp::Set { .. }));
                let ps: Vec<_> = ops.into_iter().map(|op| env_p("PATH", op)).collect();
                let r = res(ps.first(), ps.get(1), ps.get(2), ps.get(3));
                if let Some(val) = r.env["PATH"].value.apply(host.as_deref()) {
                    prop_assert!(!val.starts_with(':') && !val.ends_with(':') && !val.contains("::"));
                    if !verbatim {
                        let parts: Vec<&str> = val.split(':').filter(|p| !p.is_empty()).collect();
                        let mut uniq = parts.clone();
                        uniq.sort_unstable();
                        uniq.dedup();
                        prop_assert_eq!(parts.len(), uniq.len());
                    }
                }
            }
        }
    }
}
