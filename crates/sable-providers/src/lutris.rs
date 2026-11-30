//! Read-only importer for Lutris libraries (`pga.db`, YAML configs, custom artwork).

use std::collections::{BTreeMap, HashMap};

use camino::{Utf8Path, Utf8PathBuf};
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};
use sable_core::EnvOp;
use sable_core::records::MediaKind;
use sable_installer::lutris::{map_runner, split_args};
use sable_installer::yaml::{self, Node};

use crate::model::{ImportReport, ImportedGame};
use crate::xdg_dir;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LutrisRoot {
    pub db: Utf8PathBuf,
    pub config: Utf8PathBuf,
    pub data: Utf8PathBuf,
    pub cache: Utf8PathBuf,
    pub icons: Utf8PathBuf,
}

impl LutrisRoot {
    pub fn from_dirs(
        config_home: Utf8PathBuf,
        data_home: Utf8PathBuf,
        cache_home: Utf8PathBuf,
    ) -> Option<Self> {
        let data = data_home.join("lutris");
        let db = data.join("pga.db");
        if !db.is_file() {
            return None;
        }
        let cfg = config_home.join("lutris");
        let config = if cfg.is_dir() { cfg } else { data.clone() };
        let icons = data_home.join("icons/hicolor/128x128/apps");
        Some(Self {
            db,
            config,
            icons,
            data,
            cache: cache_home.join("lutris"),
        })
    }

    pub fn discover(home: &Utf8Path) -> Vec<Self> {
        let fp = home.join(".var/app/net.lutris.Lutris");
        let native = Self::from_dirs(
            xdg_dir("XDG_CONFIG_HOME", home, ".config"),
            xdg_dir("XDG_DATA_HOME", home, ".local/share"),
            xdg_dir("XDG_CACHE_HOME", home, ".cache"),
        );
        let flatpak = Self::from_dirs(fp.join("config"), fp.join("data"), fp.join("cache"));
        [native, flatpak].into_iter().flatten().collect()
    }
}

struct Row {
    id: i64,
    name: String,
    slug: String,
    runner: Option<String>,
    platform: Option<String>,
    directory: Option<String>,
    installed: bool,
    installed_at: Option<i64>,
    lastplayed: Option<i64>,
    year: Option<i64>,
    configpath: Option<String>,
    playtime_hours: Option<f64>,
    service: Option<String>,
    service_id: Option<String>,
}

fn read_rows(conn: &Connection) -> rusqlite::Result<Vec<Row>> {
    let mut stmt = conn.prepare("PRAGMA table_info(games)")?;
    let have: Vec<String> = stmt
        .query_map([], |r| r.get(1))?
        .collect::<Result<_, _>>()?;
    let cols = [
        "runner",
        "platform",
        "directory",
        "installed",
        "installed_at",
        "lastplayed",
        "year",
        "configpath",
        "playtime",
        "service",
        "service_id",
    ]
    .map(|c| {
        if have.iter().any(|h| h == c) {
            c.into()
        } else {
            format!("NULL AS {c}")
        }
    })
    .join(", ");
    let mut stmt = conn.prepare(&format!("SELECT id, name, slug, {cols} FROM games"))?;
    let rows = stmt.query_map([], |r| {
        let text = |i| -> rusqlite::Result<Option<String>> {
            Ok(match r.get::<_, Value>(i)? {
                Value::Text(s) => Some(s),
                Value::Integer(n) => Some(n.to_string()),
                Value::Real(f) => Some(f.to_string()),
                _ => None,
            })
        };
        let real = |i| -> rusqlite::Result<Option<f64>> {
            Ok(match r.get::<_, Value>(i)? {
                Value::Integer(n) => Some(n as f64),
                Value::Real(f) => Some(f),
                Value::Text(s) => s.trim().parse().ok(),
                _ => None,
            })
        };
        let int = |i| real(i).map(|o| o.map(|f| f as i64));
        Ok(Row {
            id: r.get(0)?,
            name: text(1)?.unwrap_or_default(),
            slug: text(2)?.unwrap_or_default(),
            runner: text(3)?,
            platform: text(4)?,
            directory: text(5)?,
            installed: int(6)?.unwrap_or(0) != 0,
            installed_at: int(7)?,
            lastplayed: int(8)?,
            year: int(9)?,
            configpath: text(10)?,
            playtime_hours: real(11)?,
            service: text(12)?,
            service_id: text(13)?,
        })
    })?;
    rows.collect()
}

fn categories(conn: &Connection) -> HashMap<i64, Vec<String>> {
    let mut out: HashMap<i64, Vec<String>> = HashMap::new();
    let sql = "SELECT gc.game_id, c.name FROM games_categories gc JOIN categories c ON c.id = gc.category_id";
    let Ok(mut stmt) = conn.prepare(sql) else {
        return out;
    };
    if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
        for (game, name) in rows.flatten() {
            out.entry(game).or_default().push(name);
        }
    }
    out
}

fn read_yaml(path: &Utf8Path) -> Option<Node> {
    yaml::parse(&std::fs::read_to_string(path).ok()?).ok()
}

