//! Installing a Windows game from its own setup program (`setup.exe`, `.msi`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use camino::{Utf8Path, Utf8PathBuf};
use sable_wine::pe::{self, PeArch};

use crate::plan::{GameEntry, InstallerPlan, Step};
use crate::template::{Part, Template, Var};

pub const EXE_INPUT: &str = "game_exe";
pub const ARGS_INPUT: &str = "game_args";
pub const PREFIX_DIR: &str = "prefix";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SetupKind {
    InnoSetup,
    Nsis,
    Msi,
    Other,
}

impl SetupKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InnoSetup => "inno-setup",
            Self::Nsis => "nsis",
            Self::Msi => "msi",
            Self::Other => "other",
        }
    }
}

/// Loader signatures appear near the start; trailing payloads can be gigabytes.
const SIGNATURE_WINDOW: u64 = 16 * 1024 * 1024;

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Recognises Inno Setup, NSIS and Windows Installer packages.
pub fn detect(path: &Utf8Path) -> std::io::Result<SetupKind> {
    let mut head = Vec::new();
    std::fs::File::open(path)?
        .take(SIGNATURE_WINDOW)
        .read_to_end(&mut head)?;
    if head.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("msi"))
    {
        return Ok(SetupKind::Msi);
    }
    if !head.starts_with(b"MZ") {
        return Ok(SetupKind::Other);
    }
    Ok(
        if contains(&head, b"Inno Setup Setup Data") || contains(&head, b"JR.Inno.Setup") {
            SetupKind::InnoSetup
        } else if contains(&head, b"NullsoftInst") || contains(&head, b"Nullsoft.NSIS") {
            SetupKind::Nsis
        } else {
            SetupKind::Other
        },
    )
}

/// Whether `path` is a setup program rather than a game.
pub fn is_setup(path: &Utf8Path) -> std::io::Result<Option<SetupKind>> {
    let kind = detect(path)?;
    if kind != SetupKind::Other {
        return Ok(Some(kind));
    }
    let stem = path.file_stem().unwrap_or_default().to_ascii_lowercase();
    Ok(["setup", "install"]
        .iter()
        .any(|w| stem.starts_with(w) || stem.ends_with(w))
        .then_some(SetupKind::Other))
}

/// Title for the game a setup program installs: its PE product name, or a cleaned file name.
pub fn title(path: &Utf8Path) -> String {
    const GENERIC: &[&str] = &["setup", "installer", "install", "inno setup", "nsis"];
    if let Ok(Some(name)) = pe::product_name(path)
        && !GENERIC.contains(&name.to_ascii_lowercase().as_str())
    {
        return name;
    }
    let is_version = |w: &str| {
        let d = w.strip_prefix(['v', 'V']).unwrap_or(w);
        w.starts_with('(')
            || (d.contains('.')
                && d.split('.')
                    .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())))
            || (w.len() > 1 && w.starts_with(['v', 'V']) && d.chars().all(|c| c.is_ascii_digit()))
    };
    let kept: Vec<String> = path
        .file_stem()
        .unwrap_or_default()
        .split(['_', '-', ' '])
        .filter(|w| !w.is_empty())
        .take_while(|w| !is_version(w))
        .filter(|w| {
            !matches!(
                w.to_ascii_lowercase().as_str(),
                "setup" | "install" | "installer" | "x64" | "x86" | "win" | "win64" | "win32"
            )
        })
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        })
        .collect();
    if kept.is_empty() {
        return path
            .parent()
            .and_then(Utf8Path::file_name)
            .map_or_else(|| "Game".into(), str::to_string);
    }
    kept.join(" ")
}

fn windows_dir_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = joined.trim_end_matches('.').trim();
    if trimmed.is_empty() {
        "Game".into()
    } else {
        trimmed.to_string()
    }
}

fn directory_args(kind: SetupKind, title: &str, slug: &str) -> Vec<String> {
    match kind {
        SetupKind::InnoSetup => vec![format!("/DIR=C:\\Games\\{}", windows_dir_name(title))],
        // NSIS reads `/D=` raw from the end of the command line, so it cannot be quoted.
        SetupKind::Nsis => {
            let name = windows_dir_name(title);
            vec![format!(
                "/D=C:\\Games\\{}",
                if name.contains(' ') { slug } else { &name }
            )]
        }
        SetupKind::Msi | SetupKind::Other => Vec::new(),
    }
}

