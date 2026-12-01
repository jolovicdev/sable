#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use camino::{Utf8Path, Utf8PathBuf};
use sable_core::{SableError, TxId};
use sable_installer::cache::DownloadCache;
use sable_installer::exec::{
    self, BoxFuture, ExecContext, InstallHost, WineAction, WineInvocation,
};
use sable_installer::lutris;
use sable_installer::plan::{ArchiveFormat, FileSource, Step};
use sable_installer::template::{Part, Template, Var};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/lutris/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn valid_lutris_scripts_compile() {
    let wine = lutris::compile_yaml(&fixture("wine-setup.yml")).unwrap();
    assert_eq!(wine.runner, "proton-umu");
    assert_eq!(wine.slug, "example-wine-game");
    assert_eq!(wine.env["DXVK_ASYNC"], "1");
    assert_eq!(wine.game.args, ["-skipintro", "-windowed"]);
    assert!(matches!(wine.steps[0], Step::FetchUrl { ref file } if file == "setup"));
    match &wine.steps[2] {
        Step::WineExec {
            executable, args, ..
        } => {
            assert_eq!(executable.files().collect::<Vec<_>>(), ["setup"]);
            assert_eq!(args.len(), 2);
            assert_eq!(args[1], Template::literal("/DIR=C:\\Games\\Example"));
        }
        other => panic!("{other:?}"),
    }
    assert!(
        matches!(&wine.steps[3], Step::Winetricks { verbs, .. } if verbs == &["vcrun2019", "d3dcompiler_47"])
    );
    assert!(
        matches!(&wine.steps[4], Step::PatchWineRegistry { name, .. } if name == "VideoMemorySize")
    );

    let gog = lutris::compile_yaml(&fixture("gog-windows.yml")).unwrap();
    assert!(
        matches!(&gog.files[0].source, FileSource::UserProvided { prompt } if prompt.starts_with("Select the GOG installer"))
    );
    assert!(matches!(
        gog.steps.last().unwrap(),
        Step::ExtractInnoSetup { gog: true, .. }
    ));

    let native = lutris::compile_yaml(&fixture("linux-native.yml")).unwrap();
    assert_eq!(native.runner, "linux-native");
    assert!(
        matches!(&native.files[0].source, FileSource::Url { filename, .. } if filename == "example-native-1.2.tar.gz")
    );

    let scummvm = lutris::compile_yaml(&fixture("scummvm.yml")).unwrap();
    assert_eq!(scummvm.runner, "emulator:scummvm");
    assert_eq!(scummvm.game.options["game_id"], "sky");
    assert!(
        matches!(&scummvm.files[0].source, FileSource::Url { filename, .. } if filename == "bass-cd-1.2.zip")
    );

    let menu = lutris::compile_yaml(&fixture("input-menu.yml")).unwrap();
    assert_eq!(menu.inputs(), ["LANG"]);

    let dos = lutris::compile_yaml(&fixture("dosbox.yml")).unwrap();
    assert_eq!(dos.runner, "emulator:dosbox-staging");
    assert!(matches!(
        dos.steps[1],
        Step::ExtractArchive {
            format: Some(ArchiveFormat::Zip),
            ..
        }
    ));
    assert_eq!(
        dos.game.exe,
        Some(Template(vec![
            Part::Var(Var::GameDir),
            Part::Text("/DOOM.EXE".into())
        ]))
    );
}

#[test]
fn malformed_scripts_fail_fast_with_line_numbers() {
    let cases = [
        (
            "broken-unknown-directive.yml",
            9,
            "unknown installer directive \"teleport\"",
        ),
        (
            "broken-undefined-variable.yml",
            8,
            "$INPUT_LANGUAGE refers to an undefined input menu",
        ),
        (
            "broken-missing-key.yml",
            7,
            "wineexec requires \"executable\"",
        ),
        ("broken-shell-command.yml", 7, "shell commands"),
    ];
    for (name, line, message) in cases {
        let text = fixture(name);
        let start = Instant::now();
        let err = lutris::compile_yaml(&text).unwrap_err();
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(5),
            "{name} took {elapsed:?}"
        );
        assert_eq!(err.line, line, "{name}: {err}");
        assert!(err.message.contains(message), "{name}: {err}");
    }
    let yaml_err = lutris::compile_yaml("name: x\nrunner: [linux\n").unwrap_err();
    assert!(yaml_err.line >= 2, "{yaml_err}");
}