fn nonempty(node: Option<&Node>, key: &str) -> Option<String> {
    node?
        .str_at(key)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn media(root: &LutrisRoot, slug: &str) -> Vec<(MediaKind, Utf8PathBuf)> {
    let mut out = Vec::new();
    for (kind, dir) in [
        (MediaKind::Cover, "coverart"),
        (MediaKind::HeroBanner, "banners"),
    ] {
        let hit = [&root.data, &root.cache]
            .into_iter()
            .flat_map(|b| ["jpg", "png"].map(|ext| b.join(dir).join(format!("{slug}.{ext}"))))
            .find(|p| p.is_file());
        if let Some(p) = hit {
            out.push((kind, p));
        }
    }
    let icon = root.icons.join(format!("lutris_{slug}.png"));
    if icon.is_file() {
        out.push((MediaKind::Icon, icon));
    }
    out
}

fn convert(
    root: &LutrisRoot,
    row: &Row,
    cats: &[String],
    runners: &HashMap<String, Node>,
) -> Result<ImportedGame, String> {
    let lr = row.runner.as_deref().unwrap_or_default();
    let cfg = row
        .configpath
        .as_deref()
        .and_then(|c| read_yaml(&root.config.join("games").join(format!("{c}.yml"))));
    let game = cfg.as_ref().and_then(|c| c.get("game"));
    let defaults = runners.get(lr);

    let mut runtime = nonempty(cfg.as_ref().and_then(|c| c.get(lr)), "version")
        .or_else(|| nonempty(defaults.and_then(|r| r.get(lr)), "version"));
    let runner = match lr {
        "wine" => match &runtime {
            Some(v)
                if !v.to_ascii_lowercase().contains("proton")
                    && !v.to_ascii_lowercase().contains("umu") =>
            {
                "wine".into()
            }
            _ => "proton-umu".into(),
        },
        other => map_runner(other)
            .ok_or_else(|| format!("{}: unsupported Lutris runner {other:?}", row.name))?,
    };
    if runtime
        .as_deref()
        .is_some_and(|v| v.to_ascii_lowercase().contains("latest"))
    {
        runtime = None;
    }

    let mut env = BTreeMap::new();
    for src in [defaults, cfg.as_ref()].into_iter().flatten() {
        if let Some(e) = src.get("system").and_then(|s| s.get("env")) {
            for (k, v) in e.entries() {
                env.insert(k.clone(), EnvOp::set(v.as_str().unwrap_or_default()));
            }
        }
    }

    let executable = ["exe", "main_file", "iso", "path"]
        .into_iter()
        .find_map(|k| nonempty(game, k));
    let args = match nonempty(game, "args") {
        Some(a) => split_args(&a).map_err(|e| format!("{}: {e}", row.name))?,
        None => Vec::new(),
    };
    let source = match (&row.service, &row.service_id) {
        (Some(svc), Some(id)) if !svc.is_empty() && !id.is_empty() => {
            let p = match svc.as_str() {
                "egs" => "epic",
                "humblebundle" => "humble",
                other => other,
            };
            (p.into(), id.clone())
        }
        _ => ("lutris-import".into(), row.slug.clone()),
    };
    let platform = match row.platform.as_deref() {
        Some(p) if !p.is_empty() => p.to_ascii_lowercase(),
        _ if runner.contains("proton") || runner == "wine" => "windows".into(),
        _ => "linux".into(),
    };
    let categories = cats
        .iter()
        .filter(|c| !matches!(c.as_str(), "favorite" | ".hidden" | "all"))
        .cloned()
        .collect();
    Ok(ImportedGame {
        title: row.name.clone(),
        slug: row.slug.clone(),
        runner,
        platform,
        installed: row.installed,
        install_dir: row
            .directory
            .clone()
            .filter(|d| !d.is_empty())
            .map(Utf8PathBuf::from),
        executable,
        args,
        working_dir: nonempty(game, "working_dir").map(Utf8PathBuf::from),
        prefix: nonempty(game, "prefix").map(Utf8PathBuf::from),
        win32: nonempty(game, "arch").as_deref() == Some("win32"),
        runtime,
        playtime_seconds: row
            .playtime_hours
            .map_or(0, |h| (h * 3600.0).round() as i64),
        last_played_at: row.lastplayed.filter(|t| *t > 0),
        installed_at: row.installed_at.filter(|t| *t > 0),
        release_year: row
            .year
            .and_then(|y| i32::try_from(y).ok())
            .filter(|y| *y > 0),
        favorite: cats.iter().any(|c| c == "favorite"),
        hidden: cats.iter().any(|c| c == ".hidden"),
        categories,
        env,
        source,
        media: media(root, &row.slug),
    })
}

/// Imports every game from one Lutris installation without modifying it.
pub fn import(root: &LutrisRoot) -> Result<ImportReport, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(format!("file:{}?mode=ro", root.db), flags)
        .map_err(|e| format!("{}: {e}", root.db))?;
    let rows = read_rows(&conn).map_err(|e| format!("{}: {e}", root.db))?;
    let cats = categories(&conn);
    drop(conn);

    let runners: HashMap<String, Node> = root
        .config
        .join("runners")
        .read_dir_utf8()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            (p.extension() == Some("yml"))
                .then(|| Some((p.file_stem()?.to_string(), read_yaml(p)?)))
                .flatten()
        })
        .collect();

    let mut report = ImportReport::default();
    for row in &rows {
        if row.slug.is_empty() {
            report
                .warnings
                .push(format!("game #{} has no slug", row.id));
            continue;
        }
        let c = cats.get(&row.id).map_or(&[][..], Vec::as_slice);
        match convert(root, row, c, &runners) {
            Ok(game) => report.games.push(game),
            Err(err) => report.warnings.push(err),
        }
    }
    Ok(report)
}
