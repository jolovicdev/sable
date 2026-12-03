//! Bubblewrap (`bwrap`) sandboxing for game launches.

use std::collections::BTreeMap;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};

use camino::{Utf8Component, Utf8Path, Utf8PathBuf};
use sable_core::ResolvedLaunchSpec;
use sable_core::config::{ConfigSource, SandboxSpec};
use sable_core::{RunnerKind, SableError};

/// Effective sandboxing mode selected for a launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SandboxMode {
    Disabled,
    Bwrap,
    HomeOnly,
    Bypass,
}

/// Host paths and environment needed to construct bubblewrap bind mounts.
pub struct SandboxMountContext<'a> {
    pub host_home: &'a Utf8Path,
    pub sandbox_home: Option<&'a Utf8Path>,
    pub host_env: &'a BTreeMap<String, String>,
    pub install_dir: Option<&'a Utf8Path>,
    pub working_dir: &'a Utf8Path,
    pub executable: &'a Utf8Path,
    pub prefix: Option<&'a Utf8Path>,
    pub runtime_dir: Option<&'a Utf8Path>,
    pub umu_folders: Option<&'a Utf8Path>,
    pub save_paths: &'a [String],
    pub mangohud_conf: Option<&'a Utf8Path>,
    pub ntsync: bool,
    pub allow_audio: bool,
    pub reaper: Option<&'a Utf8Path>,
}

/// Default isolated home directory for a game slug.
pub fn default_sandbox_home(data_dir: &Utf8Path, slug: &str) -> Utf8PathBuf {
    data_dir.join("sandboxes").join(slug)
}

fn true_binary() -> &'static str {
    if Utf8Path::new("/bin/true").exists() {
        "/bin/true"
    } else {
        "/usr/bin/true"
    }
}

fn summarize_bwrap_failure(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let summary: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if summary.is_empty() {
        format!("bwrap exited with {}", output.status)
    } else {
        summary.join("; ")
    }
}

