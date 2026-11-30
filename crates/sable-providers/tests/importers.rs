#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::EnvOp;
use sable_core::records::MediaKind;
use sable_providers::lutris::{self, LutrisRoot};
use sable_providers::{heroic, steam, vdf};
use sha2::Digest;

/// Tables exactly as `lutris/database/schema.py` creates them.
const LUTRIS_SCHEMA: &str = "
CREATE TABLE games (id INTEGER PRIMARY KEY, name TEXT, sortname TEXT, slug TEXT, installer_slug TEXT, parent_slug TEXT, platform TEXT, runner TEXT, executable TEXT, directory TEXT, updated DATETIME, lastplayed INTEGER, installed INTEGER, installed_at INTEGER, year INTEGER, configpath TEXT, has_custom_banner INTEGER, has_custom_icon INTEGER, has_custom_coverart_big INTEGER, playtime REAL, service TEXT, service_id TEXT, discord_id TEXT);
CREATE TABLE service_games (id INTEGER PRIMARY KEY, service TEXT, appid TEXT, name TEXT, slug TEXT, icon TEXT, logo TEXT, url TEXT, details TEXT, lutris_slug TEXT);
CREATE TABLE sources (id INTEGER PRIMARY KEY, uri TEXT UNIQUE);
CREATE TABLE categories (id INTEGER PRIMARY KEY, name TEXT UNIQUE);
CREATE TABLE games_categories (game_id INTEGER, category_id INTEGER);
CREATE TABLE saved_searches (id INTEGER PRIMARY KEY, name TEXT UNIQUE, search TEXT);
";

fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap();
    (d, p)
}

/// `(mtime, sha256)` of every file below `root`.
fn fingerprint(root: &Utf8Path) -> BTreeMap<Utf8PathBuf, (std::time::SystemTime, String)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = dir.read_dir_utf8() else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path().to_path_buf();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                let hash = format!("{:x}", sha2::Sha256::digest(std::fs::read(&p).unwrap()));
                out.insert(p, (meta.modified().unwrap(), hash));
            }
        }
    }
    out
}