/// Plan that runs `setup` in a new prefix and registers what it installed.
pub fn plan(setup: &Utf8Path, kind: SetupKind, title: &str, runner: &str) -> InstallerPlan {
    let slug = sable_core::text::slugify(title);
    let prefix = Template(vec![
        Part::Var(Var::GameDir),
        Part::Text(format!("/{PREFIX_DIR}")),
    ]);
    let (executable, mut args) = match kind {
        SetupKind::Msi => (
            Template::literal("msiexec"),
            vec!["/i".into(), setup.to_string()],
        ),
        _ => (Template::literal(setup.as_str()), Vec::new()),
    };
    args.extend(directory_args(kind, title, &slug));
    InstallerPlan {
        name: title.to_string(),
        slug,
        version: kind.as_str().to_string(),
        runner: runner.to_string(),
        files: Vec::new(),
        steps: vec![
            Step::InitWinePrefix {
                prefix: prefix.clone(),
                win32: false,
            },
            Step::RunWindowsSetup {
                prefix: prefix.clone(),
                executable,
                args: args.into_iter().map(Template::literal).collect(),
                working_dir: setup.parent().map(|d| Template::literal(d.as_str())),
                title: title.to_string(),
            },
        ],
        game: GameEntry {
            exe: Some(Template(vec![
                Part::Var(Var::GameDir),
                Part::Text("/".into()),
                Part::Var(Var::Input(EXE_INPUT.into())),
            ])),
            prefix: Some(prefix),
            ..GameEntry::default()
        },
        env: BTreeMap::new(),
    }
}

fn walk_files(mut stack: Vec<Utf8PathBuf>, ext: &str, mut visit: impl FnMut(&Utf8Path)) {
    while let Some(dir) = stack.pop() {
        if dir.is_symlink() {
            continue;
        }
        let Ok(entries) = dir.read_dir_utf8() else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path.to_path_buf());
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(ext))
            {
                visit(path);
            }
        }
    }
}

/// Every `.exe` under `drive_c`, relative to it. Symbolic links are not followed.
pub fn executables(drive_c: &Utf8Path) -> BTreeSet<Utf8PathBuf> {
    let mut found = BTreeSet::new();
    walk_files(vec![drive_c.to_path_buf()], "exe", |path| {
        if let Ok(rel) = path.strip_prefix(drive_c) {
            found.insert(rel.to_path_buf());
        }
    });
    found
}

/// Maps `C:\Games\Foo\Foo.exe` to a path under `drive_c`, case-insensitively.
pub fn resolve_windows_path(drive_c: &Utf8Path, windows: &str) -> Option<Utf8PathBuf> {
    let rest = windows
        .strip_prefix("C:\\")
        .or_else(|| windows.strip_prefix("c:\\"))?;
    let mut current = drive_c.to_path_buf();
    for component in rest.split('\\').filter(|c| !c.is_empty()) {
        let exact = current.join(component);
        current = if exact.exists() {
            exact
        } else {
            current
                .read_dir_utf8()
                .ok()?
                .flatten()
                .find(|e| e.file_name().eq_ignore_ascii_case(component))?
                .path()
                .to_path_buf()
        };
    }
    current
        .strip_prefix(drive_c)
        .ok()
        .map(Utf8Path::to_path_buf)
}

/// Shortcuts created on the desktop and Start Menu: target relative to `drive_c` and arguments.
pub fn shortcut_targets(drive_c: &Utf8Path) -> BTreeMap<Utf8PathBuf, Option<String>> {
    let mut roots = vec![drive_c.join("ProgramData/Microsoft/Windows/Start Menu")];
    if let Ok(users) = drive_c.join("users").read_dir_utf8() {
        for user in users.flatten() {
            for sub in [
                "Desktop",
                "Public/Desktop",
                "AppData/Roaming/Microsoft/Windows/Start Menu",
            ] {
                roots.push(user.path().join(sub));
            }
        }
    }
    let mut targets = BTreeMap::new();
    walk_files(roots, "lnk", |path| {
        if let Ok(data) = std::fs::read(path)
            && let Some(link) = sable_wine::lnk::parse(&data)
            && let Some(target) = link
                .target
                .as_deref()
                .and_then(|t| resolve_windows_path(drive_c, t))
        {
            targets.entry(target).or_insert(link.arguments);
        }
    });
    targets
}

fn is_auxiliary(rel: &Utf8Path, title_key: &str) -> bool {
    const NAMES: &str = "unins uninst setup install redist vc_redist vcredist dxsetup dxwebsetup \
        dotnet ndp4 physx crash report update patcher helper cefprocess webhelper dxdiag";
    const DIRS: &str = "_commonredist commonredist redist _redist redistributables directx \
        dotnetfx vcredist __installer _installer installers prereqs prerequisites support";
    let stem = rel.file_stem().unwrap_or_default().to_ascii_lowercase();
    NAMES
        .split_whitespace()
        .any(|n| stem.contains(n) && !title_key.contains(&n.replace('_', "")))
        || rel.parent().is_some_and(|p| {
            p.components().any(|c| {
                let name = c.as_str().to_ascii_lowercase();
                DIRS.split_whitespace().any(|d| d == name)
            })
        })
}