/// Verifies that `bwrap` can create user namespaces and mount a minimal root.
pub fn probe_bwrap(bin: &Utf8Path) -> Result<(), String> {
    let true_bin = true_binary();
    let output = std::process::Command::new(bin.as_str())
        .args([
            "--die-with-parent",
            "--new-session",
            "--unshare-pid",
            "--unshare-uts",
            "--unshare-net",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/run",
            "--dir",
            "/run/sable-probe",
            "--chmod",
            "0700",
            "/run/sable-probe",
            "--",
            true_bin,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot execute {bin}: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(summarize_bwrap_failure(&output))
}

/// Verifies that nested Bubblewrap user+PID namespaces work (required for sandboxing
/// Proton `umu-run` / `pressure-vessel` inside an outer Sable sandbox).
pub fn probe_nested_bwrap(bin: &Utf8Path) -> Result<(), String> {
    let true_bin = true_binary();
    let output = std::process::Command::new(bin.as_str())
        .args([
            "--die-with-parent",
            "--new-session",
            "--unshare-pid",
            "--unshare-uts",
            "--unshare-net",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--tmpfs",
            "/run",
            "--",
            bin.as_str(),
            "--unshare-user",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--",
            true_bin,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("cannot execute {bin}: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(summarize_bwrap_failure(&output))
}

/// Probes whether `bwrap` supports `--clearenv` (bubblewrap >= 0.5.0).
///
/// Results are cached per binary path. If the binary does not exist on disk (e.g. a
/// synthetic path in unit tests), assumes modern bubblewrap (`true`).
pub fn probe_bwrap_clearenv(bin: &Utf8Path) -> bool {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<BTreeMap<Utf8PathBuf, bool>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Ok(map) = cache.lock()
        && let Some(&cached) = map.get(bin)
    {
        return cached;
    }
    let supported = if !bin.is_file() {
        true
    } else {
        std::process::Command::new(bin.as_str())
            .arg("--help")
            .stdin(std::process::Stdio::null())
            .output()
            .map(|out| {
                String::from_utf8_lossy(&out.stdout).contains("--clearenv")
                    || String::from_utf8_lossy(&out.stderr).contains("--clearenv")
            })
            .unwrap_or(true)
    };
    if let Ok(mut map) = cache.lock() {
        map.insert(bin.to_path_buf(), supported);
    }
    supported
}

/// Checks whether a runner can be wrapped with bubblewrap and selects the sandbox mode.
pub fn check_compatibility(
    runner: &RunnerKind,
    program: &str,
    spec: &SandboxSpec,
    source: ConfigSource,
) -> Result<SandboxMode, SableError> {
    check_compatibility_with_nested(runner, program, spec, source, true)
}

/// Checks bubblewrap compatibility taking host nested-userns support into account.
pub fn check_compatibility_with_nested(
    runner: &RunnerKind,
    program: &str,
    spec: &SandboxSpec,
    source: ConfigSource,
    nested_bwrap_ok: bool,
) -> Result<SandboxMode, SableError> {
    if !spec.enabled {
        return Ok(SandboxMode::Disabled);
    }
    let is_flatpak = program == "flatpak" || Utf8Path::new(program).file_name() == Some("flatpak");
    let _ = nested_bwrap_ok;
    match runner {
        RunnerKind::LinuxNative | RunnerKind::Wine | RunnerKind::ProtonUmu => {
            Ok(SandboxMode::Bwrap)
        }
        RunnerKind::Emulator(_) if !is_flatpak => Ok(SandboxMode::Bwrap),
        RunnerKind::Steam => {
            if source >= ConfigSource::Game {
                return Err(SableError::Unsupported {
                    message: "bubblewrap sandboxing is not supported for Steam games because Steam delegates launches to the host Steam client".into(),
                });
            }
            tracing::warn!(
                runner = %runner,
                "bubblewrap cannot wrap Steam client launches; bypassing inherited sandbox"
            );
            Ok(SandboxMode::Bypass)
        }
        RunnerKind::Flatpak | RunnerKind::Emulator(_) => {
            if source >= ConfigSource::Game {
                return Err(SableError::Unsupported {
                    message: "bubblewrap sandboxing is not supported for Flatpak runners because Flatpak already uses its own bubblewrap namespace".into(),
                });
            }
            tracing::warn!(
                runner = %runner,
                "bubblewrap cannot wrap Flatpak's internal bubblewrap sandbox; bypassing inherited sandbox"
            );
            Ok(SandboxMode::Bypass)
        }
    }
}

fn host_env_lookup<'a>(host_env: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    host_env
        .get(key)
        .map(String::as_str)
        .filter(|v| !v.is_empty())
}

fn is_unix_socket(path: &Utf8Path) -> bool {
    std::fs::metadata(path.as_std_path()).is_ok_and(|m| m.file_type().is_socket())
}

fn is_regular_file(path: &Utf8Path) -> bool {
    std::fs::metadata(path.as_std_path()).is_ok_and(|m| m.file_type().is_file())
}

fn safe_runtime_path(xdg: &Utf8Path, raw: &str) -> Option<Utf8PathBuf> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let p = Utf8Path::new(raw);
    if p.is_absolute() {
        Some(normalize_path(p))
    } else if p
        .components()
        .all(|c| matches!(c, Utf8Component::Normal(_)))
    {
        Some(normalize_path(&xdg.join(p)))
    } else {
        None
    }
}

fn is_blocked_sandbox_env(key: &str, block_x11: bool, allow_audio: bool) -> bool {
    if matches!(
        key,
        "DBUS_SESSION_BUS_ADDRESS"
            | "DBUS_SYSTEM_BUS_ADDRESS"
            | "SSH_AUTH_SOCK"
            | "GPG_AGENT_INFO"
            | "SESSION_MANAGER"
            | "SYSTEMD_EXEC_PID"
    ) {
        return true;
    }
    if block_x11 && matches!(key, "DISPLAY" | "XAUTHORITY") {
        return true;
    }
    if !allow_audio
        && matches!(
            key,
            "PIPEWIRE_REMOTE"
                | "PULSE_SERVER"
                | "PULSE_COOKIE"
                | "ALSA_CONFIG_PATH"
                | "ALSA_PLUGIN_DIR"
        )
    {
        return true;
    }
    false
}

fn is_trusted_host_socket_env(key: &str) -> bool {
    matches!(
        key,
        "XDG_RUNTIME_DIR"
            | "WAYLAND_DISPLAY"
            | "PIPEWIRE_REMOTE"
            | "PULSE_SERVER"
            | "PULSE_COOKIE"
            | "XAUTHORITY"
    )
}

fn is_allowed_host_env(
    key: &str,
    block_x11: bool,
    allow_audio: bool,
    isolate_home: bool,
    is_lockout: bool,
    pass_env: &[String],
) -> bool {
    if is_blocked_sandbox_env(key, block_x11, allow_audio) || is_trusted_host_socket_env(key) {
        return false;
    }
    if isolate_home
        && matches!(
            key,
            "HOME" | "XDG_CONFIG_HOME" | "XDG_DATA_HOME" | "XDG_CACHE_HOME" | "XDG_STATE_HOME"
        )
    {
        return false;
    }
    if key == "TMPDIR" {
        return false;
    }
    if pass_env.iter().any(|allowed| allowed == key) {
        return true;
    }
    if key == "LD_LIBRARY_PATH" {
        return !is_lockout;
    }
    if matches!(
        key,
        "PATH"
            | "HOME"
            | "USER"
            | "LOGNAME"
            | "SHELL"
            | "TERM"
            | "COLORTERM"
            | "LANG"
            | "LANGUAGE"
            | "LC_ALL"
            | "LC_CTYPE"
            | "LC_NUMERIC"
            | "LC_TIME"
            | "LC_COLLATE"
            | "LC_MONETARY"
            | "LC_MESSAGES"
            | "LC_PAPER"
            | "LC_NAME"
            | "LC_ADDRESS"
            | "LC_TELEPHONE"
            | "LC_MEASUREMENT"
            | "LC_IDENTIFICATION"
            | "LOCALE_ARCHIVE"
            | "LOCPATH"
            | "TZ"
            | "XDG_RUNTIME_DIR"
            | "XDG_DATA_DIRS"
            | "XDG_CONFIG_DIRS"
            | "XDG_MENU_PREFIX"
            | "XDG_CURRENT_DESKTOP"
            | "XDG_SEAT"
            | "XDG_VTNR"
            | "XDG_CONFIG_HOME"
            | "XDG_DATA_HOME"
            | "XDG_CACHE_HOME"
            | "XDG_STATE_HOME"
            | "GDK_BACKEND"
            | "GTK_THEME"
            | "QT_QPA_PLATFORM"
            | "QT_STYLE_OVERRIDE"
            | "QT_PLUGIN_PATH"
            | "QML2_IMPORT_PATH"
            | "QT_WAYLAND_DISABLE_WINDOWDECORATION"
            | "ELECTRON_OZONE_PLATFORM_HINT"
            | "MOZ_ENABLE_WAYLAND"
            | "XCURSOR_THEME"
            | "XCURSOR_SIZE"
            | "XKB_DEFAULT_LAYOUT"
            | "XKB_DEFAULT_VARIANT"
            | "XKB_DEFAULT_OPTIONS"
            | "DISPLAY"
            | "ALSA_CONFIG_PATH"
            | "ALSA_PLUGIN_DIR"
            | "SPA_PLUGIN_DIR"
            | "PIPEWIRE_MODULE_DIR"
            | "FONTCONFIG_FILE"
            | "FONTCONFIG_PATH"
            | "GST_PLUGIN_SYSTEM_PATH_1_0"
            | "GST_PLUGIN_PATH"
            | "NIX_LD"
            | "NIX_LD_LIBRARY_PATH"
            | "STEAM_EXTRA_COMPAT_TOOLS_PATHS"
            | "DRI_PRIME"
            | "VDPAU_DRIVER"
            | "ENABLE_VKBASALT"
            | "OBS_VKCAPTURE"
    ) {
        return true;
    }
    const ALLOWED_PREFIXES: &[&str] = &[
        "VK_",
        "MESA_",
        "RADV_",
        "AMD_",
        "ANV_",
        "INTEL_",
        "NV_",
        "__NV_",
        "__GL_",
        "__GLX_",
        "__VK_",
        "__EGL_",
        "EGL_",
        "LIBGL_",
        "GBM_",
        "LIBVA_",
        "WLR_",
        "XDG_SESSION_",
        "PRESSURE_VESSEL_",
        "MANGOHUD",
        "DXVK_",
        "VKD3D_",
        "PROTON_",
        "WINE",
        "UMU_",
        "SDL_",
        "GAMEMODE",
    ];
    ALLOWED_PREFIXES.iter().any(|p| key.starts_with(p))
}

fn localized_user_dirs(host_home: &Utf8Path) -> Vec<Utf8PathBuf> {
    let config_file = host_home.join(".config/user-dirs.dirs");
    let Ok(contents) = std::fs::read_to_string(config_file.as_std_path()) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        if !matches!(
            key.trim(),
            "XDG_DOWNLOAD_DIR"
                | "XDG_DESKTOP_DIR"
                | "XDG_DOCUMENTS_DIR"
                | "XDG_PICTURES_DIR"
                | "XDG_VIDEOS_DIR"
                | "XDG_MUSIC_DIR"
                | "XDG_PUBLICSHARE_DIR"
                | "XDG_TEMPLATES_DIR"
        ) {
            continue;
        }
        let unquoted = val.trim().trim_matches('"');
        let expanded = if let Some(rest) = unquoted.strip_prefix("$HOME/") {
            host_home.join(rest)
        } else if unquoted == "$HOME" {
            host_home.to_path_buf()
        } else if unquoted.starts_with('/') {
            Utf8PathBuf::from(unquoted)
        } else {
            continue;
        };
        dirs.push(normalize_path(&expanded));
    }
    dirs
}

/// Returns true if `dir` is the user's home directory, an ancestor, a shared root (`/tmp`),
/// or a standard top-level user folder (`~/Downloads`, `~/Desktop`, `~/Documents`, etc.,
/// including localized folders configured in `~/.config/user-dirs.dirs`).
pub fn is_broad_user_dir(dir: &Utf8Path, host_home: &Utf8Path) -> bool {
    let norm_dir = normalize_path(dir);
    let norm_home = normalize_path(host_home);
    if norm_home.starts_with(&norm_dir) || is_virtual_or_tmp_root(&norm_dir) {
        return true;
    }
    if norm_dir.parent() == Some(norm_home.as_path())
        && let Some(name) = norm_dir.file_name()
        && matches!(
            name.to_ascii_lowercase().as_str(),
            "downloads"
                | "desktop"
                | "documents"
                | "pictures"
                | "videos"
                | "music"
                | "public"
                | "templates"
        )
    {
        return true;
    }
    localized_user_dirs(&norm_home)
        .iter()
        .any(|d| d == &norm_dir)
}

fn push_flag(args: &mut Vec<String>, flag: &str, val: impl Into<String>) {
    args.push(flag.into());
    args.push(val.into());
}

fn push_bind(args: &mut Vec<String>, flag: &str, src: impl Into<String>, dst: impl Into<String>) {
    args.push(flag.into());
    args.push(src.into());
    args.push(dst.into());
}

fn dev_entries_with_prefix(prefix: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/dev") else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let s = name.to_str()?;
            s.starts_with(prefix).then(|| format!("/dev/{s}"))
        })
        .collect();
    names.sort();
    names
}

fn kernel_long_bits() -> usize {
    static BITS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BITS.get_or_init(|| {
        let mut uts: libc::utsname = unsafe { std::mem::zeroed() };
        // SAFETY: passing a valid pointer to a zeroed libc::utsname struct.
        if unsafe { libc::uname(&mut uts) } == 0 {
            let machine =
                unsafe { std::ffi::CStr::from_ptr(uts.machine.as_ptr()) }.to_string_lossy();
            if machine.contains("64") {
                return 64;
            }
        }
        usize::BITS as usize
    })
}

fn parse_key_caps_with_bits(caps_hex: &str, default_bits: usize) -> (Vec<u64>, usize) {
    let raw: Vec<&str> = caps_hex.split_whitespace().collect();
    // Linux `input_print_bitmap` emits `%lx` words without zero-padding. Use the kernel's
    // `long` width (from `uname()`), overriding only when unambiguously 64-bit (>8 hex chars
    // in a word) or unambiguously 32-bit (>12 words, exceeding 64-bit `KEY_MAX = 0x2ff`).
    let word_bits = if raw.iter().any(|w| w.len() > 8) {
        64
    } else if raw.len() > 12 {
        32
    } else {
        default_bits
    };
    let words: Vec<u64> = raw
        .into_iter()
        .rev()
        .filter_map(|w| u64::from_str_radix(w, 16).ok())
        .collect();
    (words, word_bits)
}