fn build_lutris(home: &Utf8Path) -> LutrisRoot {
    let data = home.join(".local/share/lutris");
    for d in ["games", "runners", "coverart", "banners"] {
        std::fs::create_dir_all(data.join(d)).unwrap();
    }
    let conn = rusqlite::Connection::open(data.join("pga.db")).unwrap();
    conn.execute_batch(LUTRIS_SCHEMA).unwrap();
    conn.execute_batch(
        "INSERT INTO games (id, name, sortname, slug, platform, runner, directory, lastplayed, installed, installed_at, year, configpath, playtime, service, service_id)
         VALUES (1, 'Sekiro', '', 'sekiro', 'Windows', 'wine', '/home/u/Games/sekiro', 1796057814, 1, 1796000000, 2019, 'sekiro-setup-1796057367', 0.0710578322694447, '', ''),
                (2, 'The Witcher', '', 'the-witcher', 'Windows', 'wine', '/home/u/Games/the-witcher', 1700000000, 1, 1690000000, 2007, 'the-witcher-1', 12.5, 'gog', '1207658924'),
                (3, 'Super Tux', '', 'supertux', 'Linux', 'linux', '/opt/supertux', NULL, 1, NULL, '2010', 'supertux-2', '1.5', NULL, NULL),
                (4, 'Metroid Prime', '', 'metroid-prime', 'Nintendo GameCube', 'dolphin', '', 0, 0, NULL, 2002, 'metroid-prime-3', 0, NULL, NULL),
                (5, 'Amiga Thing', '', 'amiga-thing', 'Amiga', 'fsuae', '', NULL, 1, NULL, NULL, NULL, 0, NULL, NULL);
         INSERT INTO categories (id, name) VALUES (1, 'favorite'), (2, 'Souls-like'), (3, '.hidden');
         INSERT INTO games_categories (game_id, category_id) VALUES (1, 1), (1, 2), (4, 3);",
    )
    .unwrap();
    drop(conn);
    std::fs::write(
        data.join("games/sekiro-setup-1796057367.yml"),
        "game:\n  exe: /home/u/Games/sekiro/drive_c/Games/Sekiro - Shadows Die Twice/sekiro.exe\n  prefix: /home/u/Games/sekiro\ngame_slug: sekiro\nname: Sekiro\nslug: sekiro-setup\nsystem:\n  env:\n    DXVK_FILTER_DEVICE_NAME: NVIDIA\n    LC_ALL: ''\nversion: Setup file\n",
    )
    .unwrap();
    std::fs::write(
        data.join("games/the-witcher-1.yml"),
        "game:\n  exe: drive_c/GOG Games/The Witcher/System/witcher.exe\n  prefix: /home/u/Games/the-witcher\n  args: -windowed \"-name Geralt\"\n  arch: win32\nwine:\n  version: wine-10.0-staging-amd64\n",
    )
    .unwrap();
    std::fs::write(
        data.join("games/supertux-2.yml"),
        "game:\n  exe: bin/supertux2\n  working_dir: /opt/supertux\n",
    )
    .unwrap();
    std::fs::write(
        data.join("games/metroid-prime-3.yml"),
        "game:\n  main_file: /roms/gc/metroid.rvz\n",
    )
    .unwrap();
    std::fs::write(
        data.join("runners/wine.yml"),
        "wine:\n  version: GE-Proton (Latest)\nsystem:\n  env:\n    DXVK_HUD: compiler\n",
    )
    .unwrap();
    std::fs::write(data.join("coverart/sekiro.jpg"), b"\xff\xd8jpeg").unwrap();
    std::fs::write(data.join("banners/the-witcher.png"), b"\x89PNG").unwrap();
    LutrisRoot::from_dirs(
        home.join(".config"),
        home.join(".local/share"),
        home.join(".cache"),
    )
    .unwrap()
}

/// Files Lutris owns for its library (the database, configs and artwork), not its runtimes.
fn library_fingerprint(data: &Utf8Path) -> BTreeMap<Utf8PathBuf, (std::time::SystemTime, String)> {
    let mut out = fingerprint(&data.join("games"));
    for dir in ["runners", "banners", "coverart"] {
        out.extend(
            fingerprint(&data.join(dir))
                .into_iter()
                .filter(|(p, _)| p.extension() == Some("yml") || dir != "runners"),
        );
    }
    for file in ["pga.db", "pga.db-journal", "pga.db-wal", "lutris.conf"] {
        let p = data.join(file);
        if let Ok(meta) = std::fs::metadata(&p) {
            let hash = format!("{:x}", sha2::Sha256::digest(std::fs::read(&p).unwrap()));
            out.insert(p, (meta.modified().unwrap(), hash));
        }
    }
    out
}

