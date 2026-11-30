#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Finding the game a Windows setup program installed.

use std::collections::BTreeSet;

use camino::{Utf8Path, Utf8PathBuf};
use sable_installer::setup;

fn wine_fixture(name: &str) -> Utf8PathBuf {
    Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../sable-wine/tests/fixtures")
        .join(name)
}

fn put(drive_c: &Utf8Path, rel: &str, from: &str) {
    let dest = drive_c.join(rel);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::copy(wine_fixture(from), dest).unwrap();
}

fn prefix() -> (tempfile::TempDir, Utf8PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let drive_c = Utf8PathBuf::from_path_buf(dir.path().join("drive_c")).unwrap();
    // What a fresh prefix already contains.
    put(&drive_c, "windows/system32/notepad.exe", "pe/hh-x86.exe");
    put(
        &drive_c,
        "Program Files (x86)/Steam/steam.exe",
        "pe/hh-x86.exe",
    );
    (dir, drive_c)
}

const START_MENU: &str = "users/steamuser/AppData/Roaming/Microsoft/Windows/Start Menu/Programs";

/// The layout the NSIS test installer leaves behind (its shortcuts are in the fixtures).
fn install_quest(drive_c: &Utf8Path) {
    put(drive_c, "Games/sable-test-quest/Game.exe", "pe/hh-x86.exe");
    put(
        drive_c,
        "Games/sable-test-quest/Tools/tool.exe",
        "pe/whoami-x64.exe",
    );
    put(
        drive_c,
        "Games/sable-test-quest/_CommonRedist/vcredist_x64.exe",
        "pe/whoami-x64.exe",
    );
    put(
        drive_c,
        "Games/sable-test-quest/uninstall.exe",
        "pe/hh-x86.exe",
    );
}

#[test]
fn shortcut_target_is_the_game_and_keeps_its_arguments() {
    let (_dir, drive_c) = prefix();
    let before = setup::executables(&drive_c);
    install_quest(&drive_c);
    put(
        &drive_c,
        &format!("{START_MENU}/Sable Test Quest/Sable Test Quest.lnk"),
        "lnk/game.lnk",
    );
    put(
        &drive_c,
        &format!("{START_MENU}/Sable Test Quest/Uninstall.lnk"),
        "lnk/uninstall.lnk",
    );

    let found = setup::candidates(&drive_c, &before, "Sable Test Quest");
    let paths: Vec<&str> = found.iter().map(|c| c.path.as_str()).collect();
    // Programs that were already there, the uninstaller and the redistributable are not
    // offered; the console tool ranks below the game.
    assert_eq!(
        paths,
        [
            "Games/sable-test-quest/Game.exe",
            "Games/sable-test-quest/Tools/tool.exe"
        ]
    );
    let game = setup::obvious(&found).expect("the shortcut makes the game obvious");
    assert_eq!(game.path, "Games/sable-test-quest/Game.exe");
    assert!(game.from_shortcut);
    assert_eq!(game.arguments.as_deref(), Some("-windowed -lang en"));
}

#[test]
fn without_shortcuts_similar_programs_are_left_to_the_user() {
    let (_dir, drive_c) = prefix();
    let before = setup::executables(&drive_c);
    put(&drive_c, "Games/Foo/Alpha.exe", "pe/hh-x86.exe");
    put(&drive_c, "Games/Foo/Beta.exe", "pe/hh-x86.exe");
    let found = setup::candidates(&drive_c, &before, "Foo");
    assert_eq!(found.len(), 2);
    assert!(setup::obvious(&found).is_none());

    // A program named after the game stands out even without a shortcut.
    put(&drive_c, "Games/Foo/Foo.exe", "pe/hh-x86.exe");
    let found = setup::candidates(&drive_c, &before, "Foo");
    assert_eq!(
        setup::obvious(&found).map(|c| c.path.as_str()),
        Some("Games/Foo/Foo.exe")
    );
}

#[test]
fn nothing_installed_means_no_candidates() {
    let (_dir, drive_c) = prefix();
    let before: BTreeSet<Utf8PathBuf> = setup::executables(&drive_c);
    assert_eq!(before.len(), 2);
    assert!(setup::candidates(&drive_c, &before, "Foo").is_empty());
}

#[test]
fn windows_paths_resolve_without_regard_to_case() {
    let (_dir, drive_c) = prefix();
    install_quest(&drive_c);
    assert_eq!(
        setup::resolve_windows_path(&drive_c, "C:\\GAMES\\Sable-Test-Quest\\game.EXE").as_deref(),
        Some(Utf8Path::new("Games/sable-test-quest/Game.exe"))
    );
    assert!(setup::resolve_windows_path(&drive_c, "D:\\Games\\Foo.exe").is_none());
    assert!(setup::resolve_windows_path(&drive_c, "C:\\Games\\Missing.exe").is_none());
}

#[test]
fn setup_programs_are_recognised_and_named() {
    // NSIS setup built from the fixtures with makensis; its ProductName is
    // "Sable Test Quest".
    let nsis = wine_fixture("setup/setup_sable_test_quest_1.0.exe");
    assert_eq!(setup::detect(&nsis).unwrap(), setup::SetupKind::Nsis);
    assert_eq!(setup::title(&nsis), "Sable Test Quest");
    assert_eq!(
        setup::is_setup(&nsis).unwrap(),
        Some(setup::SetupKind::Nsis)
    );

    let game = wine_fixture("pe/hh-x86.exe");
    assert_eq!(setup::detect(&game).unwrap(), setup::SetupKind::Other);
    assert_eq!(setup::is_setup(&game).unwrap(), None);

    // Without a product name the file name is cleaned up.
    let dir = tempfile::tempdir().unwrap();
    let gog = Utf8PathBuf::from_path_buf(
        dir.path()
            .join("setup_the_witcher_3_4.04_(64bit)_(12345).exe"),
    )
    .unwrap();
    std::fs::write(&gog, b"MZ").unwrap();
    assert_eq!(setup::title(&gog), "The Witcher 3");
    assert_eq!(
        setup::is_setup(&gog).unwrap(),
        Some(setup::SetupKind::Other)
    );
}