fn key_caps_has_bit(words: &[u64], word_bits: usize, bit: usize) -> bool {
    let word = bit / word_bits;
    let off = bit % word_bits;
    words.get(word).is_some_and(|w| (w & (1u64 << off)) != 0)
}

/// Classifies a Linux sysfs `capabilities/key` hex bitmask as a gamepad/joystick using an
/// explicit kernel `long` bit width (`32` or `64`).
pub fn is_gamepad_key_caps_with_bits(caps_hex: &str, word_bits: usize) -> bool {
    let (words, bits) = parse_key_caps_with_bits(caps_hex, word_bits);
    if words.is_empty() {
        return false;
    }
    if (16..=25).all(|b| key_caps_has_bit(&words, bits, b)) {
        return false;
    }
    (0x120..=0x13f).any(|b| key_caps_has_bit(&words, bits, b))
}

/// Classifies a Linux sysfs `capabilities/key` hex bitmask as a gamepad/joystick.
///
/// Requires at least one `BTN_JOYSTICK..=BTN_THUMBR` (`0x120..=0x13f`) bit and rejects
/// devices exposing standard alphabetic keyboard keys (`KEY_Q..=KEY_P`, bits `16..=25`).
pub fn is_gamepad_key_caps(caps_hex: &str) -> bool {
    is_gamepad_key_caps_with_bits(caps_hex, kernel_long_bits())
}

fn is_pure_keyboard_key_caps(caps_hex: &str) -> bool {
    let (words, word_bits) = parse_key_caps_with_bits(caps_hex, kernel_long_bits());
    if words.is_empty() {
        return false;
    }
    (16..=25).all(|b| key_caps_has_bit(&words, word_bits, b))
        && !(0x120..=0x13f).any(|b| key_caps_has_bit(&words, word_bits, b))
}

/// Returns true if the current user has read permission on any host keyboard `/dev/input/event*`
/// device (e.g. membership in the `input` group). When `false`, the kernel already enforces
/// `EACCES` on keyboard nodes so binding `/dev/input` allows mid-session gamepad hotplugging
/// without exposing keyboards.
fn host_keyboards_readable() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/input") else {
        return true;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        if !s.starts_with("event") {
            continue;
        }
        let caps_path = entry.path().join("device/capabilities/key");
        let Ok(caps) = std::fs::read_to_string(caps_path) else {
            continue;
        };
        if !is_pure_keyboard_key_caps(&caps) {
            continue;
        }
        let Ok(cpath) = std::ffi::CString::new(format!("/dev/input/{s}")) else {
            continue;
        };
        // SAFETY: cpath is a valid NUL-terminated path string.
        if unsafe { libc::access(cpath.as_ptr(), libc::R_OK) } == 0 {
            return true;
        }
    }
    false
}

fn hid_descriptor_has_fido(desc: &[u8]) -> bool {
    let mut i = 0usize;
    while i < desc.len() {
        let b = desc[i];
        i += 1;
        if b == 0xFE {
            if i >= desc.len() {
                break;
            }
            let data_len = usize::from(desc[i]);
            i = i.saturating_add(2 + data_len);
            continue;
        }
        let size = match b & 0x03 {
            3 => 4,
            n => usize::from(n),
        };
        if i + size > desc.len() {
            break;
        }
        let mut val: u32 = 0;
        for (shift, &byte) in desc[i..i + size].iter().enumerate() {
            val |= u32::from(byte) << (shift * 8);
        }
        i += size;
        let item_type = (b >> 2) & 0x03;
        let tag = (b >> 4) & 0x0F;
        if (item_type, tag) == (1, 0) && val == 0xF1D0 {
            return true;
        }
        if (item_type, tag) == (2, 0) && size == 4 && (val >> 16) == 0xF1D0 {
            return true;
        }
    }
    false
}

/// Classifies a raw USB/Bluetooth HID report descriptor as a gamepad or joystick.
///
/// Accepts Generic Desktop (`0x01`) Joystick (`0x04`) or Gamepad (`0x05`) usages (both
/// short usages and 4-byte extended usages) and explicitly rejects mice (`0x02`),
/// keyboards (`0x06`), keypads (`0x07`), and FIDO/U2F security keys (`0xF1D0`).
pub fn is_gamepad_hid_descriptor(desc: &[u8]) -> bool {
    let mut i = 0usize;
    let mut usage_page: u32 = 0;
    let mut has_gamepad = false;
    let mut has_sensitive = false;
    while i < desc.len() {
        let b = desc[i];
        i += 1;
        if b == 0xFE {
            if i >= desc.len() {
                break;
            }
            let data_len = usize::from(desc[i]);
            i = i.saturating_add(2 + data_len);
            continue;
        }
        let size = match b & 0x03 {
            3 => 4,
            n => usize::from(n),
        };
        if i + size > desc.len() {
            break;
        }
        let mut val: u32 = 0;
        for (shift, &byte) in desc[i..i + size].iter().enumerate() {
            val |= u32::from(byte) << (shift * 8);
        }
        i += size;
        let item_type = (b >> 2) & 0x03;
        let tag = (b >> 4) & 0x0F;
        match (item_type, tag) {
            // Global Usage Page
            (1, 0) => {
                usage_page = val;
                if usage_page == 0xF1D0 {
                    has_sensitive = true;
                }
            }
            // Local Usage (supports both short usages and 4-byte extended page|usage values)
            (2, 0) => {
                let (page, usage) = if size == 4 {
                    (val >> 16, val & 0xFFFF)
                } else {
                    (usage_page, val)
                };
                if page == 0xF1D0 {
                    has_sensitive = true;
                } else if page == 0x01 {
                    if matches!(usage, 0x04 | 0x05) {
                        has_gamepad = true;
                    } else if matches!(usage, 0x02 | 0x06 | 0x07) {
                        has_sensitive = true;
                    }
                }
            }
            _ => {}
        }
    }
    has_gamepad && !has_sensitive
}

/// Returns true for known vendor-defined HID game controllers (such as Valve's Steam
/// Controller and Steam Deck, which expose vendor usage page `0xFF00` on `hidraw`) parsed
/// from sysfs `uevent` `HID_ID=BBBB:VVVVVVVV:PPPPPPPP` lines.
pub fn is_known_controller_hid_id(hid_id: &str) -> bool {
    let mut parts = hid_id.trim().split(':');
    let Some(_bus) = parts.next() else {
        return false;
    };
    let (Some(vid_hex), Some(pid_hex)) = (parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(vid), Ok(pid)) = (
        u32::from_str_radix(vid_hex, 16),
        u32::from_str_radix(pid_hex, 16),
    ) else {
        return false;
    };
    matches!(
        (vid, pid),
        // Valve Steam Controller (wired, dongle, BLE) and Steam Deck built-in controller
        (0x28DE, 0x1102 | 0x1142 | 0x1143 | 0x1205)
    )
}

fn gamepad_input_nodes() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    let mut nodes: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let s = name.to_str()?;
            if s.starts_with("js") {
                return Some(format!("/dev/input/{s}"));
            }
            if s.starts_with("event") {
                let caps_path = format!("/sys/class/input/{s}/device/capabilities/key");
                if let Ok(caps) = std::fs::read_to_string(&caps_path)
                    && is_gamepad_key_caps(&caps)
                {
                    return Some(format!("/dev/input/{s}"));
                }
            }
            None
        })
        .collect();
    nodes.sort();
    nodes
}

fn hidraw_is_gamepad(name: &str) -> bool {
    let desc_path = format!("/sys/class/hidraw/{name}/device/report_descriptor");
    let desc = std::fs::read(&desc_path).ok();
    if desc.as_deref().is_some_and(hid_descriptor_has_fido) {
        return false;
    }
    let uevent_path = format!("/sys/class/hidraw/{name}/device/uevent");
    if let Ok(uevent) = std::fs::read_to_string(&uevent_path)
        && uevent
            .lines()
            .filter_map(|l| l.strip_prefix("HID_ID="))
            .any(is_known_controller_hid_id)
    {
        return true;
    }
    if let Some(desc) = desc {
        return is_gamepad_hid_descriptor(&desc);
    }
    let input_dir = format!("/sys/class/hidraw/{name}/device/input");
    let Ok(entries) = std::fs::read_dir(&input_dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let caps_path = entry.path().join("capabilities/key");
        std::fs::read_to_string(caps_path)
            .ok()
            .is_some_and(|c| is_gamepad_key_caps(&c))
    })
}

