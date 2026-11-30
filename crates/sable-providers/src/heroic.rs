//! Read-only importer for Heroic Games Launcher (GOG, Epic via Legendary, Amazon via Nile).

use std::collections::{BTreeMap, HashMap};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::EnvOp;
use serde_json::Value;

use crate::model::{ImportReport, ImportedGame};
use crate::{json_arr as arr, json_str as s, read_json, xdg_dir};

fn split(v: Option<&str>) -> Vec<String> {
    v.and_then(|a| sable_installer::lutris::split_args(a).ok())
        .unwrap_or_default()
}

pub fn discover(home: &Utf8Path) -> Vec<Utf8PathBuf> {
    discover_in(&xdg_dir("XDG_CONFIG_HOME", home, ".config"), home)
}

pub fn discover_in(config: &Utf8Path, home: &Utf8Path) -> Vec<Utf8PathBuf> {
    [
        config.join("heroic"),
        home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic"),
    ]
    .into_iter()
    .filter(|p| p.is_dir())
    .collect()
}

fn titles(root: &Utf8Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    const FILES: &[&str] = &[
        "store_cache/gog_library.json",
        "gog_store/library.json",
        "store_cache/legendary_library.json",
        "store_cache/nile_library.json",
        "nile_config/nile/library.json",
    ];
    for file in FILES {
        let Some(doc) = read_json(&root.join(file)) else {
            continue;
        };
        let games = doc
            .get("games")
            .or_else(|| doc.get("library"))
            .unwrap_or(&doc);
        for g in arr(games) {
            let id = s(g, "app_name")
                .or_else(|| s(g, "appName"))
                .or_else(|| g.pointer("/product/id")?.as_str());
            let title = s(g, "title").or_else(|| g.pointer("/product/title")?.as_str());
            if let (Some(id), Some(title)) = (id, title) {
                out.insert(id.into(), title.into());
            }
        }
    }
    out
}

struct GameConfig {
    prefix: Option<Utf8PathBuf>,
    runtime: Option<(String, bool)>,
    env: BTreeMap<String, EnvOp>,
    args: Vec<String>,
}

fn game_config(root: &Utf8Path, app: &str) -> GameConfig {
    let doc = read_json(&root.join("GamesConfig").join(format!("{app}.json")));
    let cfg = doc.as_ref().and_then(|d| d.get(app));
    let mut env = BTreeMap::new();
    for key in ["enviromentOptions", "environmentOptions"] {
        for opt in cfg.and_then(|c| c.get(key)).map(arr).unwrap_or(&[]) {
            if let (Some(k), Some(v)) = (s(opt, "key"), s(opt, "value")) {
                env.insert(k.into(), EnvOp::set(v));
            }
        }
    }
    let prefix = cfg
        .and_then(|c| s(c, "winePrefix"))
        .filter(|v| !v.is_empty())
        .map(Utf8PathBuf::from);
    let runtime = cfg.and_then(|c| c.get("wineVersion")).and_then(|w| {
        Some((
            s(w, "name")?.trim_start_matches("Proton - ").into(),
            s(w, "type") == Some("proton"),
        ))
    });
    GameConfig {
        prefix,
        runtime,
        env,
        args: split(cfg.and_then(|c| s(c, "launcherArgs"))),
    }
}

fn playtimes(root: &Utf8Path) -> HashMap<String, (i64, Option<i64>)> {
    let Some(doc) = read_json(&root.join("store/timestamp.json")) else {
        return HashMap::new();
    };
    doc.as_object()
        .into_iter()
        .flatten()
        .map(|(app, v)| {
            let secs = v["totalPlayed"].as_i64().unwrap_or(0) * 60;
            (
                app.clone(),
                (secs, s(v, "lastPlayed").and_then(parse_iso8601)),
            )
        })
        .collect()
}

fn parse_iso8601(s: &str) -> Option<i64> {
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.trim_end_matches('Z').split(':');
    let (h, min) = (
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
    );
    let sec = t
        .next()
        .and_then(|s| s.split('.').next()?.parse::<i64>().ok())
        .unwrap_or(0);
    // Days from civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let (era, mp) = (y.div_euclid(400), (m + 9) % 12);
    let yoe = y - era * 400;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + day - 719_469;
    Some(days * 86_400 + h * 3600 + min * 60 + sec)
}

