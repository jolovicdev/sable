#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;

use camino::{Utf8Path, Utf8PathBuf};
use sable_wine::engine::{ProtonUmuEngine, WineRequest, WineStandaloneEngine};
use sable_wine::pe::{self, PeArch};
use sable_wine::prefix_lock::PrefixVerb;
use sable_wine::reg::{RegData, RegFile};
use sable_wine::runtime::{RuntimeInfo, RuntimeKind};

fn fixture(name: &str) -> Utf8PathBuf {
    Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    (dir, path)
}

#[test]
fn registry_fixtures_round_trip_byte_for_byte() {
    for name in [
        "user.reg",
        "system.reg",
        "lutris/user.reg",
        "lutris/system.reg",
    ] {
        let text = std::fs::read_to_string(fixture(name)).unwrap();
        let reg = RegFile::parse(&text).unwrap();
        assert_eq!(reg.serialize(), text, "{name}");
    }
}

#[test]
fn registry_values_decode() {
    let user = RegFile::parse(&std::fs::read_to_string(fixture("user.reg")).unwrap()).unwrap();
    assert_eq!(
        user.get("Software\\Valve\\Game \"Quoted\" Key", Some("Path")),
        Some(&RegData::String(
            "C:\\Program Files (x86)\\Game\\\"bin\"".into()
        ))
    );
    assert_eq!(
        user.get("software\\valve\\game \"quoted\" key", Some("unicode")),
        Some(&RegData::String("caf\u{e9}".into()))
    );
    assert_eq!(
        user.get("Control Panel\\Desktop", None),
        Some(&RegData::String("default".into()))
    );
    assert_eq!(
        user.get("Console", Some("CloseOnExit")),
        Some(&RegData::Dword(1))
    );

    let system = RegFile::parse(&std::fs::read_to_string(fixture("system.reg")).unwrap()).unwrap();
    let filter = system
        .get(
            "System\\ControlSet001\\Control\\MediaProperties",
            Some("FilterData"),
        )
        .unwrap();
    match filter {
        RegData::Hex { kind: None, bytes } => {
            assert_eq!(bytes.len(), 48);
            assert_eq!(&bytes[..2], &[2, 0]);
            assert_eq!(bytes[bytes.len() - 1], 0);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        system.get(
            "Software\\Microsoft\\Windows NT\\CurrentVersion",
            Some("Multi")
        ),
        Some(&RegData::MultiString(vec!["first".into(), "second".into()]))
    );
    assert_eq!(
        system
            .get(
                "System\\CurrentControlSet\\Control\\Session Manager\\Environment",
                Some("PATH")
            )
            .and_then(RegData::as_str),
        Some("%SystemRoot%\\system32;%SystemRoot%")
    );
}

#[test]
fn patching_touches_only_the_changed_lines() {
    let text = std::fs::read_to_string(fixture("user.reg")).unwrap();
    let mut reg = RegFile::parse(&text).unwrap();
    reg.set(
        "Software\\Wine\\Drivers",
        Some("Graphics"),
        RegData::String("wayland".into()),
        1_800_000_000,
    );
    reg.set(
        "Control Panel\\Desktop",
        Some("LogPixels"),
        RegData::Dword(144),
        1_800_000_000,
    );
    reg.set(
        "Software\\Wine\\Wine Wayland",
        Some("Path"),
        RegData::String("C:\\a \"b\"".into()),
        1_800_000_000,
    );
    let out = reg.serialize();
    let reparsed = RegFile::parse(&out).unwrap();
    assert_eq!(
        reparsed.get("Software\\Wine\\Drivers", Some("Graphics")),
        Some(&RegData::String("wayland".into()))
    );
    assert_eq!(
        reparsed.get("Software\\Wine\\Drivers", Some("Audio")),
        Some(&RegData::String("pulse".into()))
    );
    assert_eq!(
        reparsed.get("Control Panel\\Desktop", Some("LogPixels")),
        Some(&RegData::Dword(144))
    );
    assert!(out.contains("\"LogPixels\"=dword:00000090\n"));
    assert!(out.contains("[Software\\\\Wine\\\\Wine Wayland] "));
    assert!(out.contains("\"Path\"=\"C:\\\\a \\\"b\\\"\"\n"));
    // Keys that were not edited keep their exact header and body.
    assert!(
        out.contains(
            "[Console] 1795914320\n#time=1dd7f9db49a84bc\n\"CloseOnExit\"=dword:00000001\n"
        )
    );
    assert!(out.contains("[Software\\\\Wine\\\\X11 Driver] 1795914320\n"));

    let mut again = RegFile::parse(&out).unwrap();
    assert!(again.delete("Software\\Wine\\Drivers", Some("Graphics")));
    assert!(!again.delete("Software\\Wine\\Drivers", Some("Graphics")));
    assert!(
        again
            .get("Software\\Wine\\Drivers", Some("Graphics"))
            .is_none()
    );
}

#[test]
fn malformed_registry_reports_line() {
    let err = RegFile::parse("WINE REGISTRY Version 2\n\n[Key] 1\n\"V\"=dword:zz\n").unwrap_err();
    assert!(err.to_string().starts_with("line 4:"), "{err}");
}

#[test]
fn graphics_driver_toggle_round_trips() {
    let (_d, prefix) = temp();
    let original = std::fs::read_to_string(fixture("user.reg")).unwrap();
    std::fs::write(prefix.join("user.reg"), &original).unwrap();
    sable_wine::engine::set_graphics_driver(&prefix, true).unwrap();
    let on = RegFile::parse(&std::fs::read_to_string(prefix.join("user.reg")).unwrap()).unwrap();
    assert_eq!(
        on.get("Software\\Wine\\Drivers", Some("Graphics"))
            .and_then(RegData::as_str),
        Some("wayland")
    );
    sable_wine::engine::set_graphics_driver(&prefix, false).unwrap();
    let off = std::fs::read_to_string(prefix.join("user.reg")).unwrap();
    assert!(!off.contains("Graphics"));
    assert!(off.contains("\"Audio\"=\"pulse\""));
}

#[test]
fn pe_arch_and_icon_are_read() {
    assert_eq!(
        pe::arch(&fixture("pe/whoami-x64.exe")).unwrap(),
        PeArch::X64
    );
    assert_eq!(pe::arch(&fixture("pe/hh-x86.exe")).unwrap(), PeArch::X86);
    let icon = pe::icon(&fixture("pe/hh-x86.exe"))
        .unwrap()
        .expect("hh has an icon");
    // ICONDIR header: reserved 0, type 1 (icon), at least one image.
    assert_eq!(&icon[..4], &[0, 0, 1, 0]);
    assert!(u16::from_le_bytes([icon[4], icon[5]]) >= 1);
    assert!(pe::arch(&fixture("user.reg")).is_err());
    // whoami is a console program, HTML Help a windowed one.
    assert!(pe::is_console(&fixture("pe/whoami-x64.exe")).unwrap());
    assert!(!pe::is_console(&fixture("pe/hh-x86.exe")).unwrap());
}

fn runtime(root: &Utf8Path) -> RuntimeInfo {
    RuntimeInfo {
        id: "ge-proton:GE-Proton10-34".into(),
        kind: RuntimeKind::GeProton,
        name: "GE-Proton10-34".into(),
        path: root.join("GE-Proton10-34"),
        managed: true,
    }
}

#[test]
fn proton_engine_builds_umu_environment() {
    let root = Utf8Path::new("/rt");
    let rt = runtime(root);
    let args = vec!["-dx12".to_string()];
    let req = WineRequest {
        runtime: &rt,
        prefix: Utf8Path::new("/pfx/cp2077"),
        executable: Utf8Path::new("/games/cp2077/bin/x64/Cyberpunk2077.exe"),
        args: &args,
        win32: false,
        esync: true,
        fsync: false,
        ntsync: true,
        wayland: true,
        hdr: false,
        dll_overrides: Some("dxgi=n,b".into()),
    };
    let engine = ProtonUmuEngine {
        umu_run: Utf8Path::new("/rt/umu/umu-run"),
        game_id: "umu-1091500",
        store: "gog",
        verb: PrefixVerb::RunInPrefix,
        umu_folders: None,
    };
    let cmd = engine.command(&req);
    assert_eq!(cmd.program, "/rt/umu/umu-run");
    assert_eq!(
        cmd.args,
        ["/games/cp2077/bin/x64/Cyberpunk2077.exe", "-dx12"]
    );
    let expect = [
        ("GAMEID", "umu-1091500"),
        ("STORE", "gog"),
        ("PROTONPATH", "/rt/GE-Proton10-34"),
        ("WINEPREFIX", "/pfx/cp2077"),
        ("PROTON_VERB", "runinprefix"),
        ("PROTON_NO_FSYNC", "1"),
        ("PROTON_USE_NTSYNC", "1"),
        ("PROTON_ENABLE_WAYLAND", "1"),
        ("WINEDLLOVERRIDES", "dxgi=n,b"),
    ];
    for (k, v) in expect {
        assert_eq!(cmd.env.get(k).map(String::as_str), Some(v), "{k}");
    }
    assert!(!cmd.env.contains_key("PROTON_NO_ESYNC"));
    assert!(!cmd.env.contains_key("PROTON_ENABLE_HDR"));
    assert_eq!(cmd.kill_program, "/rt/GE-Proton10-34/files/bin/wineserver");

    let wine_rt = RuntimeInfo {
        id: "wine:system".into(),
        kind: RuntimeKind::Wine,
        name: "system".into(),
        path: "/usr/bin/wine".into(),
        managed: false,
    };
    let wine = WineStandaloneEngine.command(&WineRequest {
        runtime: &wine_rt,
        win32: true,
        ..req
    });
    assert_eq!(wine.program, "/usr/bin/wine");
    assert_eq!(wine.env["WINEARCH"], "win32");
    assert_eq!(wine.env["WINEESYNC"], "1");
    assert_eq!(wine.kill_program, "/usr/bin/wineserver");
}

fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (path, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, path, *data).unwrap();
    }
    let mut gz = builder.into_inner().unwrap();
    gz.flush().unwrap();
    gz.finish().unwrap()
}