fn key(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn similar(a: &str, b: &str) -> bool {
    a.len() >= 3 && b.len() >= 3 && (a.contains(b) || b.contains(a))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub path: Utf8PathBuf,
    pub arguments: Option<String>,
    pub from_shortcut: bool,
    pub size: u64,
    pub score: i64,
}

/// Programs the setup added to the prefix that could be the game, most likely first.
pub fn candidates(
    drive_c: &Utf8Path,
    before: &BTreeSet<Utf8PathBuf>,
    title: &str,
) -> Vec<Candidate> {
    let (shortcuts, title_key) = (shortcut_targets(drive_c), key(title));
    let mut out: Vec<Candidate> = executables(drive_c)
        .difference(before)
        .filter(|rel| !is_auxiliary(rel, &title_key))
        .map(|rel| {
            let full = drive_c.join(rel);
            let size = std::fs::metadata(&full).map(|m| m.len()).unwrap_or(0);
            let shortcut = shortcuts.get(rel);
            let mut score = if shortcut.is_some() { 100 } else { 0 };
            if similar(&key(rel.file_stem().unwrap_or_default()), &title_key) {
                score += 40;
            }
            if rel
                .parent()
                .and_then(Utf8Path::file_name)
                .is_some_and(|d| similar(&key(d), &title_key))
            {
                score += 10;
            }
            score += (((size / (1024 * 1024)).max(1) as f64).ln() * 4.0).min(30.0) as i64;
            if pe::is_console(&full).unwrap_or(false) {
                score -= 30;
            }
            if pe::arch(&full).is_ok_and(|a| a == PeArch::X64) {
                score += 5;
            }
            score -= 2 * rel.components().count().saturating_sub(3) as i64;
            Candidate {
                path: rel.clone(),
                arguments: shortcut.cloned().flatten(),
                from_shortcut: shortcut.is_some(),
                size,
                score,
            }
        })
        .collect();
    out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    out
}

/// The candidate to use without asking, when one clearly stands out.
pub fn obvious(candidates: &[Candidate]) -> Option<&Candidate> {
    match candidates {
        [] => None,
        [only] => Some(only),
        [first, second, ..] => {
            let one_shortcut =
                first.from_shortcut && candidates.iter().filter(|c| c.from_shortcut).count() == 1;
            (one_shortcut || first.score - second.score >= 40).then_some(first)
        }
    }
}

/// `C:\Games\Foo\Foo.exe` for a path relative to `drive_c`.
pub fn windows_path(rel: &Utf8Path) -> String {
    format!("C:\\{}", rel.as_str().replace('/', "\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auxiliary_programs_are_recognised() {
        for path in [
            "Games/Foo/unins000.exe",
            "Games/Foo/_CommonRedist/vcredist/2019/VC_redist.x64.exe",
            "Games/Foo/DirectX/DXSETUP.exe",
            "Games/Foo/UnityCrashHandler64.exe",
            "Games/Foo/Engine/Binaries/Win64/CrashReportClient.exe",
        ] {
            assert!(is_auxiliary(Utf8Path::new(path), "foo"), "{path}");
        }
        for path in [
            "Games/Foo/Foo.exe",
            "Games/Foo/bin/x64/game.exe",
            "Games/Foo/Launcher.exe",
        ] {
            assert!(!is_auxiliary(Utf8Path::new(path), "foo"), "{path}");
        }
        assert!(!is_auxiliary(
            Utf8Path::new("Games/Crash/CrashBandicootNSaneTrilogy.exe"),
            &key("Crash Bandicoot N. Sane Trilogy")
        ));
    }

    #[test]
    fn directory_arguments_suit_each_installer() {
        assert_eq!(
            directory_args(SetupKind::InnoSetup, "Baldur's Gate: 3", "baldurs-gate-3"),
            ["/DIR=C:\\Games\\Baldur's Gate 3"]
        );
        assert_eq!(
            directory_args(SetupKind::Nsis, "Hades II", "hades-ii"),
            ["/D=C:\\Games\\hades-ii"]
        );
        assert_eq!(
            directory_args(SetupKind::Nsis, "Celeste", "celeste"),
            ["/D=C:\\Games\\Celeste"]
        );
        assert!(directory_args(SetupKind::Other, "Foo", "foo").is_empty());
        assert_eq!(windows_dir_name("???"), "Game");
    }

    #[test]
    fn a_single_shortcut_target_is_obvious() {
        let c = |path: &str, from_shortcut: bool, score: i64| Candidate {
            path: path.into(),
            arguments: None,
            from_shortcut,
            size: 0,
            score,
        };
        assert_eq!(
            obvious(&[
                c("Games/Foo/Foo.exe", true, 120),
                c("Games/Foo/Tool.exe", false, 100)
            ])
            .map(|c| c.path.as_str()),
            Some("Games/Foo/Foo.exe")
        );
        assert!(
            obvious(&[
                c("Games/Foo/Foo.exe", true, 120),
                c("Games/Foo/Editor.exe", true, 110)
            ])
            .is_none()
        );
        assert!(
            obvious(&[
                c("Games/Foo/A.exe", false, 30),
                c("Games/Foo/B.exe", false, 20)
            ])
            .is_none()
        );
        assert!(obvious(&[]).is_none());
    }
}