fn gog_play_task(dir: &Utf8Path, app: &str) -> Option<(String, Vec<String>, Option<Utf8PathBuf>)> {
    let info = read_json(&dir.join(format!("goggame-{app}.info")))?;
    let tasks = arr(&info["playTasks"]);
    let task = tasks
        .iter()
        .find(|t| t["isPrimary"].as_bool() == Some(true))
        .or_else(|| tasks.first())?;
    let path = s(task, "path")?.replace('\\', "/");
    let wd = s(task, "workingDir").map(|w| dir.join(w.replace('\\', "/")));
    Some((path, split(s(task, "arguments")), wd))
}

pub fn import(root: &Utf8Path) -> ImportReport {
    let mut report = ImportReport::default();
    let (titles, played) = (titles(root), playtimes(root));
    let mut push = |prov: &str,
                    app: &str,
                    title: String,
                    dir: Utf8PathBuf,
                    plat: &str,
                    exe,
                    mut args: Vec<String>,
                    wd| {
        let cfg = game_config(root, app);
        args.extend(cfg.args);
        let linux = plat.eq_ignore_ascii_case("linux");
        let runner = if linux {
            "linux-native"
        } else if matches!(cfg.runtime, Some((_, false))) {
            "wine"
        } else {
            "proton-umu"
        };
        let (playtime_seconds, last_played_at) = played.get(app).copied().unwrap_or((0, None));
        report.games.push(ImportedGame {
            slug: sable_core::text::slugify(&title),
            title,
            runner: runner.into(),
            platform: if linux { "linux" } else { "windows" }.into(),
            installed: true,
            executable: exe,
            args,
            working_dir: wd,
            prefix: cfg.prefix,
            runtime: cfg.runtime.map(|(n, _)| n),
            playtime_seconds,
            last_played_at,
            env: cfg.env,
            source: (prov.into(), app.into()),
            install_dir: Some(dir),
            ..ImportedGame::default()
        });
    };

    if let Some(doc) = read_json(&root.join("gog_store/installed.json")) {
        for g in arr(&doc["installed"]) {
            if g["is_dlc"].as_bool() == Some(true) {
                continue;
            }
            let (Some(app), Some(path)) = (s(g, "appName"), s(g, "install_path")) else {
                report
                    .warnings
                    .push("GOG entry without appName or install_path".into());
                continue;
            };
            let dir = Utf8PathBuf::from(path);
            let (exe, args, wd) = match gog_play_task(&dir, app) {
                Some((p, a, w)) => (Some(p), a, w),
                None => (
                    s(g, "executable")
                        .filter(|v| !v.is_empty())
                        .map(str::to_string),
                    Vec::new(),
                    None,
                ),
            };
            let title = titles
                .get(app)
                .cloned()
                .unwrap_or_else(|| dir.file_name().unwrap_or(app).into());
            push(
                "gog",
                app,
                title,
                dir,
                s(g, "platform").unwrap_or("windows"),
                exe,
                args,
                wd,
            );
        }
    }

    if let Some(doc) = read_json(&root.join("legendaryConfig/legendary/installed.json")) {
        for (app, g) in doc.as_object().into_iter().flatten() {
            let Some(path) = s(g, "install_path") else {
                continue;
            };
            let title = s(g, "title")
                .map(str::to_string)
                .or_else(|| titles.get(app).cloned())
                .unwrap_or_else(|| app.clone());
            let exe = s(g, "executable").map(|e| e.replace('\\', "/"));
            let plat = s(g, "platform").unwrap_or("Windows");
            push(
                "epic",
                app,
                title,
                path.into(),
                plat,
                exe,
                split(s(g, "launch_parameters")),
                None,
            );
        }
    }

    if let Some(doc) = read_json(&root.join("nile_config/nile/installed.json")) {
        for g in arr(&doc) {
            let (Some(app), Some(path)) = (s(g, "id"), s(g, "path")) else {
                continue;
            };
            let dir = Utf8PathBuf::from(path);
            let fuel = read_json(&dir.join("fuel.json"));
            let exe = fuel
                .as_ref()
                .and_then(|f| f.pointer("/Main/Command")?.as_str())
                .map(|e| e.replace('\\', "/"));
            let args = fuel
                .as_ref()
                .and_then(|f| f.pointer("/Main/Args"))
                .map(arr)
                .unwrap_or(&[])
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let title = titles
                .get(app)
                .cloned()
                .unwrap_or_else(|| dir.file_name().unwrap_or(app).into());
            push("amazon", app, title, dir, "windows", exe, args, None);
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates_convert_to_epoch() {
        assert_eq!(parse_iso8601("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(parse_iso8601("2024-02-29T12:34:56Z"), Some(1_709_210_096));
        assert_eq!(parse_iso8601("nonsense"), None);
    }
}