fn gamepad_hidraw_nodes() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/dev") else {
        return Vec::new();
    };
    let mut nodes: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let s = name.to_str()?;
            (s.starts_with("hidraw") && hidraw_is_gamepad(s)).then(|| format!("/dev/{s}"))
        })
        .collect();
    nodes.sort();
    nodes
}

/// Resolves `.` and `..` components lexically without touching the filesystem.
pub fn normalize_path(path: &Utf8Path) -> Utf8PathBuf {
    let is_abs = path.is_absolute();
    let mut parts: Vec<&str> = Vec::new();
    for comp in path.components() {
        match comp {
            Utf8Component::RootDir | Utf8Component::CurDir => {}
            Utf8Component::ParentDir => {
                if matches!(parts.last(), Some(&"..")) || (parts.is_empty() && !is_abs) {
                    parts.push("..");
                } else {
                    parts.pop();
                }
            }
            Utf8Component::Normal(s) => parts.push(s),
            Utf8Component::Prefix(p) => parts.push(p.as_str()),
        }
    }
    let mut out = Utf8PathBuf::new();
    if is_abs {
        out.push("/");
    }
    for p in parts {
        out.push(p);
    }
    if out.as_str().is_empty() {
        Utf8PathBuf::from(".")
    } else {
        out
    }
}

fn is_system_mounted(path: &Utf8Path) -> bool {
    let norm = normalize_path(path);
    norm == Utf8Path::new("/")
        || ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/lib32"]
            .iter()
            .any(|root| norm.starts_with(root))
}

fn is_virtual_or_tmp_root(path: &Utf8Path) -> bool {
    let norm = normalize_path(path);
    matches!(
        norm.as_str(),
        "/" | "/tmp" | "/var/tmp" | "/run" | "/dev" | "/proc" | "/sys"
    )
}

fn validate_abs_path(label: &str, path: &Utf8Path) -> Result<Utf8PathBuf, SableError> {
    if path.as_str().is_empty() || !path.is_absolute() {
        return Err(SableError::invalid(format!(
            "{label} must be an absolute path: {path}"
        )));
    }
    Ok(normalize_path(path))
}

fn parse_x11_display_num(display: &str) -> Option<&str> {
    let rest = display.strip_prefix("unix:").unwrap_or(display);
    let after_colon = rest.strip_prefix(':')?;
    let num = after_colon.split_once('.').map_or(after_colon, |(n, _)| n);
    (!num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())).then_some(num)
}

fn is_safe_under_single_root(norm_path: &Utf8Path, root: &Utf8Path) -> bool {
    let norm_root = normalize_path(root);
    let Ok(rel) = norm_path.strip_prefix(&norm_root) else {
        return false;
    };
    let Ok(canon_root) = std::fs::canonicalize(norm_root.as_std_path()) else {
        return false;
    };
    let mut cur = norm_root.clone();
    let mut deepest_existing = norm_root;
    for comp in rel.components() {
        cur.push(comp);
        match std::fs::symlink_metadata(cur.as_std_path()) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return false;
                }
                deepest_existing = cur.clone();
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return false,
        }
    }
    let Ok(canon_ancestor) = std::fs::canonicalize(deepest_existing.as_std_path()) else {
        return false;
    };
    canon_ancestor.starts_with(&canon_root)
}

/// Checks that `path` resolves strictly inside one of `roots` with no symlinks along or below the root.
pub fn is_safe_under_roots(path: &Utf8Path, roots: &[&Utf8Path]) -> bool {
    let norm_path = normalize_path(path);
    roots
        .iter()
        .any(|root| is_safe_under_single_root(&norm_path, root))
}

fn ensure_private_dir(path: &Utf8Path, uid: u32) -> Result<(), SableError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_dir() || meta.uid() != uid {
                return Err(SableError::Io {
                    message: format!("{path} is not a directory owned by uid {uid}"),
                });
            }
            if meta.mode() & 0o777 != 0o700 {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)?;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn expand_save_template(
    template: &str,
    install_dir: Option<&Utf8Path>,
    prefix: Option<&Utf8Path>,
    home: &Utf8Path,
) -> Option<Utf8PathBuf> {
    let mut out = template.replace("$HOME", home.as_str());
    if out.contains("$GAMEDIR") {
        out = out.replace("$GAMEDIR", install_dir?.as_str());
    }
    if out.contains("$PREFIX") {
        out = out.replace("$PREFIX", prefix?.as_str());
    }
    let path = Utf8PathBuf::from(out);
    path.is_absolute().then(|| normalize_path(&path))
}

fn wrapped_inner_program(spec: &ResolvedLaunchSpec) -> Option<&str> {
    let name = Utf8Path::new(&spec.program).file_name()?;
    if name == "gamescope" {
        let sep = spec.args.iter().position(|a| a == "--")?;
        spec.args.get(sep + 1).map(String::as_str)
    } else if name == "mangohud" {
        spec.args.first().map(String::as_str)
    } else {
        None
    }
}

