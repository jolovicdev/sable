//! Steam library scanning and export of Sable games as non-Steam shortcuts.

use std::collections::{HashMap, HashSet};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::records::MediaKind;
use sable_wine::runtime::{steam_library_folders, steam_roots};

use crate::model::{ImportReport, ImportedGame};
use crate::vdf::{self, Bin};

fn is_tool(name: &str, dir: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("proton")
        || n.starts_with("steam linux runtime")
        || n.starts_with("steamworks")
        || dir.starts_with("SteamLinuxRuntime")
        || dir == "Steamworks Shared"
}

fn playtimes(root: &Utf8Path) -> HashMap<String, (i64, Option<i64>)> {
    let latest = root
        .join("userdata")
        .read_dir_utf8()
        .into_iter()
        .flatten()
        .flatten()
        .map(|u| u.path().join("config/localconfig.vdf"))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
        .max()
        .map(|(_, p)| p);
    let Some(kv) = latest
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| vdf::parse_text(&t).ok())
    else {
        return HashMap::new();
    };
    kv.path(&["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"])
        .map(|apps| {
            apps.entries()
                .iter()
                .map(|(id, app)| {
                    let mins = app
                        .str("Playtime")
                        .and_then(|p| p.parse::<i64>().ok())
                        .unwrap_or(0);
                    let last = app
                        .str("LastPlayed")
                        .and_then(|p| p.parse::<i64>().ok())
                        .filter(|t| *t > 0);
                    (id.clone(), (mins * 60, last))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn library_art(root: &Utf8Path, appid: &str) -> Vec<(MediaKind, Utf8PathBuf)> {
    let cache = root.join("appcache/librarycache");
    [
        (MediaKind::Cover, "library_600x900.jpg"),
        (MediaKind::HeroBanner, "library_hero.jpg"),
        (MediaKind::Logo, "logo.png"),
    ]
    .into_iter()
    .filter_map(|(kind, file)| {
        [
            cache.join(format!("{appid}_{file}")),
            cache.join(appid).join(file),
        ]
        .into_iter()
        .find(|p| p.is_file())
        .map(|p| (kind, p))
    })
    .collect()
}

/// Installed Steam games across every library folder.
pub fn scan(home: &Utf8Path) -> ImportReport {
    let mut report = ImportReport::default();
    let mut seen = HashSet::new();
    for root in steam_roots(home) {
        let played = playtimes(&root);
        for library in steam_library_folders(&root) {
            let apps = library.join("steamapps");
            let Ok(entries) = apps.read_dir_utf8() else {
                continue;
            };
            let mut manifests: Vec<Utf8PathBuf> = entries
                .flatten()
                .map(|e| e.path().to_path_buf())
                .filter(|p| {
                    p.file_name()
                        .is_some_and(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"))
                })
                .collect();
            manifests.sort();
            for manifest in manifests {
                let kv = match std::fs::read_to_string(&manifest)
                    .map_err(|e| e.to_string())
                    .and_then(|t| vdf::parse_text(&t))
                {
                    Ok(kv) => kv,
                    Err(err) => {
                        report.warnings.push(format!("{manifest}: {err}"));
                        continue;
                    }
                };
                let Some(state) = kv.get("AppState") else {
                    continue;
                };
                let (Some(appid), Some(name), Some(dir)) = (
                    state.str("appid"),
                    state.str("name"),
                    state.str("installdir"),
                ) else {
                    continue;
                };
                if is_tool(name, dir) || !seen.insert(appid.to_string()) {
                    continue;
                }
                let flags: u32 = state
                    .str("StateFlags")
                    .and_then(|f| f.parse().ok())
                    .unwrap_or(0);
                let (playtime_seconds, last) = played.get(appid).copied().unwrap_or((0, None));
                report.games.push(ImportedGame {
                    title: name.into(),
                    slug: sable_core::text::slugify(name),
                    runner: "steam".into(),
                    platform: "steam".into(),
                    installed: flags & 4 != 0,
                    install_dir: Some(apps.join("common").join(dir)),
                    executable: Some(format!("steam://rungameid/{appid}")),
                    playtime_seconds,
                    last_played_at: last.or_else(|| {
                        state
                            .str("LastPlayed")
                            .and_then(|p| p.parse().ok())
                            .filter(|t: &i64| *t > 0)
                    }),
                    source: ("steam".into(), appid.into()),
                    media: library_art(&root, appid),
                    ..ImportedGame::default()
                });
            }
        }
    }
    report
}

#[derive(Clone, Debug)]
pub struct Shortcut {
    pub name: String,
    pub exe: Utf8PathBuf,
    pub start_dir: Utf8PathBuf,
    pub launch_options: String,
    pub icon: Option<Utf8PathBuf>,
    pub cover: Option<Utf8PathBuf>,
    pub hero: Option<Utf8PathBuf>,
    pub logo: Option<Utf8PathBuf>,
}

/// Steam's id for a non-Steam shortcut, used for grid artwork file names.
pub fn shortcut_appid(exe: &str, name: &str) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(exe.as_bytes());
    h.update(name.as_bytes());
    h.finalize() | 0x8000_0000
}

/// Adds or updates `shortcuts` in a user's `shortcuts.vdf`, keeping entries Sable did not create.
pub fn export_shortcuts(user_config: &Utf8Path, shortcuts: &[Shortcut]) -> Result<usize, String> {
    let path = user_config.join("shortcuts.vdf");
    let existing = match std::fs::read(&path) {
        Ok(bytes) => vdf::parse_binary(&bytes).map_err(|e| format!("{path}: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Bin::Map(vec![("shortcuts".into(), Bin::Map(Vec::new()))])
        }
        Err(e) => return Err(format!("{path}: {e}")),
    };
    let mut entries: Vec<Bin> = match existing.get("shortcuts") {
        Some(Bin::Map(items)) => items.iter().map(|(_, v)| v.clone()).collect(),
        _ => Vec::new(),
    };
    let grid = user_config.join("grid");
    for s in shortcuts {
        let exe = format!("\"{}\"", s.exe);
        let appid = shortcut_appid(&exe, &s.name);
        let icon = s
            .icon
            .as_ref()
            .map_or_else(String::new, ToString::to_string);
        let entry = Bin::Map(vec![
            ("appid".into(), Bin::Int(appid)),
            ("AppName".into(), Bin::Str(s.name.clone())),
            ("Exe".into(), Bin::Str(exe)),
            ("StartDir".into(), Bin::Str(format!("\"{}\"", s.start_dir))),
            ("icon".into(), Bin::Str(icon)),
            ("ShortcutPath".into(), Bin::Str(String::new())),
            ("LaunchOptions".into(), Bin::Str(s.launch_options.clone())),
            ("IsHidden".into(), Bin::Int(0)),
            ("AllowDesktopConfig".into(), Bin::Int(1)),
            ("AllowOverlay".into(), Bin::Int(1)),
            ("OpenVR".into(), Bin::Int(0)),
            ("Devkit".into(), Bin::Int(0)),
            ("DevkitGameID".into(), Bin::Str(String::new())),
            ("DevkitOverrideAppID".into(), Bin::Int(0)),
            ("LastPlayTime".into(), Bin::Int(0)),
            ("FlatpakAppID".into(), Bin::Str(String::new())),
            (
                "tags".into(),
                Bin::Map(vec![("0".into(), Bin::Str("Sable".into()))]),
            ),
        ]);
        match entries
            .iter_mut()
            .find(|e| matches!(e.get("appid"), Some(Bin::Int(id)) if *id == appid))
        {
            Some(slot) => *slot = entry,
            None => entries.push(entry),
        }
        for (src, suffix) in [(&s.cover, "p"), (&s.hero, "_hero"), (&s.logo, "_logo")] {
            if let Some(src) = src {
                std::fs::create_dir_all(&grid).map_err(|e| e.to_string())?;
                let ext = src.extension().unwrap_or("png");
                std::fs::copy(src, grid.join(format!("{appid}{suffix}.{ext}")))
                    .map_err(|e| format!("{src}: {e}"))?;
            }
        }
    }
    let root = Bin::Map(vec![(
        "shortcuts".into(),
        Bin::Map(
            entries
                .into_iter()
                .enumerate()
                .map(|(i, e)| (i.to_string(), e))
                .collect(),
        ),
    )]);
    let tmp = user_config.join("shortcuts.vdf.sable-tmp");
    std::fs::create_dir_all(user_config).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, vdf::write_binary(&root)).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(shortcuts.len())
}
