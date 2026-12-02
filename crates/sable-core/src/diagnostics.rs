//! Crash signature detection and redaction of session logs.

use serde::{Deserialize, Serialize};

/// A known failure recognised in a session log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hint {
    pub id: &'static str,
    pub title: String,
    pub advice: String,
    /// The log line that matched.
    pub evidence: String,
}

fn hint(id: &'static str, title: impl Into<String>, advice: impl Into<String>, line: &str) -> Hint {
    Hint {
        id,
        title: title.into(),
        advice: advice.into(),
        evidence: line.trim().to_string(),
    }
}

fn has_any(s: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| s.contains(n))
}

type StaticRule = (&'static str, fn(&str) -> bool, &'static str, &'static str);

const STATIC_RULES: &[StaticRule] = &[
    (
        "esync-limit",
        |l| l.contains("too many open files") || (l.contains("eventfd") && l.contains("failed")),
        "Open file limit too low for esync",
        "Raise the hard open-file limit to 524288 (DefaultLimitNOFILE) or disable esync in the inspector.",
    ),
    (
        "ntsync",
        |l| l.contains("/dev/ntsync") && has_any(l, &["permission denied", "no such file"]),
        "NTSYNC device unavailable",
        "Load the ntsync module and give your user access to /dev/ntsync, or turn NTSYNC off for this game.",
    ),
    (
        "prefix-arch",
        |l| {
            l.contains("it cannot support 64-bit applications")
                || l.contains("wrong architecture")
                || l.contains("is a 32-bit installation")
        },
        "Prefix architecture does not match the game",
        "Use a 64-bit prefix for 64-bit games, or create a separate 32-bit prefix.",
    ),
    (
        "prefix-runtime",
        |l| l.contains("wineserver") && has_any(l, &["version mismatch", "wrong wineserver"]),
        "Prefix is running under a different Wine build",
        "Close other programs using this prefix, or launch them with the same runtime.",
    ),
    (
        "vulkan-device-lost",
        |l| {
            has_any(
                l,
                &[
                    "vk_error_device_lost",
                    "dxgi_error_device_hung",
                    "dxgi_error_device_removed",
                ],
            ) || (l.contains("device lost") && has_any(l, &["vulkan", "vkd3d", "dxvk"]))
        },
        "Vulkan GPU device lost or hung",
        "The GPU driver reset or timed out during rendering. Try disabling ray tracing or HDR, capping the frame rate, switching Proton versions, or checking GPU driver logs (dmesg / journalctl).",
    ),
];

const VCREDIST_DLLS: &str =
    "msvcp140 vcruntime140 msvcr120 msvcp120 msvcr100 msvcp100 vcomp140 ucrtbase";
const SECRET_KEYS: &str =
    "token secret password passwd apikey api_key auth cookie session_key credential";

fn check(line: &str) -> Option<Hint> {
    let l = line.to_ascii_lowercase();
    let mk = |id, title: String, advice: String| Some(hint(id, title, advice, line));
    if l.contains("error while loading shared libraries") {
        let lib = line
            .split("shared libraries: ")
            .nth(1)
            .and_then(|r| r.split(':').next())
            .unwrap_or("a library")
            .trim();
        let adv = format!(
            "Install the package that provides {lib}, or the 32-bit variant if the game is 32-bit."
        );
        return mk(
            "missing-library",
            format!("Missing shared library {lib}"),
            adv,
        );
    }
    let vk_needles = [
        "no vulkan icd",
        "failed to load vulkan",
        "vulkan: no such device",
        "err:vulkan",
    ];
    if (l.contains("vkcreateinstance") && has_any(&l, &["failed", "error"]))
        || has_any(&l, &vk_needles)
    {
        let b = if has_any(&l, &["i386", "32-bit", "syswow64"]) {
            "32-bit "
        } else {
            ""
        };
        let adv = format!(
            "Install the {b}Vulkan driver for your GPU (for example mesa-vulkan-drivers or the NVIDIA {b}libraries) and check `sable-cli doctor`."
        );
        return mk("vulkan-icd", format!("No usable {b}Vulkan driver"), adv);
    }
    if has_any(&l, &["not found", "import_dll", "could not load"])
        && let Some(dll) = VCREDIST_DLLS.split(' ').find(|dll| l.contains(dll))
    {
        let adv = format!(
            "Install the Visual C++ redistributable into the prefix (winetricks vcrun2022 for {dll}.dll)."
        );
        return mk(
            "vcredist",
            "Microsoft Visual C++ runtime missing".into(),
            adv,
        );
    }
    STATIC_RULES
        .iter()
        .find(|(_, pred, _, _)| pred(&l))
        .map(|&(id, _, title, advice)| hint(id, title, advice, line))
}

/// Known failures found in `lines`, one per kind, in order of first appearance.
pub fn crash_hints<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<Hint> {
    let mut out: Vec<Hint> = Vec::new();
    for h in lines.into_iter().filter_map(check) {
        if !out.iter().any(|x| x.id == h.id) {
            out.push(h);
        }
    }
    out
}

/// Removes personal and secret data from a log or report:
/// the home directory and user name, and the values of secret-looking variables and headers.
pub fn redact(text: &str, home: &str, user: &str) -> String {
    text.split('\n')
        .map(|line| {
            let mut s = if !home.is_empty() && home != "/" {
                line.replace(home, "~")
            } else {
                line.into()
            };
            if user.len() >= 2 {
                s = replace_word(&s, user, "<user>");
            }
            redact_assignments(&s)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Replaces `word` where it is not part of a longer identifier.
fn replace_word(line: &str, word: &str, with: &str) -> String {
    let bound = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
    let (mut out, mut rest) = (String::new(), line);
    while let Some(pos) = rest.find(word) {
        let ok = bound(rest[..pos].chars().next_back())
            && bound(rest[pos + word.len()..].chars().next());
        out.push_str(&rest[..pos]);
        out.push_str(if ok { with } else { word });
        rest = &rest[pos + word.len()..];
    }
    out.push_str(rest);
    out
}

fn is_secret_key(key: &str) -> bool {
    let key = key.trim_start_matches('-').to_ascii_lowercase();
    SECRET_KEYS.split(' ').any(|s| key.contains(s))
}

fn redact_assignments(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    for prefix in ["authorization:", "bearer "] {
        if let Some(pos) = lower.find(prefix) {
            return format!("{}<redacted>", &line[..pos + prefix.len()]);
        }
    }
    line.split(' ')
        .map(|tok| match tok.split_once('=') {
            Some((k, v)) if !v.is_empty() && is_secret_key(k) => format!("{k}=<redacted>"),
            _ => tok.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Replaces every string under a secret-looking key, at any depth. Structured data
/// needs this before it is printed: pretty-printed JSON puts a key and its value on
/// different lines, out of reach of the line-based [`redact`].
pub fn redact_json(value: &mut serde_json::Value) {
    fn hide(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(s) => *s = "<redacted>".into(),
            serde_json::Value::Array(items) => items.iter_mut().for_each(hide),
            serde_json::Value::Object(map) => map.values_mut().for_each(hide),
            _ => {}
        }
    }
    match value {
        serde_json::Value::Array(items) => items.iter_mut().for_each(redact_json),
        serde_json::Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                if is_secret_key(key) {
                    hide(value);
                } else {
                    redact_json(value);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_common_failures_once_each() {
        let log = [
            "fixme:d3d:wined3d_guess_card No card selected",
            "./game.x86_64: error while loading shared libraries: libSDL2-2.0.so.0: cannot open shared object file",
            "0024:err:module:import_dll Library MSVCP140.dll (needed by L\"Game.exe\") not found",
            "0024:err:module:import_dll Library VCRUNTIME140.dll (needed by L\"Game.exe\") not found",
            "err:vulkan:wine_vk_create_instance vkCreateInstance failed: VK_ERROR_INCOMPATIBLE_DRIVER",
            "eventfd: Too many open files",
            "err:   vkd3d_wait_for_gpu_timeline_semaphore: Failed to wait for semaphore, vr -4 (VK_ERROR_DEVICE_LOST).",
        ];
        let hints = crash_hints(log);
        let ids: Vec<&str> = hints.iter().map(|h| h.id).collect();
        assert_eq!(
            ids,
            [
                "missing-library",
                "vcredist",
                "vulkan-icd",
                "esync-limit",
                "vulkan-device-lost",
            ]
        );
        assert_eq!(hints[0].title, "Missing shared library libSDL2-2.0.so.0");
        assert!(crash_hints(["all good"]).is_empty());
    }

    #[test]
    fn redaction_removes_home_user_and_secrets() {
        let text = "WINEPREFIX=/home/alice/Games/pfx alice\nGOG_TOKEN=abc123 STEAM_API_KEY=xyz DXVK_HUD=fps\n\
                    Authorization: Bearer eyJhbGciOi\nmalice and alice_b stay\n--password=hunter2 --windowed";
        let red = redact(text, "/home/alice", "alice");
        for hidden in ["/home/alice", "abc123", "xyz", "eyJhbGciOi", "hunter2"] {
            assert!(!red.contains(hidden), "{hidden} leaked in {red}");
        }
        for kept in [
            "WINEPREFIX=~/Games/pfx <user>",
            "GOG_TOKEN=<redacted> STEAM_API_KEY=<redacted> DXVK_HUD=fps",
            "malice and alice_b stay",
            "--password=<redacted> --windowed",
        ] {
            assert!(red.contains(kept), "missing {kept} in {red}");
        }
    }

    #[test]
    fn json_redaction_hides_values_under_secret_keys() {
        let mut config = serde_json::json!({
            "env": {
                "GOG_TOKEN": {"value": "abc123", "source": "game"},
                "DXVK_HUD": {"value": "fps", "source": "game"}
            },
            "args": ["--windowed"],
            "credentials": ["a", {"nested": "b"}]
        });
        redact_json(&mut config);
        assert_eq!(
            config,
            serde_json::json!({
                "env": {
                    "GOG_TOKEN": {"value": "<redacted>", "source": "<redacted>"},
                    "DXVK_HUD": {"value": "fps", "source": "game"}
                },
                "args": ["--windowed"],
                "credentials": ["<redacted>", {"nested": "<redacted>"}]
            })
        );
    }
}