/// Wraps a launch specification in a `bwrap` sandbox invocation.
pub fn wrap_with_bwrap(
    bwrap: &Utf8Path,
    mut spec: ResolvedLaunchSpec,
    sandbox: &SandboxSpec,
    ctx: &SandboxMountContext<'_>,
) -> Result<ResolvedLaunchSpec, SableError> {
    let norm_host_home = validate_abs_path("host_home", ctx.host_home)?;
    let norm_sandbox_home = if sandbox.isolate_home {
        let p = ctx.sandbox_home.ok_or_else(|| {
            SableError::invalid("sandbox_home path is required when isolate_home is enabled")
        })?;
        Some(validate_abs_path("sandbox_home", p)?)
    } else {
        ctx.sandbox_home.map(normalize_path)
    };
    let norm_install_dir = ctx.install_dir.map(normalize_path);
    let norm_working_dir = normalize_path(ctx.working_dir);
    let norm_exe = normalize_path(ctx.executable);
    let norm_prefix = ctx.prefix.map(normalize_path);
    let norm_runtime_dir = ctx.runtime_dir.map(normalize_path);
    let norm_umu_folders = ctx
        .umu_folders
        .map(|p| validate_abs_path("umu_folders", p))
        .transpose()?;
    let norm_reaper = ctx
        .reaper
        .map(|p| validate_abs_path("reaper", p))
        .transpose()?;
    let extra_ro: Vec<Utf8PathBuf> = sandbox
        .extra_ro_binds
        .iter()
        .map(|p| validate_abs_path("extra_ro_binds", p))
        .collect::<Result<_, _>>()?;
    let extra_rw: Vec<Utf8PathBuf> = sandbox
        .extra_rw_binds
        .iter()
        .map(|p| validate_abs_path("extra_rw_binds", p))
        .collect::<Result<_, _>>()?;

    if norm_install_dir.as_deref() == Some(Utf8Path::new("/")) {
        return Err(SableError::invalid(
            "install_dir cannot be / when sandboxing is enabled",
        ));
    }
    if sandbox.isolate_home
        && let Some(install_dir) = norm_install_dir.as_deref()
        && norm_host_home.starts_with(install_dir)
    {
        return Err(SableError::invalid(
            "cannot enable isolate_home when install_dir is the home directory or an ancestor",
        ));
    }

    // Resolve host runtime/display/audio paths exclusively from trusted host_env so an
    // untrusted recipe or game env override can never redirect bind mounts to host folders.
    let xdg_runtime_dir = host_env_lookup(ctx.host_env, "XDG_RUNTIME_DIR")
        .filter(|p| Utf8Path::new(p).is_absolute())
        .map(str::to_owned);
    if sandbox.block_x11 {
        let wayland_disp = host_env_lookup(ctx.host_env, "WAYLAND_DISPLAY");
        let wayland_ok = match wayland_disp {
            Some(w) if Utf8Path::new(w).is_absolute() => true,
            Some(w) => xdg_runtime_dir
                .as_deref()
                .and_then(|xdg| safe_runtime_path(Utf8Path::new(xdg), w))
                .is_some(),
            None => false,
        };
        if !wayland_ok {
            return Err(SableError::Unsupported {
                message: "blocking host X11 requires a Wayland session (WAYLAND_DISPLAY and XDG_RUNTIME_DIR must be set)".into(),
            });
        }
    }

    let use_clearenv = probe_bwrap_clearenv(bwrap);
    let mut args = vec![
        "--die-with-parent".into(),
        "--new-session".into(),
        "--unshare-pid".into(),
        "--unshare-uts".into(),
        "--unshare-cgroup-try".into(),
        "--cap-drop".into(),
        "ALL".into(),
    ];
    if use_clearenv {
        args.push("--clearenv".into());
    } else {
        tracing::warn!(
            %bwrap,
            "bubblewrap < 0.5.0 does not support --clearenv; falling back to --unsetenv for sensitive host variables"
        );
        for var in [
            "DBUS_SESSION_BUS_ADDRESS",
            "DBUS_SYSTEM_BUS_ADDRESS",
            "SSH_AUTH_SOCK",
            "GPG_AGENT_INFO",
            "SESSION_MANAGER",
            "SYSTEMD_EXEC_PID",
        ] {
            push_flag(&mut args, "--unsetenv", var);
        }
        if sandbox.block_x11 {
            push_flag(&mut args, "--unsetenv", "DISPLAY");
            push_flag(&mut args, "--unsetenv", "XAUTHORITY");
        }
        if !ctx.allow_audio {
            for var in ["PIPEWIRE_REMOTE", "PULSE_SERVER", "PULSE_COOKIE"] {
                push_flag(&mut args, "--unsetenv", var);
            }
        }
    }
    args.extend([
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
        "--tmpfs".into(),
        "/dev/shm".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--tmpfs".into(),
        "/run".into(),
        "--tmpfs".into(),
        "/var/tmp".into(),
    ]);
    // Always point TMPDIR at the sandbox's private writable /tmp tmpfs so a host TMPDIR
    // outside the sandbox never breaks apps or installers.
    push_bind(&mut args, "--setenv", "TMPDIR", "/tmp");

    // Strip blocked IPC/agent vars and untrusted socket-path overrides from spec.env.
    spec.env.retain(|k, _| {
        !is_blocked_sandbox_env(k, sandbox.block_x11, ctx.allow_audio)
            && !is_trusted_host_socket_env(k)
    });

    // Forward only allowlisted host environment variables after --clearenv so arbitrary
    // daemon secrets (API tokens, cloud credentials, etc.) are never inherited.
    let is_lockout = sandbox.is_lockout();
    if use_clearenv {
        for (k, v) in ctx.host_env {
            if is_allowed_host_env(
                k,
                sandbox.block_x11,
                ctx.allow_audio,
                sandbox.isolate_home,
                is_lockout,
                &sandbox.pass_env,
            ) && spec.env.get(k) != Some(&None)
            {
                push_bind(&mut args, "--setenv", k.as_str(), v.as_str());
            }
        }
    }
    // Apply explicit runner/game environment variables from spec.env.
    for (k, v) in &spec.env {
        if let Some(val) = v
            && k != "TMPDIR"
            && !(sandbox.isolate_home
                && matches!(
                    k.as_str(),
                    "HOME"
                        | "XDG_CONFIG_HOME"
                        | "XDG_DATA_HOME"
                        | "XDG_CACHE_HOME"
                        | "XDG_STATE_HOME"
                ))
            && !(norm_umu_folders.is_some() && k == "UMU_FOLDERS_PATH")
        {
            push_bind(&mut args, "--setenv", k.as_str(), val.as_str());
        } else if v.is_none() && !use_clearenv {
            push_flag(&mut args, "--unsetenv", k.as_str());
        }
    }

    if sandbox.isolate_network {
        args.push("--unshare-net".into());
    } else {
        args.push("--share-net".into());
        for path in [
            "/etc/resolv.conf",
            "/etc/hosts",
            "/etc/nsswitch.conf",
            "/etc/ssl",
            "/etc/ca-certificates",
            "/etc/pki",
        ] {
            push_bind(&mut args, "--ro-bind-try", path, path);
        }
    }

    push_bind(&mut args, "--ro-bind", "/usr", "/usr");
    for root in ["/bin", "/sbin", "/lib", "/lib64", "/lib32"] {
        if let Ok(meta) = std::fs::symlink_metadata(root) {
            if meta.file_type().is_symlink() {
                if let Ok(target) = std::fs::read_link(root) {
                    push_bind(
                        &mut args,
                        "--symlink",
                        target.to_string_lossy().into_owned(),
                        root,
                    );
                }
            } else {
                push_bind(&mut args, "--ro-bind", root, root);
            }
        }
    }
    push_bind(&mut args, "--ro-bind-try", "/opt", "/opt");
    push_bind(&mut args, "--ro-bind-try", "/nix", "/nix");
    push_bind(
        &mut args,
        "--ro-bind-try",
        "/run/opengl-driver",
        "/run/opengl-driver",
    );
    push_bind(
        &mut args,
        "--ro-bind-try",
        "/run/opengl-driver-32",
        "/run/opengl-driver-32",
    );
    for path in [
        "/etc/ld.so.cache",
        "/etc/ld.so.conf",
        "/etc/ld.so.conf.d",
        "/etc/alternatives",
        "/etc/fonts",
        "/etc/vulkan",
        "/etc/egl",
        "/etc/glvnd",
        "/etc/drirc",
        "/etc/OpenCL",
        "/etc/machine-id",
        "/etc/localtime",
        "/etc/passwd",
        "/etc/group",
        "/etc/os-release",
        "/usr/lib/os-release",
    ] {
        push_bind(&mut args, "--ro-bind-try", path, path);
    }

    // GPU, DRM, NVIDIA device nodes and ntsync.
    push_bind(&mut args, "--dev-bind-try", "/dev/dri", "/dev/dri");
    for dev in dev_entries_with_prefix("nvidia") {
        push_bind(&mut args, "--dev-bind-try", &dev, &dev);
    }
    for path in [
        "/sys/bus/pci",
        "/sys/devices",
        "/sys/dev/char",
        "/sys/class/drm",
    ] {
        push_bind(&mut args, "--ro-bind-try", path, path);
    }
    if ctx.ntsync {
        push_bind(&mut args, "--dev-bind-try", "/dev/ntsync", "/dev/ntsync");
    }

    if ctx.allow_audio {
        push_bind(&mut args, "--dev-bind-try", "/dev/snd", "/dev/snd");
        for path in ["/etc/alsa", "/etc/pipewire", "/etc/pulse"] {
            push_bind(&mut args, "--ro-bind-try", path, path);
        }
    }

    // Expose gamepads while preventing keyboard and FIDO/U2F security-key exposure:
    // - On standard systemd-logind/uaccess desktops where keyboard event nodes are unreadable
    //   to the user, bind `/dev/input` whole so mid-session hot-plugged gamepads work.
    // - When host keyboards are readable (e.g. membership in the `input` group), bind only
    //   verified gamepad nodes inside an empty `/dev/input`.
    // - Always filter `/dev/hidraw*` per-node (FIDO2/U2F keys often have `uaccess`).
    if sandbox.allow_controllers {
        if !host_keyboards_readable() {
            push_bind(&mut args, "--dev-bind-try", "/dev/input", "/dev/input");
        } else {
            push_flag(&mut args, "--dir", "/dev/input");
            for dev in gamepad_input_nodes() {
                push_bind(&mut args, "--dev-bind-try", &dev, &dev);
            }
        }
        for path in ["/run/udev", "/sys/class/input", "/sys/class/hidraw"] {
            push_bind(&mut args, "--ro-bind-try", path, path);
        }
        for dev in gamepad_hidraw_nodes() {
            push_bind(&mut args, "--dev-bind-try", &dev, &dev);
        }
    }

    // Home directory mount runs BEFORE $XDG_RUNTIME_DIR and per-session runtime binds so
    // an isolated or host $HOME never shadows sockets or runtime files placed beneath it.
    let effective_home: Utf8PathBuf = if sandbox.isolate_home {
        let sandbox_home = norm_sandbox_home.as_deref().ok_or_else(|| {
            SableError::invalid("sandbox_home path is required when isolate_home is enabled")
        })?;
        if std::fs::symlink_metadata(sandbox_home.as_std_path())
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(SableError::invalid("sandbox_home must not be a symlink"));
        }
        std::fs::create_dir_all(sandbox_home)?;
        for sub in [".config", ".local/share", ".cache", ".local/state"] {
            std::fs::create_dir_all(sandbox_home.join(sub))?;
        }
        push_bind(
            &mut args,
            "--bind",
            sandbox_home.as_str(),
            norm_host_home.as_str(),
        );
        spec.set_env("HOME", norm_host_home.as_str());
        push_bind(&mut args, "--setenv", "HOME", norm_host_home.as_str());
        for (var, sub) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            push_bind(
                &mut args,
                "--setenv",
                var,
                norm_host_home.join(sub).as_str(),
            );
        }
        sandbox_home.to_path_buf()
    } else {
        push_bind(
            &mut args,
            "--bind",
            norm_host_home.as_str(),
            norm_host_home.as_str(),
        );
        if !spec.env.contains_key("HOME") {
            spec.set_env("HOME", norm_host_home.as_str());
            push_bind(&mut args, "--setenv", "HOME", norm_host_home.as_str());
        }
        norm_host_home.clone()
    };

    // Recreate a private $XDG_RUNTIME_DIR so host daemon and shim sockets stay hidden,
    // mounting only verified Unix sockets resolved from trusted host_env.
    if let Some(xdg) = xdg_runtime_dir.as_deref() {
        let xdg_path = Utf8Path::new(xdg);
        let norm_xdg = normalize_path(xdg_path);
        if norm_xdg.starts_with(&norm_host_home) {
            push_flag(&mut args, "--tmpfs", norm_xdg.as_str());
            push_bind(&mut args, "--chmod", "0700", norm_xdg.as_str());
        } else {
            push_flag(&mut args, "--dir", xdg);
            push_bind(&mut args, "--chmod", "0700", xdg);
        }
        push_bind(&mut args, "--setenv", "XDG_RUNTIME_DIR", norm_xdg.as_str());

        let wayland_name = host_env_lookup(ctx.host_env, "WAYLAND_DISPLAY").unwrap_or("wayland-0");
        if let Some(wayland_sock) = safe_runtime_path(xdg_path, wayland_name)
            && is_unix_socket(&wayland_sock)
        {
            push_bind(
                &mut args,
                "--bind-try",
                wayland_sock.as_str(),
                wayland_sock.as_str(),
            );
            if let Some(raw_wl) = host_env_lookup(ctx.host_env, "WAYLAND_DISPLAY") {
                push_bind(&mut args, "--setenv", "WAYLAND_DISPLAY", raw_wl);
            }
            let wayland_lock = Utf8PathBuf::from(format!("{wayland_sock}.lock"));
            if is_regular_file(&wayland_lock) {
                push_bind(
                    &mut args,
                    "--bind-try",
                    wayland_lock.as_str(),
                    wayland_lock.as_str(),
                );
            }
        }

        if ctx.allow_audio {
            let pw_name = host_env_lookup(ctx.host_env, "PIPEWIRE_REMOTE").unwrap_or("pipewire-0");
            if let Some(pw_sock) = safe_runtime_path(xdg_path, pw_name)
                && is_unix_socket(&pw_sock)
            {
                push_bind(&mut args, "--bind-try", pw_sock.as_str(), pw_sock.as_str());
                if let Some(raw_pw) = host_env_lookup(ctx.host_env, "PIPEWIRE_REMOTE") {
                    push_bind(&mut args, "--setenv", "PIPEWIRE_REMOTE", raw_pw);
                }
            }

            let raw_pulse = host_env_lookup(ctx.host_env, "PULSE_SERVER");
            let pulse_sock = match raw_pulse {
                Some(val) if let Some(path) = val.strip_prefix("unix:") => Utf8Path::new(path)
                    .is_absolute()
                    .then(|| normalize_path(Utf8Path::new(path))),
                Some(val) if val.starts_with('/') => Some(normalize_path(Utf8Path::new(val))),
                _ => Some(normalize_path(&xdg_path.join("pulse/native"))),
            };
            if let Some(pulse_sock) = pulse_sock
                && is_unix_socket(&pulse_sock)
            {
                push_bind(
                    &mut args,
                    "--bind-try",
                    pulse_sock.as_str(),
                    pulse_sock.as_str(),
                );
                if let Some(val) = raw_pulse {
                    push_bind(&mut args, "--setenv", "PULSE_SERVER", val);
                }
            }
        }
    }

    // Forward PulseAudio authentication cookie when home is isolated and audio is allowed.
    if sandbox.isolate_home && ctx.allow_audio {
        let default_pulse_cookie = norm_host_home.join(".config/pulse/cookie");
        let host_pulse_cookie = host_env_lookup(ctx.host_env, "PULSE_COOKIE")
            .filter(|p| Utf8Path::new(p).is_absolute())
            .map(|p| normalize_path(Utf8Path::new(p)))
            .or_else(|| is_regular_file(&default_pulse_cookie).then_some(default_pulse_cookie));
        if let Some(cookie_src) = host_pulse_cookie
            && is_regular_file(&cookie_src)
        {
            let cookie_dst = match xdg_runtime_dir.as_deref() {
                Some(xdg) => format!("{}/sable-pulse-cookie", normalize_path(Utf8Path::new(xdg))),
                None => "/run/sable-pulse-cookie".to_string(),
            };
            push_bind(&mut args, "--ro-bind-try", cookie_src.as_str(), &cookie_dst);
            push_bind(&mut args, "--setenv", "PULSE_COOKIE", &cookie_dst);
        }
    }

    if let Some(conf) = ctx.mangohud_conf {
        push_bind(&mut args, "--ro-bind", conf.as_str(), conf.as_str());
    }

    // Host X11: either block completely (Wayland/gamescope only) or bind only the verified
    // active X11 display socket read-only inside a private /tmp/.X11-unix dir.
    if !sandbox.block_x11 {
        let display = host_env_lookup(ctx.host_env, "DISPLAY").map(str::to_owned);
        if let Some(disp) = display.as_deref() {
            if let Some(num) = parse_x11_display_num(disp) {
                let sock = format!("/tmp/.X11-unix/X{num}");
                if is_unix_socket(Utf8Path::new(&sock)) {
                    push_flag(&mut args, "--dir", "/tmp/.X11-unix");
                    push_bind(&mut args, "--ro-bind-try", &sock, &sock);
                }
            }
            let default_xauth = norm_host_home.join(".Xauthority");
            let host_xauth = host_env_lookup(ctx.host_env, "XAUTHORITY")
                .filter(|p| Utf8Path::new(p).is_absolute())
                .map(|p| normalize_path(Utf8Path::new(p)))
                .or_else(|| is_regular_file(&default_xauth).then_some(default_xauth));
            if let Some(xauth_src) = host_xauth
                && is_regular_file(&xauth_src)
            {
                let xauth_dst = match xdg_runtime_dir.as_deref() {
                    Some(xdg) => format!("{}/sable-xauth", normalize_path(Utf8Path::new(xdg))),
                    None => "/run/sable-xauth".to_string(),
                };
                push_bind(&mut args, "--ro-bind-try", xauth_src.as_str(), &xauth_dst);
                push_bind(&mut args, "--setenv", "XAUTHORITY", &xauth_dst);
            }
        }
    }

    // Collect game/prefix/working/exe directory mounts and sort shallowest-to-deepest so nested
    // mounts (e.g. prefix inside install_dir or vice versa) never shadow each other.
    // Never bind-mount a broad personal folder (e.g. ~/Downloads) as a directory under isolate_home
    // even if a caller passes it as install_dir.
    let install_dir_bindable = norm_install_dir.as_deref().filter(|d| {
        !is_system_mounted(d)
            && !is_virtual_or_tmp_root(d)
            && !(sandbox.isolate_home && is_broad_user_dir(d, &norm_host_home))
    });
    let working_covers_home = norm_host_home.starts_with(&norm_working_dir)
        && (sandbox.isolate_home || norm_working_dir != norm_host_home);
    let working_is_broad = sandbox.isolate_home
        && install_dir_bindable.is_none()
        && is_broad_user_dir(&norm_working_dir, &norm_host_home);
    let working_excluded = working_covers_home
        || working_is_broad
        || is_system_mounted(&norm_working_dir)
        || is_virtual_or_tmp_root(&norm_working_dir);
    let working_covered = install_dir_bindable.is_some_and(|d| norm_working_dir.starts_with(d))
        || norm_prefix
            .as_deref()
            .is_some_and(|p| norm_working_dir.starts_with(p))
        || (!sandbox.isolate_home && norm_working_dir.starts_with(&norm_host_home));

    let mut dir_mounts: Vec<(Utf8PathBuf, bool)> = Vec::new();
    if let Some(install_dir) = install_dir_bindable {
        dir_mounts.push((install_dir.to_path_buf(), !sandbox.read_only_game_dir));
    }
    if !working_excluded && !working_covered {
        if !norm_working_dir.exists() {
            let _ = std::fs::create_dir_all(&norm_working_dir);
        }
        dir_mounts.push((norm_working_dir.clone(), !sandbox.read_only_game_dir));
    }

    let mut single_file_bound: Option<Utf8PathBuf> = None;
    if let Some(exe_dir) = norm_exe.parent().filter(|p| !p.as_str().is_empty()) {
        let exe_dir_covers_home = norm_host_home.starts_with(exe_dir)
            && (sandbox.isolate_home || exe_dir != norm_host_home);
        let exe_dir_is_broad = sandbox.isolate_home
            && install_dir_bindable.is_none()
            && is_broad_user_dir(exe_dir, &norm_host_home);
        if !is_system_mounted(exe_dir)
            && (exe_dir_covers_home || exe_dir_is_broad || is_virtual_or_tmp_root(exe_dir))
        {
            if norm_exe.is_file() && norm_exe != norm_host_home {
                single_file_bound = Some(norm_exe.clone());
            }
        } else {
            let exe_covered = is_system_mounted(exe_dir)
                || exe_dir.starts_with("/opt")
                || install_dir_bindable.is_some_and(|d| exe_dir.starts_with(d))
                || (!working_excluded && exe_dir.starts_with(&norm_working_dir))
                || norm_prefix
                    .as_deref()
                    .is_some_and(|p| exe_dir.starts_with(p))
                || (!sandbox.isolate_home && exe_dir.starts_with(&norm_host_home));
            if !exe_covered {
                dir_mounts.push((exe_dir.to_path_buf(), false));
            }
        }
    }

    if let Some(pfx) = norm_prefix.as_deref() {
        std::fs::create_dir_all(pfx)?;
        dir_mounts.push((pfx.to_path_buf(), true));
    }

    dir_mounts.sort_by(|a, b| {
        a.0.components()
            .count()
            .cmp(&b.0.components().count())
            .then_with(|| a.0.as_str().cmp(b.0.as_str()))
    });
    let mut merged_mounts: Vec<(Utf8PathBuf, bool)> = Vec::with_capacity(dir_mounts.len());
    for (path, rw) in dir_mounts {
        if let Some(last) = merged_mounts.last_mut()
            && last.0 == path
        {
            last.1 |= rw;
        } else {
            merged_mounts.push((path, rw));
        }
    }
    // When running a file directly inside a broad folder (e.g. ~/Downloads/setup.exe),
    // mount an empty tmpfs at that directory BEFORE any deeper mounts (such as a Wine prefix
    // located inside ~/Downloads/pfx) so deeper mounts sit on top instead of being hidden.
    let mount_broad_tmpfs =
        working_is_broad && !working_covers_home && !is_virtual_or_tmp_root(&norm_working_dir);
    let mut broad_tmpfs_mounted = false;
    for (path, rw) in &merged_mounts {
        if mount_broad_tmpfs
            && !broad_tmpfs_mounted
            && path.components().count() >= norm_working_dir.components().count()
        {
            push_flag(&mut args, "--tmpfs", norm_working_dir.as_str());
            broad_tmpfs_mounted = true;
        }
        let flag = if *rw { "--bind" } else { "--ro-bind" };
        push_bind(&mut args, flag, path.as_str(), path.as_str());
    }
    if mount_broad_tmpfs && !broad_tmpfs_mounted {
        push_flag(&mut args, "--tmpfs", norm_working_dir.as_str());
    }
    if let Some(file) = &single_file_bound {
        push_bind(&mut args, "--ro-bind", file.as_str(), file.as_str());
    }
    // When `read_only_game_dir` is enabled and the executable resides inside a writable
    // mount (e.g. Inno Setup installs at `<install_dir>/prefix/drive_c/Games/...` where
    // `prefix` RW sits on top of `install_dir` RO), lock the executable itself read-only
    // while leaving sibling config/shader/save files writable.
    if sandbox.read_only_game_dir
        && single_file_bound.as_deref() != Some(norm_exe.as_path())
        && !is_system_mounted(&norm_exe)
        && !is_virtual_or_tmp_root(&norm_exe)
        && !std::fs::symlink_metadata(norm_exe.as_std_path())
            .is_ok_and(|m| m.file_type().is_symlink())
        && is_regular_file(&norm_exe)
    {
        let deepest_is_rw = merged_mounts
            .iter()
            .rev()
            .find(|(dir, _)| norm_exe.starts_with(dir))
            .is_some_and(|(_, rw)| *rw);
        if deepest_is_rw {
            push_bind(&mut args, "--ro-bind", norm_exe.as_str(), norm_exe.as_str());
        }
    }

    if let Some(pfx) = norm_prefix.as_deref() {
        let meta = std::fs::metadata(pfx)?;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let wine_root = format!("/tmp/.wine-{uid}");
        let server_dir = format!("{wine_root}/server-{:x}-{:x}", meta.dev(), meta.ino());
        ensure_private_dir(Utf8Path::new(&wine_root), uid)?;
        ensure_private_dir(Utf8Path::new(&server_dir), uid)?;
        push_flag(&mut args, "--dir", &wine_root);
        push_bind(&mut args, "--chmod", "0700", &wine_root);
        push_bind(&mut args, "--bind", &server_dir, &server_dir);
    }
    if let Some(rt) = norm_runtime_dir.as_deref()
        && !is_system_mounted(rt)
        && !is_virtual_or_tmp_root(rt)
    {
        push_bind(&mut args, "--ro-bind", rt.as_str(), rt.as_str());
    }
    // Never mount the shared host UMU directory (or any game-controlled path inside
    // sandbox_home) writable: mount an ephemeral tmpfs at UMU_FOLDERS_PATH, overlay
    // existing non-symlink shared runtime entries read-only on top, and give pressure-vessel
    // a writable tmpfs for `<runtime>/var` and `PRESSURE_VESSEL_VARIABLE_DIR`.
    if let Some(umu_dir) = norm_umu_folders.as_deref()
        && !is_system_mounted(umu_dir)
        && !is_virtual_or_tmp_root(umu_dir)
        && !(sandbox.isolate_home && norm_host_home.starts_with(umu_dir))
    {
        push_flag(&mut args, "--tmpfs", umu_dir.as_str());
        if let Ok(entries) = std::fs::read_dir(umu_dir.as_std_path()) {
            let mut children: Vec<Utf8PathBuf> = entries
                .flatten()
                .filter_map(|e| {
                    let sym = std::fs::symlink_metadata(e.path()).ok()?;
                    if sym.file_type().is_symlink() {
                        return None;
                    }
                    Utf8PathBuf::from_path_buf(e.path()).ok()
                })
                .filter(|p| {
                    !p.file_name()
                        .is_some_and(|n| n.ends_with(".lock") || n.starts_with('.'))
                })
                .collect();
            children.sort();
            for child in children {
                push_bind(&mut args, "--ro-bind", child.as_str(), child.as_str());
                let var_dir = child.join("var");
                if var_dir.is_dir() {
                    push_flag(&mut args, "--tmpfs", var_dir.as_str());
                }
            }
        }
        push_bind(&mut args, "--setenv", "UMU_FOLDERS_PATH", umu_dir.as_str());
        push_bind(
            &mut args,
            "--setenv",
            "PRESSURE_VESSEL_VARIABLE_DIR",
            "/tmp/sable-pv-var",
        );
        if sandbox.isolate_network {
            for (k, v) in [
                ("UMU_RUNTIME_UPDATE", "0"),
                ("UMU_HTTP_RETRIES", "0"),
                ("UMU_HTTP_TIMEOUT", "1"),
            ] {
                push_bind(&mut args, "--setenv", k, v);
            }
        }
    }

    let mut allowed_roots: Vec<&Utf8Path> = vec![effective_home.as_path()];
    if let Some(p) = norm_prefix.as_deref() {
        allowed_roots.push(p);
    }
    if let Some(d) = install_dir_bindable {
        allowed_roots.push(d);
    }
    let already_writable =
        |src: &Utf8Path, dst: &Utf8Path, bound_saves: &[(Utf8PathBuf, Utf8PathBuf)]| -> bool {
            if let (Ok(rs), Ok(rd)) = (
                src.strip_prefix(&effective_home),
                dst.strip_prefix(&norm_host_home),
            ) && rs == rd
            {
                return true;
            }
            if src == dst
                && (merged_mounts
                    .iter()
                    .any(|(dir, rw)| *rw && src.starts_with(dir))
                    || extra_rw.iter().any(|dir| src.starts_with(dir)))
            {
                return true;
            }
            bound_saves.iter().any(|(bs, bd)| {
                src.strip_prefix(bs)
                    .ok()
                    .zip(dst.strip_prefix(bd).ok())
                    .is_some_and(|(rs, rd)| rs == rd)
            })
        };
    let mut pending_save_dirs: Vec<(Utf8PathBuf, Utf8PathBuf)> = Vec::new();
    for template in ctx.save_paths {
        let Some(src) = expand_save_template(
            template,
            norm_install_dir.as_deref(),
            norm_prefix.as_deref(),
            &effective_home,
        ) else {
            continue;
        };
        let Some(dst) = expand_save_template(
            template,
            norm_install_dir.as_deref(),
            norm_prefix.as_deref(),
            &norm_host_home,
        ) else {
            continue;
        };
        if !is_safe_under_roots(&src, &allowed_roots) {
            tracing::warn!(
                template,
                path = %src,
                "skipping save_path outside allowed roots or containing symlink"
            );
            continue;
        }
        // Never bind-mount individual save files: atomic save writes (`rename` over the file)
        // fail with EBUSY on file bind mounts. Mount the containing directory instead.
        let is_file_target = if src.exists() {
            !src.is_dir()
        } else {
            !template.ends_with('/') && src.extension().is_some()
        };
        let (bind_src, bind_dst) = if is_file_target {
            let (Some(ps), Some(pd)) = (src.parent(), dst.parent()) else {
                continue;
            };
            (ps.to_path_buf(), pd.to_path_buf())
        } else {
            (src, dst)
        };
        if !is_safe_under_roots(&bind_src, &allowed_roots) {
            tracing::warn!(
                template,
                path = %bind_src,
                "skipping save_path directory outside allowed roots or containing symlink"
            );
            continue;
        }
        if already_writable(&bind_src, &bind_dst, &pending_save_dirs) {
            continue;
        }
        if norm_install_dir.as_deref() == Some(bind_src.as_path()) {
            tracing::warn!(
                template,
                path = %bind_src,
                "skipping save_path targeting read-only install_dir directly"
            );
            continue;
        }
        if !bind_src.exists()
            && let Err(err) = std::fs::create_dir_all(&bind_src)
        {
            tracing::warn!(path = %bind_src, %err, "failed to create save_path directory");
            continue;
        }
        if bind_src.is_dir()
            && !is_system_mounted(&bind_src)
            && !is_system_mounted(&bind_dst)
            && !is_virtual_or_tmp_root(&bind_src)
            && !is_virtual_or_tmp_root(&bind_dst)
            && !(sandbox.isolate_home && bind_src == effective_home)
        {
            pending_save_dirs.push((bind_src, bind_dst));
        }
    }
    pending_save_dirs.sort_by(|a, b| {
        a.0.components()
            .count()
            .cmp(&b.0.components().count())
            .then_with(|| a.0.as_str().cmp(b.0.as_str()))
    });
    let mut bound_save_dirs: Vec<(Utf8PathBuf, Utf8PathBuf)> = Vec::new();
    for (bind_src, bind_dst) in pending_save_dirs {
        if already_writable(&bind_src, &bind_dst, &bound_save_dirs) {
            continue;
        }
        push_bind(&mut args, "--bind", bind_src.as_str(), bind_dst.as_str());
        bound_save_dirs.push((bind_src, bind_dst));
    }

    // Bind non-system program binaries (emulators, AppImages, custom wrappers, reaper) and their symlink targets.
    let is_covered = |p: &Utf8Path| -> bool {
        is_system_mounted(p)
            || p.starts_with("/opt")
            || merged_mounts.iter().any(|(d, _)| p.starts_with(d))
            || norm_runtime_dir.as_deref().is_some_and(|rt| {
                !is_system_mounted(rt) && !is_virtual_or_tmp_root(rt) && p.starts_with(rt)
            })
            || norm_umu_folders.as_deref().is_some_and(|umu| {
                !is_system_mounted(umu)
                    && !is_virtual_or_tmp_root(umu)
                    && !(sandbox.isolate_home && norm_host_home.starts_with(umu))
                    && p.starts_with(umu)
            })
            || (!sandbox.isolate_home && p.starts_with(&norm_host_home))
            || single_file_bound.as_deref() == Some(p)
    };
    let mut appimage = norm_exe
        .as_str()
        .to_ascii_lowercase()
        .ends_with(".appimage");
    let mut bound_progs: Vec<Utf8PathBuf> = Vec::new();
    let inner_prog = wrapped_inner_program(&spec).map(str::to_owned);
    for raw in [
        Some(spec.program.as_str()),
        inner_prog.as_deref(),
        norm_reaper.as_deref().map(Utf8Path::as_str),
    ]
    .into_iter()
    .flatten()
    {
        let p = Utf8Path::new(raw);
        let norm_prog = if p.is_absolute() {
            let np = normalize_path(p);
            if !is_covered(&np) && !bound_progs.contains(&np) {
                push_bind(&mut args, "--ro-bind", np.as_str(), np.as_str());
                bound_progs.push(np.clone());
            }
            if np.as_str().to_ascii_lowercase().ends_with(".appimage") {
                appimage = true;
            }
            Some(np)
        } else {
            if raw.to_ascii_lowercase().ends_with(".appimage") {
                appimage = true;
            }
            None
        };
        let canon_src = norm_prog.as_deref().unwrap_or(p);
        if let Ok(canon) = std::fs::canonicalize(canon_src.as_std_path())
            && canon.is_file()
            && let Ok(canon_utf8) = Utf8PathBuf::from_path_buf(canon)
        {
            let norm_canon = normalize_path(&canon_utf8);
            if !is_covered(&norm_canon) && !bound_progs.contains(&norm_canon) {
                push_bind(
                    &mut args,
                    "--ro-bind",
                    norm_canon.as_str(),
                    norm_canon.as_str(),
                );
                bound_progs.push(norm_canon.clone());
            }
            if norm_canon
                .as_str()
                .to_ascii_lowercase()
                .ends_with(".appimage")
            {
                appimage = true;
            }
        }
    }
    if appimage {
        push_bind(&mut args, "--setenv", "APPIMAGE_EXTRACT_AND_RUN", "1");
    }

    for path in &extra_ro {
        if path.as_str() == "/" || is_virtual_or_tmp_root(path) {
            tracing::warn!(%path, "skipping protected root in extra_ro_binds");
            continue;
        }
        push_bind(&mut args, "--ro-bind", path.as_str(), path.as_str());
    }
    for path in &extra_rw {
        if path.as_str() == "/" || is_virtual_or_tmp_root(path) {
            tracing::warn!(%path, "skipping protected root in extra_rw_binds");
            continue;
        }
        push_bind(&mut args, "--bind", path.as_str(), path.as_str());
    }

    let chdir = if working_covers_home {
        norm_host_home.as_str()
    } else {
        norm_working_dir.as_str()
    };
    push_flag(&mut args, "--chdir", chdir);
    args.push("--".into());

    if let Some(reaper) = norm_reaper.as_deref() {
        spec = spec.wrap(reaper.as_str(), vec!["--reap".into(), "--".into()]);
    }

    // All intended environment variables have been copied into bwrap's `--setenv` args
    // after `--clearenv`. Clear `spec.env` so untrusted recipe/game variables (such as
    // `LD_PRELOAD` or `LD_LIBRARY_PATH`) never affect the outer host `bwrap` process.
    spec.env.clear();

    Ok(spec.wrap(bwrap.as_str(), args))
}