#[test]
fn lutris_library_imports_without_touching_source_files() {
    let (_d, home) = temp();
    let root = build_lutris(&home);
    assert_eq!(
        root.config,
        home.join(".local/share/lutris"),
        "config dir falls back to the data dir"
    );
    let before = fingerprint(&home.join(".local/share/lutris"));

    let report = lutris::import(&root).unwrap();
    assert_eq!(report.games.len(), 4, "{:?}", report.warnings);
    assert_eq!(report.warnings.len(), 1);
    assert!(report.warnings[0].contains("fsuae"));
    let by_slug: BTreeMap<_, _> = report.games.iter().map(|g| (g.slug.as_str(), g)).collect();

    let sekiro = by_slug["sekiro"];
    assert_eq!(sekiro.runner, "proton-umu");
    assert_eq!(sekiro.runtime, None);
    assert_eq!(sekiro.platform, "windows");
    assert_eq!(sekiro.playtime_seconds, 256);
    assert_eq!(sekiro.last_played_at, Some(1_796_057_814));
    assert_eq!(sekiro.installed_at, Some(1_796_000_000));
    assert_eq!(sekiro.release_year, Some(2019));
    assert_eq!(
        sekiro.prefix.as_deref(),
        Some(Utf8Path::new("/home/u/Games/sekiro"))
    );
    assert_eq!(
        sekiro.executable.as_deref(),
        Some("/home/u/Games/sekiro/drive_c/Games/Sekiro - Shadows Die Twice/sekiro.exe")
    );
    assert!(sekiro.favorite);
    assert!(!sekiro.hidden);
    assert_eq!(sekiro.categories, ["Souls-like"]);
    assert_eq!(sekiro.env["DXVK_FILTER_DEVICE_NAME"], EnvOp::set("NVIDIA"));
    assert_eq!(sekiro.env["LC_ALL"], EnvOp::set(""));
    assert_eq!(
        sekiro.env["DXVK_HUD"],
        EnvOp::set("compiler"),
        "runner-level env is inherited"
    );
    assert_eq!(
        sekiro.source,
        ("lutris-import".to_string(), "sekiro".to_string())
    );
    assert_eq!(
        sekiro.media,
        vec![(
            MediaKind::Cover,
            home.join(".local/share/lutris/coverart/sekiro.jpg")
        )]
    );

    let witcher = by_slug["the-witcher"];
    assert_eq!(witcher.runner, "wine");
    assert_eq!(witcher.runtime.as_deref(), Some("wine-10.0-staging-amd64"));
    assert_eq!(witcher.args, ["-windowed", "-name Geralt"]);
    assert!(witcher.win32);
    assert_eq!(witcher.playtime_seconds, 45_000);
    assert_eq!(
        witcher.source,
        ("gog".to_string(), "1207658924".to_string())
    );
    assert_eq!(witcher.media[0].0, MediaKind::HeroBanner);

    let tux = by_slug["supertux"];
    assert_eq!(tux.runner, "linux-native");
    assert_eq!(
        tux.working_dir.as_deref(),
        Some(Utf8Path::new("/opt/supertux"))
    );
    assert_eq!(tux.last_played_at, None);
    assert_eq!(tux.release_year, Some(2010), "text-typed year column");
    assert_eq!(tux.playtime_seconds, 5400, "text-typed playtime column");

    let prime = by_slug["metroid-prime"];
    assert_eq!(prime.runner, "emulator:dolphin");
    assert!(!prime.installed);
    assert!(prime.hidden);
    assert_eq!(prime.executable.as_deref(), Some("/roms/gc/metroid.rvz"));
    assert_eq!(prime.install_dir, None);

    assert_eq!(
        before,
        fingerprint(&home.join(".local/share/lutris")),
        "Lutris files were modified"
    );
    assert!(!home.join(".local/share/lutris/pga.db-journal").exists());
}

/// Imports every Lutris installation on this machine and checks nothing was modified.
#[test]
fn real_lutris_installations_stay_untouched() {
    let Some(home) = std::env::var("HOME").ok().map(Utf8PathBuf::from) else {
        return;
    };
    for root in LutrisRoot::discover(&home) {
        let before = library_fingerprint(root.db.parent().unwrap());
        let report = lutris::import(&root).unwrap();
        for game in &report.games {
            assert!(!game.title.is_empty());
            assert!(!game.runner.is_empty());
        }
        assert_eq!(
            before,
            library_fingerprint(root.db.parent().unwrap()),
            "{} changed",
            root.db
        );
        eprintln!(
            "{}: {} games, {} warnings",
            root.db,
            report.games.len(),
            report.warnings.len()
        );
    }
}