#[test]
fn api_responses_compile_each_installer() {
    let json = serde_json::json!({
        "count": 2,
        "results": [
            {"name": "A", "game_slug": "a", "version": "x", "runner": "linux",
             "script": {"game": {"exe": "$GAMEDIR/a"}, "installer": [{"mkdir": "$GAMEDIR/a"}]}},
            {"name": "B", "game_slug": "b", "version": "y", "runner": "amiga", "script": {}}
        ]
    });
    let plans = lutris::compile_api_response(&json);
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[0].as_ref().unwrap().slug, "a");
    assert!(
        plans[1]
            .as_ref()
            .unwrap_err()
            .message
            .contains("unsupported runner")
    );
}

#[test]
fn native_toml_installers_parse_and_validate() {
    let plan = sable_installer::native::parse(
        r#"
name = "Native Example"
runner = "linux-native"

[[files]]
id = "data"
url = "https://example.com/data.tar.zst"
sha256 = "ABCDEF"

[[steps]]
action = "choice"
id = "edition"
options = [{ value = "std", label = "Standard" }, { value = "dlx", label = "Deluxe" }]

[[steps]]
action = "extract"
src = "$data"

[[steps]]
action = "write_ini"
path = "$GAMEDIR/cfg.ini"
data = { Main = { Edition = "$INPUT_edition" } }

[game]
exe = "$GAMEDIR/run"
"#,
    )
    .unwrap();
    assert_eq!(plan.slug, "native-example");
    assert!(matches!(&plan.steps[1], Step::VerifyHash { sha256, .. } if sha256 == "abcdef"));
    assert!(matches!(
        &plan.steps[3],
        Step::ExtractArchive { format: None, .. }
    ));
    let bad = sable_installer::native::parse(
        "name='x'\nrunner='linux-native'\n[[steps]]\naction='mkdir'\npath='$NOPE'\n",
    );
    assert!(bad.unwrap_err().0.contains("step 1"));
    assert!(sable_installer::native::parse("name='x'\nrunner='gameboy'\n").is_err());
}

#[test]
fn script_slugs_are_a_single_path_component() {
    let lutris = lutris::compile_yaml(
        "name: Escape\ngame_slug: ../escaped-from-library\nrunner: linux\nscript: {}\n",
    )
    .unwrap();
    assert_eq!(lutris.slug, "escaped-from-library");
    let native = sable_installer::native::parse(
        "name = 'Escape'\nslug = '/home/someone/Documents'\nrunner = 'linux-native'\n",
    )
    .unwrap();
    assert_eq!(native.slug, "home-someone-documents");
}

fn tar_gz(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (name, data, mode) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(*mode);
        h.set_cksum();
        builder.append_data(&mut h, name, *data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        w.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

#[derive(Default)]
struct TestHost {
    steps: Mutex<Vec<String>>,
    choices: BTreeMap<String, String>,
    wine: Mutex<Vec<WineInvocation>>,
    cancel_at: Option<Instant>,
    cancel_wine: bool,
}

impl InstallHost for TestHost {
    fn step_started(
        &self,
        index: usize,
        total: usize,
        label: &str,
    ) -> BoxFuture<'_, Result<(), SableError>> {
        self.steps
            .lock()
            .unwrap()
            .push(format!("{}/{total} {label}", index + 1));
        Box::pin(async { Ok(()) })
    }
    fn download_progress(&self, _: &str, _: u64, _: Option<u64>) {}
    fn choose(
        &self,
        id: &str,
        _: &str,
        _: &[(String, String)],
        preselect: Option<&str>,
    ) -> BoxFuture<'_, Result<String, SableError>> {
        let answer = self
            .choices
            .get(id)
            .cloned()
            .or(preselect.map(str::to_string));
        Box::pin(async move { answer.ok_or(SableError::Cancelled) })
    }
    fn provide_file(&self, _: &str, _: &str) -> BoxFuture<'_, Result<Utf8PathBuf, SableError>> {
        Box::pin(async { Err(SableError::Cancelled) })
    }
    fn provide_disc(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> BoxFuture<'_, Result<Utf8PathBuf, SableError>> {
        Box::pin(async { Err(SableError::Cancelled) })
    }
    fn ensure_runtime(&self, _: &str) -> BoxFuture<'_, Result<(), SableError>> {
        Box::pin(async { Ok(()) })
    }
    fn run_wine(&self, inv: WineInvocation) -> BoxFuture<'_, Result<(), SableError>> {
        if self.cancel_wine {
            return Box::pin(async { Err(SableError::Cancelled) });
        }
        if inv.action == WineAction::Boot {
            std::fs::create_dir_all(inv.prefix.join("drive_c")).unwrap();
            std::fs::write(inv.prefix.join("user.reg"), "WINE REGISTRY Version 2\n\n").unwrap();
        }
        self.wine.lock().unwrap().push(inv);
        Box::pin(async { Ok(()) })
    }
    fn cancelled(&self) -> bool {
        self.cancel_at.is_some_and(|at| Instant::now() >= at)
    }
}