#[tokio::test]
async fn ge_proton_install_verifies_sha512_and_unpacks() {
    use sha2::Digest;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let tarball = tar_gz(&[
        ("GE-Proton10-34/proton", b"#!/usr/bin/env python3\n"),
        ("GE-Proton10-34/version", b"1 GE-Proton10-34\n"),
        ("GE-Proton10-34/files/bin/wine", b""),
    ]);
    let good = format!("{:x}", sha2::Sha512::digest(&tarball));
    let release = serde_json::json!({
        "tag_name": "GE-Proton10-34",
        "assets": [
            {"name": "GE-Proton10-34.tar.gz", "browser_download_url": format!("{}/dl/ge.tar.gz", server.uri()), "size": tarball.len()},
            {"name": "GE-Proton10-34.sha512sum", "browser_download_url": format!("{}/dl/ge.sha512sum", server.uri()), "size": 10}
        ]
    });
    Mock::given(method("GET"))
        .and(path(
            "/repos/GloriousEggroll/proton-ge-custom/releases/latest",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(&release))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/dl/ge.tar.gz"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(tarball.clone()))
        .mount(&server)
        .await;
    let checksum = Mock::given(method("GET"))
        .and(path("/dl/ge.sha512sum"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(format!("{good}  GE-Proton10-34.tar.gz\n")),
        )
        .up_to_n_times(1)
        .mount_as_scoped(&server)
        .await;

    let (_d, root) = temp();
    let client = sable_wine::download::http_client().unwrap();
    let progress_calls = std::sync::atomic::AtomicU64::new(0);
    let progress = |_: u64, _: Option<u64>| {
        progress_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    };
    let info = sable_wine::download::install_ge_proton(
        &client,
        &server.uri(),
        &root.join("runtimes"),
        &root.join("downloads"),
        None,
        &progress,
    )
    .await
    .unwrap();
    drop(checksum);
    assert_eq!(info.id, "ge-proton:GE-Proton10-34");
    assert!(info.path.join("proton").is_file());
    assert!(progress_calls.load(std::sync::atomic::Ordering::Relaxed) > 0);
    assert!(!root.join("downloads/GE-Proton10-34.tar.gz").exists());
    let found = sable_wine::runtime::discover(&root.join("runtimes"), &root.join("nohome"));
    assert!(found.iter().any(|r| r.id == "ge-proton:GE-Proton10-34"));

    // A tampered checksum is rejected and nothing is installed.
    Mock::given(method("GET"))
        .and(path("/dl/ge.sha512sum"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(format!("{}  x\n", "0".repeat(128))),
        )
        .mount(&server)
        .await;
    let (_d2, other) = temp();
    let err = sable_wine::download::install_ge_proton(
        &client,
        &server.uri(),
        &other.join("runtimes"),
        &other.join("downloads"),
        None,
        &progress,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("SHA-512"), "{err}");
    assert!(!other.join("runtimes/ge-proton/GE-Proton10-34").exists());
}

#[test]
fn shell_links_written_by_wine_are_read() {
    // Created by Wine's IShellLink for an NSIS installer's Start Menu entries.
    let game = sable_wine::lnk::parse(&std::fs::read(fixture("lnk/game.lnk")).unwrap()).unwrap();
    assert_eq!(
        game.target.as_deref(),
        Some("C:\\Games\\sable-test-quest\\Game.exe")
    );
    assert_eq!(game.arguments.as_deref(), Some("-windowed -lang en"));
    // NSIS gives shortcuts its current output directory, which the script last set to
    // the redistributables folder.
    assert_eq!(
        game.working_dir.as_deref(),
        Some("C:\\Games\\sable-test-quest\\_CommonRedist")
    );
    let uninstall =
        sable_wine::lnk::parse(&std::fs::read(fixture("lnk/uninstall.lnk")).unwrap()).unwrap();
    assert_eq!(
        uninstall.target.as_deref(),
        Some("C:\\Games\\sable-test-quest\\uninstall.exe")
    );
    assert_eq!(uninstall.arguments, None);
    assert!(sable_wine::lnk::parse(b"MZ not a link").is_none());
    assert!(sable_wine::lnk::parse(&[]).is_none());
}