#[test]
fn heroic_libraries_import() {
    let (_d, home) = temp();
    let heroic_root = home.join(".config/heroic");
    let gog_install = home.join("Games/Heroic/Witcher");
    std::fs::create_dir_all(&gog_install).unwrap();
    std::fs::write(
        gog_install.join("goggame-1207658924.info"),
        r#"{"playTasks":[{"isPrimary":true,"path":"System\\witcher.exe","arguments":"-dx11","workingDir":"System"}]}"#,
    )
    .unwrap();
    let write = |rel: &str, body: serde_json::Value| {
        let p = heroic_root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, serde_json::to_vec(&body).unwrap()).unwrap();
    };
    write(
        "gog_store/installed.json",
        serde_json::json!({"installed": [
            {"appName": "1207658924", "install_path": gog_install, "platform": "windows", "is_dlc": false},
            {"appName": "999", "install_path": "/x", "platform": "windows", "is_dlc": true}
        ]}),
    );
    write(
        "store_cache/gog_library.json",
        serde_json::json!({"games": [{"app_name": "1207658924", "title": "The Witcher: Enhanced Edition"}]}),
    );
    write(
        "legendaryConfig/legendary/installed.json",
        serde_json::json!({
            "Fortnite": {"app_name": "Fortnite", "title": "Hades", "install_path": "/games/hades", "executable": "x64\\Hades.exe", "launch_parameters": "-vulkan", "platform": "Windows"}
        }),
    );
    write(
        "GamesConfig/1207658924.json",
        serde_json::json!({"1207658924": {
            "winePrefix": "/pfx/witcher",
            "wineVersion": {"name": "Proton - GE-Proton9-27", "type": "proton", "bin": "/x/proton"},
            "enviromentOptions": [{"key": "DXVK_ASYNC", "value": "1"}],
            "launcherArgs": "-skipintro"
        }}),
    );
    write(
        "store/timestamp.json",
        serde_json::json!({"1207658924": {"totalPlayed": 90, "lastPlayed": "2024-02-29T12:34:56.000Z"}}),
    );

    let roots = heroic::discover_in(&home.join(".config"), &home);
    assert_eq!(roots, vec![heroic_root.clone()]);
    let report = heroic::import(&heroic_root);
    assert_eq!(report.games.len(), 2);
    let witcher = report.games.iter().find(|g| g.source.0 == "gog").unwrap();
    assert_eq!(witcher.title, "The Witcher: Enhanced Edition");
    assert_eq!(witcher.runner, "proton-umu");
    assert_eq!(witcher.runtime.as_deref(), Some("GE-Proton9-27"));
    assert_eq!(witcher.executable.as_deref(), Some("System/witcher.exe"));
    assert_eq!(witcher.args, ["-dx11", "-skipintro"]);
    assert_eq!(witcher.working_dir, Some(gog_install.join("System")));
    assert_eq!(
        witcher.prefix.as_deref(),
        Some(Utf8Path::new("/pfx/witcher"))
    );
    assert_eq!(witcher.env["DXVK_ASYNC"], EnvOp::set("1"));
    assert_eq!(witcher.playtime_seconds, 5400);
    assert_eq!(witcher.last_played_at, Some(1_709_210_096));
    let epic = report.games.iter().find(|g| g.source.0 == "epic").unwrap();
    assert_eq!(epic.executable.as_deref(), Some("x64/Hades.exe"));
    assert_eq!(epic.args, ["-vulkan"]);
}

