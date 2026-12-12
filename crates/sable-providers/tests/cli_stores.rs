//! Epic (legendary) and Amazon (nile) adapters against stand-in executables.
//!
//! The stand-ins print output in the shape the real tools produce
//! (legendary 0.21: `list --json` is `vars(Game)` per game; nile keeps
//! `library.json` with `product.id` and `product.title`) and record the
//! arguments they were called with.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use camino::{Utf8Path, Utf8PathBuf};
use sable_providers::cli_stores::{Legendary, Nile, find_tool};
use sable_providers::store::{InstalledLaunch, StoreInstall, StoreProvider};

/// Tests in this file write executables and run them. A test that forks while another
/// still holds a freshly written script open makes exec fail with "Text file busy", so
/// they run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap();
    (d, p)
}

fn script(path: &Utf8Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn legendary_library_auth_and_install_commands() {
    let _serial = SERIAL.lock().await;
    let (_d, root) = temp();
    let tools = root.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let log = root.join("argv.log");
    let list = serde_json::json!([
        {
            "app_name": "Fortnite", "app_title": "Fortnite", "asset_infos": {}, "base_urls": [],
            "metadata": {
                "keyImages": [{"type": "DieselGameBox", "url": "https://wide"}, {"type": "DieselGameBoxTall", "url": "https://tall.jpg"}],
                "releaseInfo": [{"platform": ["Windows", "Mac"]}]
            },
            "dlcs": []
        },
        {"app_name": "Sugar", "app_title": "Hades", "asset_infos": {}, "base_urls": [], "metadata": {"keyImages": []}, "dlcs": []}
    ]);
    script(
        &tools.join("legendary"),
        &format!(
            "echo \"$@\" >> {log}\ncase \"$1\" in list) cat <<'JSON'\n{list}\nJSON\n;; esac\n"
        ),
    );
    let program = find_tool("legendary", &tools).unwrap();
    assert_eq!(program, tools.join("legendary"));
    let epic = Legendary {
        program,
        config_dir: root.join("config/legendary"),
    };
    assert_eq!(
        epic.auth_url().as_deref(),
        Some("https://legendary.gl/epiclogin")
    );
    epic.exchange_code(" abc123 ").await.unwrap();
    let games = epic.sync_library().await.unwrap();
    assert_eq!(games.len(), 2);
    assert_eq!(
        (games[0].external_id.as_str(), games[0].title.as_str()),
        ("Fortnite", "Fortnite")
    );
    assert_eq!(games[0].cover_url.as_deref(), Some("https://tall.jpg"));
    assert!(games[0].windows && !games[0].linux);
    assert_eq!(games[1].title, "Hades");
    let StoreInstall::External { program, args } = epic
        .plan_install("Sugar", &root.join("Games/hades"))
        .await
        .unwrap()
    else {
        panic!()
    };
    let status = std::process::Command::new(program.as_str())
        .args(&args)
        .status()
        .unwrap();
    assert!(status.success());
    let hades = root.join("Games/hades");
    assert_eq!(epic.installed_launch("Sugar", &hades), None);
    std::fs::create_dir_all(root.join("config/legendary")).unwrap();
    std::fs::write(
        root.join("config/legendary/installed.json"),
        serde_json::json!({
            "Sugar": {
                "app_name": "Sugar", "install_path": hades.as_str(),
                "executable": "x64\\Hades.exe", "launch_parameters": "-vulkan \"-lang en\""
            }
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        epic.installed_launch("Sugar", &hades),
        Some(InstalledLaunch {
            executable: "x64/Hades.exe".into(),
            args: vec!["-vulkan".into(), "-lang en".into()],
        })
    );
    epic.uninstall("Sugar").await.unwrap();
    let calls = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines[0], "auth --code abc123");
    assert_eq!(lines[1], "list --json");
    assert!(
        lines[2].contains("install Sugar")
            && lines[2].contains(&format!("--game-folder {}", root.join("Games/hades"))),
        "{}",
        lines[2]
    );
    assert_eq!(lines[3], "uninstall Sugar -y --keep-files");
}

#[tokio::test]
async fn nile_library_and_install_commands() {
    let _serial = SERIAL.lock().await;
    let (_d, root) = temp();
    let tools = root.join("tools");
    let config = root.join("config/nile");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::create_dir_all(&config).unwrap();
    let log = root.join("argv.log");
    let library = serde_json::json!([
        {"id": "entitlement-1", "product": {"id": "amzn1.adg.product.1", "title": "Tomb Raider", "productDetail": {"details": {"logoUrl": "https://logo.png"}}}},
        {"id": "entitlement-2", "product": {"id": "amzn1.adg.product.2", "title": "Grid Legends"}}
    ]);
    // `library sync` writes library.json, as nile does.
    script(
        &tools.join("nile"),
        &format!(
            "echo \"$@\" >> {log}\nif [ \"$1 $2\" = \"library sync\" ]; then cat > {config}/library.json <<'JSON'\n{library}\nJSON\nfi\n"
        ),
    );
    let amazon = Nile {
        program: find_tool("nile", &tools).unwrap(),
        config_dir: config.clone(),
    };
    let games = amazon.sync_library().await.unwrap();
    assert_eq!(
        games.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
        ["Tomb Raider", "Grid Legends"]
    );
    assert_eq!(games[0].external_id, "amzn1.adg.product.1");
    assert_eq!(games[0].cover_url.as_deref(), Some("https://logo.png"));
    let StoreInstall::External { program, args } = amazon
        .plan_install("amzn1.adg.product.2", &root.join("Games/grid"))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(
        std::process::Command::new(program.as_str())
            .args(&args)
            .status()
            .unwrap()
            .success()
    );
    let grid = root.join("Games/grid");
    assert_eq!(amazon.installed_launch("amzn1.adg.product.2", &grid), None);
    std::fs::create_dir_all(&grid).unwrap();
    std::fs::write(
        grid.join("fuel.json"),
        r#"{"SchemaVersion": "2", "Main": {"Command": "bin\\Grid.exe", "Args": ["-dx12"]}}"#,
    )
    .unwrap();
    assert_eq!(
        amazon.installed_launch("amzn1.adg.product.2", &grid),
        Some(InstalledLaunch {
            executable: "bin/Grid.exe".into(),
            args: vec!["-dx12".into()],
        })
    );
    amazon.uninstall("amzn1.adg.product.2").await.unwrap();
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        [
            "library sync",
            &format!(
                "install amzn1.adg.product.2 --path {}",
                root.join("Games/grid")
            ),
            "uninstall amzn1.adg.product.2",
        ]
    );
}

#[tokio::test]
async fn tool_failures_surface_as_errors() {
    let _serial = SERIAL.lock().await;
    let (_d, root) = temp();
    script(
        &root.join("legendary"),
        "echo 'ValueError: No saved credentials' >&2\nexit 1\n",
    );
    let epic = Legendary {
        program: root.join("legendary"),
        config_dir: root.join("config/legendary"),
    };
    let err = epic.sync_library().await.unwrap_err();
    assert!(err.to_string().contains("No saved credentials"), "{err}");
}
