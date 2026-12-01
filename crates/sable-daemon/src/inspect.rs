//! Executable detection and diagnostic reports.

use std::fmt::Write as _;
use std::io::Read;

use camino::Utf8Path;
use sable_core::{SableError, diagnostics};
use sable_db::repo::sessions;
use sable_installer::setup::SetupKind;
use sable_ipc::ExecutableInfo;

use crate::state::Daemon;

fn guess_title(path: &Utf8Path) -> String {
    let stem = path.file_stem().unwrap_or("Game");
    let generic = ["start", "launcher", "game", "run", "play", "setup", "bin"];
    let source = if generic.iter().any(|g| stem.eq_ignore_ascii_case(g)) {
        path.parent().and_then(Utf8Path::file_name).unwrap_or(stem)
    } else {
        stem
    };
    let words: String = source
        .chars()
        .map(|c| if matches!(c, '_' | '-' | '.') { ' ' } else { c })
        .collect();
    let mut chars = words.trim().chars();
    chars
        .next()
        .map(|f| f.to_uppercase().chain(chars).collect())
        .unwrap_or_else(|| "Game".into())
}

/// Classifies `path`; embedded icons are written as PNG under `cache`.
pub fn inspect(cache: &Utf8Path, path: &Utf8Path) -> Result<ExecutableInfo, SableError> {
    let mut head = [0u8; 4];
    let read = std::fs::File::open(path)?.read(&mut head)?;
    let title = guess_title(path);
    if let Ok(Some(kind)) = sable_installer::setup::is_setup(path) {
        return Ok(ExecutableInfo {
            kind: if kind == SetupKind::Msi {
                "windows-installer"
            } else {
                "windows-setup"
            }
            .into(),
            runner: "proton-umu".into(),
            title: sable_installer::setup::title(path),
            icon: None,
            installer: Some(kind.as_str().into()),
        });
    }
    if read >= 2 && &head[..2] == b"MZ" {
        let kind = match sable_wine::pe::arch(path)? {
            sable_wine::pe::PeArch::X86 => "windows-x86",
            _ => "windows-x64",
        };
        let icon = match sable_wine::pe::icon(path)? {
            Some(ico) => {
                let dir = cache.join("icons");
                std::fs::create_dir_all(&dir)?;
                let mut h = std::collections::hash_map::DefaultHasher::new();
                std::hash::Hash::hash(path.as_str(), &mut h);
                let out = dir.join(format!("{:x}.png", std::hash::Hasher::finish(&h)));
                sable_media::thumbs::ico_to_png(&ico, &out).ok()
            }
            None => None,
        };
        return Ok(ExecutableInfo {
            kind: kind.into(),
            runner: "proton-umu".into(),
            title,
            icon,
            installer: None,
        });
    }
    let kind = if read == 4 && head == *b"\x7fELF" {
        "linux"
    } else if read >= 2 && &head[..2] == b"#!" {
        "script"
    } else {
        "unknown"
    };
    let runner = match kind {
        "linux" | "script" => "linux-native",
        _ => match path.extension().map(str::to_ascii_lowercase).as_deref() {
            Some("iso" | "rvz" | "wbfs" | "gcm") => "emulator:dolphin",
            Some("chd" | "cue") => "emulator:duckstation",
            Some("nsp" | "xci") => "emulator:ryujinx",
            Some("wad" | "pk3") => "emulator:gzdoom",
            _ => "linux-native",
        },
    };
    Ok(ExecutableInfo {
        kind: kind.into(),
        runner: runner.into(),
        title,
        icon: None,
        installer: None,
    })
}

pub async fn report(daemon: &Daemon, game_ref: &str) -> Result<String, SableError> {
    let game = daemon.find_game(game_ref).await?;
    let config = daemon.resolve_config(&game, None).await?;
    let id = game.id;
    let last = daemon
        .db
        .read(move |c| sessions::latest_for_game(c, id))
        .await?;
    let lines: Vec<String> = last
        .as_ref()
        .map(|s| {
            crate::server::tail_file(&s.log_path, 400)
                .into_iter()
                .map(|l| l.text)
                .collect()
        })
        .unwrap_or_default();
    let hints = diagnostics::crash_hints(lines.iter().map(String::as_str));
    let doctor = crate::doctor::run(daemon).await;

    let mut out = format!(
        "Sable diagnostic report for {} ({})\n\nEnvironment\n",
        game.title, game.runner_kind
    );
    for c in &doctor.checks {
        let _ = writeln!(out, "  {:?}  {}: {}", c.status, c.title, c.detail);
    }
    if !hints.is_empty() {
        out.push_str("\nLikely problems\n");
        for h in &hints {
            let _ = writeln!(out, "  {}: {}\n    {}", h.title, h.advice, h.evidence);
        }
    }
    let mut config = serde_json::to_value(&config).map_err(SableError::internal)?;
    diagnostics::redact_json(&mut config);
    let _ = writeln!(
        out,
        "\nResolved configuration\n{}",
        serde_json::to_string_pretty(&config).map_err(SableError::internal)?
    );
    if let Some(s) = &last {
        let code = s
            .exit_code
            .map_or_else(|| "none".to_string(), |c| c.to_string());
        let _ = writeln!(
            out,
            "\nLast session: {} (exit {code}) after {} s",
            s.state, s.duration_seconds
        );
        for line in &lines {
            let _ = writeln!(out, "{line}");
        }
    }
    let user = std::env::var("USER").unwrap_or_default();
    Ok(diagnostics::redact(&out, daemon.paths.home.as_str(), &user))
}

#[cfg(test)]
mod tests {
    use super::*;
    use camino::Utf8PathBuf;

    fn fixture(name: &str) -> Utf8PathBuf {
        Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../sable-wine/tests/fixtures/pe")
            .join(name)
    }

    #[test]
    fn classifies_windows_and_linux_programs() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let hh = inspect(&cache, &fixture("hh-x86.exe")).unwrap();
        assert_eq!(
            (hh.kind.as_str(), hh.runner.as_str(), hh.title.as_str()),
            ("windows-x86", "proton-umu", "Hh x86")
        );
        let icon = hh.icon.expect("icon extracted");
        assert!(
            std::fs::read(&icon)
                .unwrap()
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );
        let size = imagesize::size(&icon).unwrap();
        assert_eq!((size.width, size.height), (256, 256));
        assert_eq!(
            inspect(&cache, &fixture("whoami-x64.exe")).unwrap().kind,
            "windows-x64"
        );
        let script = cache.join("Super Game/start.sh");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        let s = inspect(&cache, &script).unwrap();
        assert_eq!(
            (s.kind.as_str(), s.title.as_str()),
            ("script", "Super Game")
        );
    }
}