#[test]
fn steam_libraries_scan_and_shortcuts_export() {
    let (_d, home) = temp();
    let steam_root = home.join(".steam/debian-installation");
    let second = home.join("SteamLibrary");
    std::fs::create_dir_all(steam_root.join("steamapps/common")).unwrap();
    std::fs::create_dir_all(second.join("steamapps")).unwrap();
    std::fs::create_dir_all(home.join(".steam")).unwrap();
    std::os::unix::fs::symlink(&steam_root, home.join(".steam/root")).unwrap();
    std::fs::write(
        steam_root.join("steamapps/libraryfolders.vdf"),
        format!("\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{steam_root}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{second}\"\n\t}}\n}}\n"),
    )
    .unwrap();
    let acf = |id: &str, name: &str, dir: &str, flags: u32| {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"installdir\"\t\t\"{dir}\"\n}}\n"
        )
    };
    std::fs::write(
        steam_root.join("steamapps/appmanifest_292030.acf"),
        acf("292030", "The Witcher 3: Wild Hunt", "The Witcher 3", 4),
    )
    .unwrap();
    std::fs::write(
        steam_root.join("steamapps/appmanifest_1493710.acf"),
        acf("1493710", "Proton Experimental", "Proton - Experimental", 4),
    )
    .unwrap();
    std::fs::write(
        second.join("steamapps/appmanifest_2358720.acf"),
        acf("2358720", "Black Myth: Wukong", "BlackMythWukong", 1026),
    )
    .unwrap();
    let user = steam_root.join("userdata/12345/config");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(
        user.join("localconfig.vdf"),
        "\"UserLocalConfigStore\"\n{\n\"Software\"\n{\n\"Valve\"\n{\n\"Steam\"\n{\n\"apps\"\n{\n\"292030\"\n{\n\"LastPlayed\"\t\"1700000000\"\n\"Playtime\"\t\"6000\"\n}\n}\n}\n}\n}\n}\n",
    )
    .unwrap();
    std::fs::create_dir_all(steam_root.join("appcache/librarycache/292030")).unwrap();
    std::fs::write(
        steam_root.join("appcache/librarycache/292030/library_600x900.jpg"),
        b"jpg",
    )
    .unwrap();

    let report = steam::scan(&home);
    assert_eq!(report.games.len(), 2, "{:?}", report.games);
    let w3 = report
        .games
        .iter()
        .find(|g| g.source.1 == "292030")
        .unwrap();
    assert_eq!(w3.runner, "steam");
    assert!(w3.installed);
    assert_eq!(w3.playtime_seconds, 360_000);
    assert_eq!(w3.last_played_at, Some(1_700_000_000));
    assert_eq!(
        w3.install_dir,
        Some(
            steam_root
                .canonicalize_utf8()
                .unwrap()
                .join("steamapps/common/The Witcher 3")
        )
    );
    assert_eq!(w3.media[0].0, MediaKind::Cover);
    let wukong = report
        .games
        .iter()
        .find(|g| g.source.1 == "2358720")
        .unwrap();
    assert!(!wukong.installed, "StateFlags without the installed bit");

    // Existing shortcuts survive; Sable's entry is added once and updated on re-export.
    let existing = vdf::Bin::Map(vec![(
        "shortcuts".into(),
        vdf::Bin::Map(vec![(
            "0".into(),
            vdf::Bin::Map(vec![
                ("appid".into(), vdf::Bin::Int(0x8000_0001)),
                ("AppName".into(), vdf::Bin::Str("User Thing".into())),
            ]),
        )]),
    )]);
    std::fs::write(user.join("shortcuts.vdf"), vdf::write_binary(&existing)).unwrap();
    let cover = home.join("cover.png");
    std::fs::write(&cover, b"png").unwrap();
    let shortcut = steam::Shortcut {
        name: "Sekiro".into(),
        exe: "/usr/bin/sable-cli".into(),
        start_dir: "/home/u".into(),
        launch_options: "launch sekiro --wait".into(),
        icon: None,
        cover: Some(cover),
        hero: None,
        logo: None,
    };
    steam::export_shortcuts(&user, std::slice::from_ref(&shortcut)).unwrap();
    steam::export_shortcuts(&user, &[shortcut]).unwrap();
    let parsed = vdf::parse_binary(&std::fs::read(user.join("shortcuts.vdf")).unwrap()).unwrap();
    let vdf::Bin::Map(items) = parsed.get("shortcuts").unwrap() else {
        panic!()
    };
    assert_eq!(items.len(), 2);
    let appid = steam::shortcut_appid("\"/usr/bin/sable-cli\"", "Sekiro");
    assert_eq!(items[1].1.get("appid"), Some(&vdf::Bin::Int(appid)));
    assert_eq!(
        items[1].1.get("LaunchOptions"),
        Some(&vdf::Bin::Str("launch sekiro --wait".into()))
    );
    assert!(user.join(format!("grid/{appid}p.png")).is_file());
}