#[tokio::test]
async fn cancelling_during_a_program_stops_it_and_installs_nothing() {
    let env = Env::new();
    let plan = sable_installer::native::parse(
        "name = 'Slow'\nrunner = 'linux-native'\n\
         [[steps]]\naction = 'run'\nprogram = '/bin/sleep'\nargs = ['10']\n",
    )
    .unwrap();
    let host = TestHost {
        cancel_at: Some(Instant::now() + Duration::from_millis(300)),
        ..TestHost::default()
    };
    let target = env.library.join("slow");
    let started = Instant::now();
    let result = exec::execute(&plan, &env.ctx(&target), &host).await;
    assert!(matches!(result, Err(SableError::Cancelled)), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!target.exists());
}

#[tokio::test]
async fn cancelling_a_wine_step_returns_cancelled() {
    let env = Env::new();
    let plan = sable_installer::native::parse(
        "name = 'Wine Cancel'\nrunner = 'wine'\n\
         [[steps]]\naction = 'create_prefix'\nprefix = '$GAMEDIR/prefix'\n",
    )
    .unwrap();
    let host = TestHost {
        cancel_wine: true,
        ..TestHost::default()
    };
    let target = env.library.join("wine-cancel");
    let result = exec::execute(&plan, &env.ctx(&target), &host).await;
    assert!(matches!(result, Err(SableError::Cancelled)), "{result:?}");
    assert!(!target.exists());
}

struct Env {
    _tmp: tempfile::TempDir,
    root: Utf8PathBuf,
    library: Utf8PathBuf,
    home: Utf8PathBuf,
    cache: DownloadCache,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(tmp.path().to_path_buf()).unwrap();
        let cache = DownloadCache::new(&root.join("cache")).unwrap();
        Self {
            _tmp: tmp,
            library: root.join("library"),
            home: root.join("home"),
            root,
            cache,
        }
    }

    fn ctx<'a>(&'a self, target: &'a Utf8Path) -> ExecContext<'a> {
        ExecContext {
            tx: TxId::new(),
            library: &self.library,
            target,
            cache: &self.cache,
            home: &self.home,
            resolution: (2560, 1440),
            inputs: BTreeMap::new(),
            provided_files: BTreeMap::new(),
        }
    }
}

const FAILING_PLAN: &str = r#"
name = "Rollback"
runner = "linux-native"

[[files]]
id = "data"
url = "URL/game.tar.gz"

[[steps]]
action = "extract"
src = "$data"

[[steps]]
action = "mkdir"
path = "$GAMEDIR/saves"

[[steps]]
action = "run"
program = "PROGRAM"

[[steps]]
action = "chmodx"
path = "$GAMEDIR/game/run.sh"

[game]
exe = "$GAMEDIR/game/run.sh"
"#;

#[tokio::test]
async fn failed_step_rolls_back_and_keeps_cached_download() {
    let server = MockServer::start().await;
    let archive = tar_gz(&[("game/run.sh", b"#!/bin/sh\necho hi\n", 0o644)]);
    Mock::given(method("GET"))
        .and(path("/game.tar.gz"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(archive))
        .expect(1)
        .mount(&server)
        .await;

    let env = Env::new();
    let target = env.root.join("library/rollback");
    let failing = sable_installer::native::parse(
        &FAILING_PLAN
            .replace("URL", &server.uri())
            .replace("PROGRAM", "/bin/false"),
    )
    .unwrap();
    assert_eq!(failing.steps.len(), 5);
    let host = TestHost::default();
    let err = exec::execute(&failing, &env.ctx(&target), &host)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("step 4"), "{err}");
    assert_eq!(host.steps.lock().unwrap().len(), 4);
    assert!(!target.exists());
    assert!(!env.root.join("library/.sable-staging").exists());
    let (blob, _) = env
        .cache
        .lookup(&format!("{}/game.tar.gz", server.uri()))
        .unwrap();
    assert!(blob.is_file());

    // The retry reuses the cached archive; the mock only allows one request.
    let fixed = sable_installer::native::parse(
        &FAILING_PLAN
            .replace("URL", &server.uri())
            .replace("PROGRAM", "/bin/true"),
    )
    .unwrap();
    let installed = exec::execute(&fixed, &env.ctx(&target), &host)
        .await
        .unwrap();
    assert_eq!(installed.executable.unwrap(), target.join("game/run.sh"));
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(target.join("game/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111);
    assert!(target.join("saves").is_dir());
    assert!(!env.root.join("library/.sable-staging").exists());
}

#[tokio::test]
async fn lutris_script_with_input_menu_installs_end_to_end() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/data.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes(&[("bin/game", b"ELF")])))
        .mount(&server)
        .await;
    let script = fixture("input-menu.yml").replace("https://example.com", &server.uri());
    let plan = lutris::compile_yaml(&script).unwrap();
    let env = Env::new();
    let target = env.root.join("library/language-picker");
    let host = TestHost {
        choices: BTreeMap::from([("LANG".to_string(), "de".to_string())]),
        ..TestHost::default()
    };
    let installed = exec::execute(&plan, &env.ctx(&target), &host)
        .await
        .unwrap();
    assert_eq!(installed.inputs["LANG"], "de");
    assert_eq!(
        std::fs::read_to_string(target.join("config/game.ini")).unwrap(),
        "[General]\nLanguage=de\n"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(target.join("config/settings.json")).unwrap())
            .unwrap();
    assert_eq!(
        json,
        serde_json::json!({"language": "de", "fullscreen": true})
    );
}

#[tokio::test]
async fn wine_steps_render_paths_against_staging_and_patch_registry() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/downloads/example_setup.exe"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"MZ".to_vec()))
        .mount(&server)
        .await;
    let script = fixture("wine-setup.yml").replace("https://example.com", &server.uri());
    let mut plan = lutris::compile_yaml(&script).unwrap();
    plan.game.exe = None;
    let env = Env::new();
    let target = env.root.join("library/example");
    let host = TestHost::default();
    let installed = exec::execute(&plan, &env.ctx(&target), &host)
        .await
        .unwrap();
    let calls = host.wine.lock().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].action, WineAction::Boot);
    match &calls[1].action {
        WineAction::Exec {
            executable, args, ..
        } => {
            assert!(
                executable
                    .as_str()
                    .ends_with("files/setup/example_setup.exe"),
                "{executable}"
            );
            assert_eq!(args, &["/SILENT", "/DIR=C:\\Games\\Example"]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(calls[1].env["DXVK_ASYNC"], "1");
    assert_eq!(installed.prefix.unwrap(), target);
    let reg = std::fs::read_to_string(target.join("user.reg")).unwrap();
    assert!(reg.contains("[Software\\\\Wine\\\\Direct3D]"), "{reg}");
    assert!(reg.contains("\"VideoMemorySize\"=\"8192\""), "{reg}");
}

#[tokio::test]
async fn download_resumes_with_range_requests() {
    let server = MockServer::start().await;
    let body: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let sha = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&body));
    Mock::given(method("GET"))
        .and(path("/big.bin"))
        .and(header("range", "bytes=40000-"))
        .and(header("if-range", "\"v1\""))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", "bytes 40000-99999/100000")
                .set_body_bytes(body[40_000..].to_vec()),
        )
        .expect(1)
        .mount(&server)
        .await;
    let env = Env::new();
    let url = format!("{}/big.bin", server.uri());
    let key = format!(
        "{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(url.as_bytes())
    );
    let partial = env.root.join("cache/partial");
    std::fs::write(partial.join(&key), &body[..40_000]).unwrap();
    std::fs::write(partial.join(format!("{key}.validator")), "\"v1\"").unwrap();
    let (blob, got) = env.cache.fetch(&url, Some(&sha), &|_, _| {}).await.unwrap();
    assert_eq!(got, sha);
    assert_eq!(std::fs::read(blob).unwrap(), body);
    let wrong = env
        .cache
        .fetch(&url, Some(&"0".repeat(64)), &|_, _| {})
        .await;
    assert!(matches!(wrong, Err(SableError::Conflict { .. })));
}

#[tokio::test]
async fn a_partial_download_without_a_validator_starts_over() {
    let server = MockServer::start().await;
    let old: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let new: Vec<u8> = (0..100_000u32).map(|i| (i % 241) as u8).collect();
    Mock::given(method("GET"))
        .and(path("/latest.tar.gz"))
        .and(header("range", "bytes=40000-"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", "bytes 40000-99999/100000")
                .set_body_bytes(new[40_000..].to_vec()),
        )
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/latest.tar.gz"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("etag", "\"v2\"")
                .set_body_bytes(new.clone()),
        )
        .mount(&server)
        .await;
    let env = Env::new();
    let url = format!("{}/latest.tar.gz", server.uri());
    let key = format!(
        "{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(url.as_bytes())
    );
    std::fs::write(env.root.join("cache/partial").join(&key), &old[..40_000]).unwrap();
    let (blob, _) = env.cache.fetch(&url, None, &|_, _| {}).await.unwrap();
    assert!(std::fs::read(blob).unwrap() == new);
}

/// Serves `body` slowly over plain HTTP so two downloads overlap.
async fn serve_slowly(listener: tokio::net::TcpListener, body: Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    loop {
        let (mut sock, _) = listener.accept().await.unwrap();
        let body = body.clone();
        tokio::spawn(async move {
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match sock.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            if sock.write_all(head.as_bytes()).await.is_err() {
                return;
            }
            for chunk in body.chunks(8 * 1024) {
                if sock.write_all(chunk).await.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_downloads_of_one_url_both_get_the_whole_file() {
    let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let sha = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&body));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/game.tar.gz", listener.local_addr().unwrap());
    let server = tokio::spawn(serve_slowly(listener, body));
    let env = Env::new();
    let root = env.root.join("cache");
    let fetch = |delay: u64| {
        let (url, root) = (url.clone(), root.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            let cache = DownloadCache::new(&root).unwrap();
            let (blob, got) = cache.fetch(&url, None, &|_, _| {}).await.unwrap();
            (DownloadCache::hash_file(&blob).unwrap(), got)
        })
    };
    let (first, second) = (fetch(0), fetch(300));
    for result in [first.await.unwrap(), second.await.unwrap()] {
        assert_eq!(result, (sha.clone(), sha.clone()));
    }
    server.abort();
}

#[tokio::test]
async fn moving_a_download_into_the_game_leaves_the_cache_intact() {
    let server = MockServer::start().await;
    let original = b"[video]\nwidth=640\n".to_vec();
    Mock::given(method("GET"))
        .and(path("/game.cfg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(original.clone()))
        .mount(&server)
        .await;
    let plan = sable_installer::native::parse(&format!(
        "name = 'Config'\nrunner = 'linux-native'\n\
         [[files]]\nid = 'cfg'\nurl = '{}/game.cfg'\n\
         [[steps]]\naction = 'move'\nsrc = '$cfg'\ndst = '$GAMEDIR/game.cfg'\n",
        server.uri()
    ))
    .unwrap();
    let env = Env::new();
    let target = env.library.join("config");
    exec::execute(&plan, &env.ctx(&target), &TestHost::default())
        .await
        .unwrap();
    std::fs::write(target.join("game.cfg"), b"[video]\nwidth=1920\n").unwrap();
    let (blob, sha) = env
        .cache
        .lookup(&format!("{}/game.cfg", server.uri()))
        .unwrap();
    assert_eq!(std::fs::read(&blob).unwrap(), original);
    assert_eq!(DownloadCache::hash_file(&blob).unwrap(), sha);
}

#[tokio::test]
async fn gog_linux_installer_payload_is_extracted() {
    let env = Env::new();
    let mut sh = b"#!/bin/sh\n# makeself stub\nexit 0\n".to_vec();
    sh.extend(zip_bytes(&[
        ("data/noarch/game/start.sh", b"#!/bin/sh\n"),
        ("data/noarch/support/icon.png", b"PNG"),
        ("scripts/config.lua", b"--"),
    ]));
    let installer = env.root.join("gog_game_1.0.sh");
    std::fs::write(&installer, sh).unwrap();
    let dst = env.root.join("out");
    sable_installer::extract::extract(&installer, &dst, Some(ArchiveFormat::GogShell))
        .await
        .unwrap();
    assert!(dst.join("game/start.sh").is_file());
    assert!(dst.join("support/icon.png").is_file());
    assert!(!dst.join("scripts").exists());
}

fn tar_with_symlinks(links: &[(&str, &Utf8Path)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, target) in links {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o777);
        builder
            .append_link(&mut h, name, target.as_std_path())
            .unwrap();
    }
    builder.into_inner().unwrap()
}

#[tokio::test]
async fn zip_entries_do_not_follow_links_out_of_the_destination() {
    let env = Env::new();
    let (dst, outside) = (env.root.join("out"), env.root.join("outside"));
    std::fs::create_dir_all(dst.join("real")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let links = env.root.join("links.tar");
    std::fs::write(
        &links,
        tar_with_symlinks(&[("escape", &outside), ("inner", Utf8Path::new("real"))]),
    )
    .unwrap();
    sable_installer::extract::extract(&links, &dst, None)
        .await
        .unwrap();

    let inner = env.root.join("inner.zip");
    std::fs::write(&inner, zip_bytes(&[("inner/data.bin", b"ok")])).unwrap();
    sable_installer::extract::extract(&inner, &dst, None)
        .await
        .unwrap();
    assert_eq!(std::fs::read(dst.join("real/data.bin")).unwrap(), b"ok");

    let escape = env.root.join("escape.zip");
    std::fs::write(&escape, zip_bytes(&[("escape/pwned.txt", b"x")])).unwrap();
    let res = sable_installer::extract::extract(&escape, &dst, None).await;
    assert!(res.is_err());
    assert!(!outside.join("pwned.txt").exists());
}

#[tokio::test]
async fn extraction_drops_setuid_setgid_and_sticky_bits() {
    use std::os::unix::fs::PermissionsExt;
    let env = Env::new();
    let dst = env.root.join("out");
    let tgz = env.root.join("modes.tar.gz");
    std::fs::write(&tgz, tar_gz(&[("from-tar", b"#!/bin/sh\n", 0o6755)])).unwrap();
    sable_installer::extract::extract(&tgz, &dst, None)
        .await
        .unwrap();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(
        "from-zip",
        zip::write::SimpleFileOptions::default().unix_permissions(0o4755),
    )
    .unwrap();
    zip.write_all(b"#!/bin/sh\n").unwrap();
    let zip_path = env.root.join("modes.zip");
    std::fs::write(&zip_path, zip.finish().unwrap().into_inner()).unwrap();
    sable_installer::extract::extract(&zip_path, &dst, None)
        .await
        .unwrap();
    for name in ["from-tar", "from-zip"] {
        let mode = std::fs::metadata(dst.join(name))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o755, "{name} has mode {mode:o}");
    }
}

#[tokio::test]
async fn archives_cannot_escape_the_destination() {
    let env = Env::new();
    let zip = zip_bytes(&[("../evil.txt", b"x")]);
    let src = env.root.join("evil.zip");
    std::fs::write(&src, zip).unwrap();
    let res = sable_installer::extract::extract(&src, &env.root.join("out"), None).await;
    assert!(res.is_err());
    assert!(!env.root.join("evil.txt").exists());
}
