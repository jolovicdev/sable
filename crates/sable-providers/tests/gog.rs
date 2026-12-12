#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use camino::Utf8PathBuf;
use md5::{Digest, Md5};
use sable_core::SableError;
use sable_providers::gog::Endpoints;
use sable_providers::gog::api::{Build, GogApi};
use sable_providers::gog::auth::{Credentials, GogAuth};
use sable_providers::gog::cloud::{
    self, CloudClient, RemoteFile, Resolution, SaveLocation, SyncState, Synced,
};
use sable_providers::gog::depot::{Downloader, PauseHandle};
use sable_providers::secrets::{MemoryStore, SecretStore};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn md5_hex(data: &[u8]) -> String {
    format!("{:x}", Md5::digest(data))
}

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Matches a Galaxy-style save upload: a gzip body tagged with its own MD5 that
/// inflates to the expected contents.
struct GzipUpload(&'static [u8]);

impl wiremock::Match for GzipUpload {
    fn matches(&self, req: &Request) -> bool {
        let mut data = Vec::new();
        req.headers
            .get("content-encoding")
            .is_some_and(|v| v == "gzip")
            && req
                .headers
                .get("etag")
                .is_some_and(|v| v.as_bytes() == md5_hex(&req.body).as_bytes())
            && flate2::read::GzDecoder::new(&req.body[..])
                .read_to_end(&mut data)
                .is_ok()
            && data == self.0
    }
}

fn cloud_client<'a>(endpoints: &'a Endpoints, client: &'a reqwest::Client) -> CloudClient<'a> {
    CloudClient {
        endpoints,
        client,
        user_id: "4242",
        client_id: "5555",
        token: "game-token",
    }
}

fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap();
    (d, p)
}

#[tokio::test]
async fn token_errors_do_not_reveal_codes_or_refresh_tokens() {
    let server = MockServer::start().await;
    Mock::given(path("/token"))
        .respond_with(ResponseTemplate::new(400))
        .mount(&server)
        .await;
    let endpoints = Endpoints::all(&server.uri());
    let client = reqwest::Client::new();
    let secrets = MemoryStore::default();
    let expired = Credentials {
        access_token: "old-access".into(),
        refresh_token: "refresh-secret".into(),
        user_id: "1".into(),
        expires_at: 0,
    };
    secrets
        .set(
            "gog",
            "credentials",
            &serde_json::to_string(&expired).unwrap(),
        )
        .await
        .unwrap();
    let auth = GogAuth {
        endpoints: &endpoints,
        client: &client,
        secrets: &secrets,
    };
    let refresh = auth.credentials().await.unwrap_err().to_string();
    assert!(!refresh.contains("refresh-secret"), "{refresh}");
    let exchange = auth
        .exchange_code("code-secret")
        .await
        .unwrap_err()
        .to_string();
    assert!(!exchange.contains("code-secret"), "{exchange}");
    assert!(exchange.contains("400"), "{exchange}");
}

#[tokio::test]
async fn oauth_code_exchange_and_token_refresh() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/token"))
        .and(query_param("grant_type", "authorization_code"))
        .and(query_param("code", "abc123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "first", "refresh_token": "r1", "expires_in": 0, "user_id": "4242"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/token"))
        .and(query_param("grant_type", "refresh_token"))
        .and(query_param("refresh_token", "r1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "second", "refresh_token": "r2", "expires_in": 3600, "user_id": "4242"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let endpoints = Endpoints::all(&server.uri());
    let client = reqwest::Client::new();
    let secrets = MemoryStore::default();
    let auth = GogAuth {
        endpoints: &endpoints,
        client: &client,
        secrets: &secrets,
    };
    let code = sable_providers::gog::auth::code_from_redirect(
        "https://embed.gog.com/on_login_success?origin=client&code=abc123",
    );
    let first = auth.exchange_code(&code).await.unwrap();
    assert_eq!(first.access_token, "first");

    // Expired: the first call refreshes, the second uses the stored token.
    let refreshed = auth.credentials().await.unwrap();
    assert_eq!(refreshed.access_token, "second");
    assert_eq!(auth.credentials().await.unwrap().access_token, "second");
    let stored: Credentials =
        serde_json::from_str(&secrets.get("gog", "credentials").await.unwrap().unwrap()).unwrap();
    assert_eq!(stored.refresh_token, "r2");
    assert!(
        sable_providers::gog::auth::login_url(&endpoints).contains("client_id=46899977096215655")
    );
}

/// Fails the first `failures` requests (by truncating the body or corrupting it), then serves the real data.
struct Flaky {
    body: Vec<u8>,
    calls: Arc<AtomicUsize>,
    failures: usize,
    mode: &'static str,
}

impl Respond for Flaky {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if n < self.failures {
            return match self.mode {
                "corrupt" => {
                    let mut bad = self.body.clone();
                    bad[0] ^= 0xff;
                    ResponseTemplate::new(200).set_body_bytes(bad)
                }
                _ => ResponseTemplate::new(503),
            };
        }
        ResponseTemplate::new(200).set_body_bytes(self.body.clone())
    }
}

struct Chunk {
    data: Vec<u8>,
    compressed: Vec<u8>,
    md5: String,
    cmd5: String,
}

fn chunk(seed: u8, len: usize) -> Chunk {
    let data: Vec<u8> = (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect();
    let compressed = zlib(&data);
    Chunk {
        md5: md5_hex(&data),
        cmd5: md5_hex(&compressed),
        data,
        compressed,
    }
}

#[tokio::test]
async fn v2_depot_download_retries_resumes_and_verifies() {
    let server = MockServer::start().await;
    let chunks: Vec<Chunk> = (0..6)
        .map(|i| chunk(i, 20_000 + usize::from(i) * 777))
        .collect();
    let calls: Vec<Arc<AtomicUsize>> = (0..chunks.len())
        .map(|_| Arc::new(AtomicUsize::new(0)))
        .collect();
    for (i, c) in chunks.iter().enumerate() {
        let (failures, mode) = match i {
            1 => (1, "drop"),
            3 => (2, "corrupt"),
            _ => (0, "ok"),
        };
        Mock::given(method("GET"))
            .and(path(format!(
                "/cdn/{}/{}/{}",
                &c.cmd5[..2],
                &c.cmd5[2..4],
                c.cmd5
            )))
            .respond_with(Flaky {
                body: c.compressed.clone(),
                calls: calls[i].clone(),
                failures,
                mode,
            })
            .mount(&server)
            .await;
    }
    let item = |p: &str, idx: &[usize], exe: bool| {
        serde_json::json!({
            "type": "DepotFile",
            "path": p,
            "flags": if exe { vec!["executable"] } else { vec![] },
            "chunks": idx.iter().map(|&i| serde_json::json!({
                "md5": chunks[i].md5, "size": chunks[i].data.len(),
                "compressedMd5": chunks[i].cmd5, "compressedSize": chunks[i].compressed.len()
            })).collect::<Vec<_>>()
        })
    };
    let depot_manifest = serde_json::json!({"depot": {"items": [
        item("bin\\game.x86_64", &[0, 1, 2], true),
        item("data/assets.pak", &[3, 4], false),
        item("README.txt", &[5], false),
        {"type": "DepotDirectory", "path": "saves"}
    ]}});
    let depot_hash = "aabbccddeeff00112233445566778899";
    Mock::given(path(format!("/content-system/v2/meta/aa/bb/{depot_hash}")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(zlib(&serde_json::to_vec(&depot_manifest).unwrap())),
        )
        .mount(&server)
        .await;
    let build_manifest = serde_json::json!({
        "installDirectory": "Example Game", "clientId": "5555", "clientSecret": "secret",
        "depots": [
            {"manifest": depot_hash, "languages": ["*"]},
            {"manifest": "ffffffffffffffffffffffffffffffff", "languages": ["de"]}
        ]
    });
    Mock::given(path("/manifests/build-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(zlib(&serde_json::to_vec(&build_manifest).unwrap())),
        )
        .mount(&server)
        .await;
    Mock::given(path("/products/1207658924/os/linux/builds"))
        .and(header("authorization", "Bearer tok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"items": [
            {"build_id": "b1", "generation": 2, "link": format!("{}/manifests/build-1", server.uri())}
        ]})))
        .mount(&server)
        .await;
    Mock::given(path("/products/1207658924/secure_link"))
        .and(query_param("generation", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"urls": [
            {"url_format": "{base}/cdn{path}", "parameters": {"base": server.uri(), "path": "/"}}
        ]})))
        .mount(&server)
        .await;

    let endpoints = Endpoints::all(&server.uri());
    let client = reqwest::Client::new();
    let api = GogApi {
        endpoints: &endpoints,
        client: &client,
        token: "tok".into(),
    };
    let builds = api.builds("1207658924", "linux").await.unwrap();
    assert_eq!(
        builds[0],
        Build {
            build_id: "b1".into(),
            generation: 2,
            link: format!("{}/manifests/build-1", server.uri()),
            legacy_build_id: None,
            version_name: None
        }
    );
    let manifest = api
        .manifest("1207658924", &builds[0], "en-US")
        .await
        .unwrap();
    assert_eq!(
        manifest.files.len(),
        3,
        "German depot and directories are skipped"
    );
    assert_eq!(manifest.install_directory, "Example Game");
    assert_eq!(manifest.client_id.as_deref(), Some("5555"));
    assert_eq!(manifest.files[0].path, "bin/game.x86_64");

    let (_d, dest) = temp();
    let downloader = Downloader {
        client: &client,
        cdn_base: &manifest.cdn_base,
        concurrency: 1,
    };

    // Pause once the first chunk has landed; the journal keeps the finished work.
    let pause = PauseHandle::default();
    let p = pause.clone();
    let paused = downloader
        .run(&manifest.files, &dest, &pause, &move |stats| {
            if stats.bytes_done > 0 {
                p.pause();
            }
        })
        .await;
    assert_eq!(paused, Err(SableError::Cancelled));
    assert!(dest.join(".sable-gog-journal").exists());
    let first_pass: Vec<usize> = calls.iter().map(|c| c.load(Ordering::SeqCst)).collect();
    assert_eq!(first_pass, [1, 0, 0, 0, 0, 0]);

    let last = std::sync::Mutex::new(None);
    downloader
        .run(&manifest.files, &dest, &PauseHandle::default(), &|stats| {
            *last.lock().unwrap() = Some(stats);
        })
        .await
        .unwrap();
    let counts: Vec<usize> = calls.iter().map(|c| c.load(Ordering::SeqCst)).collect();
    assert_eq!(
        counts,
        [1, 2, 1, 3, 1, 1],
        "chunk 0 is not fetched again; failures are retried"
    );
    let total: u64 = chunks.iter().map(|c| c.data.len() as u64).sum();
    assert_eq!(last.lock().unwrap().unwrap().bytes_done, total);

    let expect = |idx: &[usize]| {
        idx.iter()
            .flat_map(|&i| chunks[i].data.clone())
            .collect::<Vec<u8>>()
    };
    assert_eq!(
        std::fs::read(dest.join("bin/game.x86_64")).unwrap(),
        expect(&[0, 1, 2])
    );
    assert_eq!(
        std::fs::read(dest.join("data/assets.pak")).unwrap(),
        expect(&[3, 4])
    );
    assert_eq!(
        std::fs::read(dest.join("README.txt")).unwrap(),
        expect(&[5])
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(dest.join("bin/game.x86_64"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0o111
    );
    assert!(!dest.join(".sable-gog-journal").exists());
}

#[tokio::test]
async fn persistent_corruption_fails_without_marking_the_chunk_done() {
    let server = MockServer::start().await;
    let c = chunk(9, 5000);
    let calls = Arc::new(AtomicUsize::new(0));
    Mock::given(path(format!(
        "/cdn/{}/{}/{}",
        &c.cmd5[..2],
        &c.cmd5[2..4],
        c.cmd5
    )))
    .respond_with(Flaky {
        body: c.compressed.clone(),
        calls: calls.clone(),
        failures: 100,
        mode: "corrupt",
    })
    .mount(&server)
    .await;
    let files = vec![sable_providers::gog::depot::FileJob {
        path: "x.bin".into(),
        size: c.data.len() as u64,
        md5: None,
        executable: false,
        pieces: vec![sable_providers::gog::depot::Piece::V2 {
            compressed_md5: c.cmd5.clone(),
            md5: c.md5.clone(),
            size: c.data.len() as u64,
            compressed_size: c.compressed.len() as u64,
        }],
    }];
    let (_d, dest) = temp();
    let base = format!("{}/cdn", server.uri());
    let client = reqwest::Client::new();
    let err = Downloader {
        client: &client,
        cdn_base: &base,
        concurrency: 2,
    }
    .run(&files, &dest, &PauseHandle::default(), &|_| {})
    .await
    .unwrap_err();
    assert!(err.to_string().contains("MD5"), "{err}");
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(
        std::fs::read_to_string(dest.join(".sable-gog-journal")).unwrap(),
        ""
    );
}

#[tokio::test]
async fn v1_builds_download_byte_ranges_of_main_bin() {
    let server = MockServer::start().await;
    let blob: Vec<u8> = (0..10_000u32).map(|i| (i % 253) as u8).collect();
    let a = &blob[100..2100];
    let b = &blob[5000..9000];
    Mock::given(path("/v1/main.bin"))
        .and(header("range", "bytes=100-2099"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(a.to_vec()))
        .mount(&server)
        .await;
    Mock::given(path("/v1/main.bin"))
        .and(header("range", "bytes=5000-8999"))
        .respond_with(ResponseTemplate::new(206).set_body_bytes(b.to_vec()))
        .mount(&server)
        .await;
    let files = vec![
        sable_providers::gog::depot::FileJob {
            path: "a.dat".into(),
            size: 2000,
            md5: Some(md5_hex(a)),
            executable: false,
            pieces: vec![sable_providers::gog::depot::Piece::V1 {
                offset: 100,
                size: 2000,
            }],
        },
        sable_providers::gog::depot::FileJob {
            path: "sub/b.dat".into(),
            size: 4000,
            md5: Some(md5_hex(b)),
            executable: false,
            pieces: vec![sable_providers::gog::depot::Piece::V1 {
                offset: 5000,
                size: 4000,
            }],
        },
    ];
    let (_d, dest) = temp();
    let base = format!("{}/v1/main.bin", server.uri());
    let client = reqwest::Client::new();
    Downloader {
        client: &client,
        cdn_base: &base,
        concurrency: 4,
    }
    .run(&files, &dest, &PauseHandle::default(), &|_| {})
    .await
    .unwrap();
    assert_eq!(std::fs::read(dest.join("a.dat")).unwrap(), a);
    assert_eq!(std::fs::read(dest.join("sub/b.dat")).unwrap(), b);
}

#[tokio::test]
async fn cloud_conflict_snapshots_before_overwriting_and_never_clobbers_unresolved() {
    let server = MockServer::start().await;
    let (_d, root) = temp();
    let saves = root.join("pfx/drive_c/users/steamuser/Saved Games/Example");
    std::fs::create_dir_all(&saves).unwrap();
    std::fs::write(saves.join("slot1.sav"), b"local progress 42").unwrap();
    std::fs::write(saves.join("settings.cfg"), b"vsync=1").unwrap();
    std::fs::write(saves.join("new_local.sav"), b"fresh").unwrap();

    let resolved = cloud::resolve_location(
        "<?SAVED_GAMES?>/Example",
        &root.join("game"),
        Some(&root.join("pfx")),
    )
    .unwrap();
    assert_eq!(resolved, saves);
    let locations = vec![SaveLocation {
        name: "saves".into(),
        path: resolved,
    }];

    let remote = vec![
        RemoteFile {
            name: "saves/slot1.sav".into(),
            md5: "cloud-slot1-v40".into(),
            last_modified: None,
        },
        RemoteFile {
            name: "saves/settings.cfg".into(),
            md5: "cloud-settings".into(),
            last_modified: None,
        },
        RemoteFile {
            name: "saves/cloud_only.sav".into(),
            md5: "cloud-other-pc".into(),
            last_modified: None,
        },
    ];
    let state = SyncState {
        files: BTreeMap::from([
            (
                "saves/slot1.sav".to_string(),
                Synced {
                    local: md5_hex(b"local progress 1"),
                    remote: "cloud-slot1-v1".into(),
                },
            ),
            (
                "saves/settings.cfg".to_string(),
                Synced {
                    local: md5_hex(b"vsync=1"),
                    remote: "cloud-settings".into(),
                },
            ),
        ]),
    };
    let local = cloud::scan_local(&locations).unwrap();
    let plan = cloud::plan(&local, &remote, &state).unwrap();
    assert_eq!(plan.conflicts, ["saves/slot1.sav"]);
    assert_eq!(plan.upload, ["saves/new_local.sav"]);
    assert_eq!(plan.download, ["saves/cloud_only.sav"]);

    Mock::given(method("GET"))
        .and(path("/v1/4242/5555/saves/cloud_only.sav"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-encoding", "gzip")
                .set_body_bytes(gzip(b"from another pc")),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/4242/5555/saves/slot1.sav"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"cloud progress 40".to_vec()))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/v1/4242/5555/saves/new_local.sav"))
        .and(GzipUpload(b"fresh"))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&server)
        .await;
    let endpoints = Endpoints::all(&server.uri());
    let client = reqwest::Client::new();
    let cloud_client = cloud_client(&endpoints, &client);

    // Unresolved conflicts are reported and the local save stays.
    let mut sync_state = state.clone();
    let mut snapshots = Vec::new();
    let unresolved = cloud::apply(
        &cloud_client,
        &locations,
        &plan,
        &BTreeMap::new(),
        &mut sync_state,
        &mut || {
            snapshots.push(std::fs::read(saves.join("slot1.sav"))?);
            Ok(())
        },
    )
    .await
    .unwrap();
    assert_eq!(unresolved, ["saves/slot1.sav"]);
    assert_eq!(
        std::fs::read(saves.join("slot1.sav")).unwrap(),
        b"local progress 42"
    );
    assert_eq!(snapshots.len(), 1, "a download still snapshots first");
    assert_eq!(
        std::fs::read(saves.join("cloud_only.sav")).unwrap(),
        b"from another pc"
    );

    // Choosing the cloud copy snapshots the local save before replacing it.
    let conflict_only = cloud::SyncPlan {
        conflicts: plan.conflicts.clone(),
        remote: plan.remote.clone(),
        ..Default::default()
    };
    let mut taken = Vec::new();
    cloud::apply(
        &cloud_client,
        &locations,
        &conflict_only,
        &BTreeMap::from([("saves/slot1.sav".to_string(), Resolution::KeepCloud)]),
        &mut sync_state,
        &mut || {
            taken.push(std::fs::read(saves.join("slot1.sav"))?);
            Ok(())
        },
    )
    .await
    .unwrap();
    assert_eq!(taken, vec![b"local progress 42".to_vec()]);
    assert_eq!(
        std::fs::read(saves.join("slot1.sav")).unwrap(),
        b"cloud progress 40"
    );
    assert_eq!(
        sync_state.files["saves/slot1.sav"],
        Synced {
            local: md5_hex(b"cloud progress 40"),
            remote: "cloud-slot1-v40".into(),
        }
    );
}

#[test]
fn missing_save_location_downloads_instead_of_deleting_the_cloud_copy() {
    let (_d, root) = temp();
    let locations = vec![SaveLocation {
        name: "saves".into(),
        path: root.join("game/saves"),
    }];
    let remote = vec![RemoteFile {
        name: "saves/slot1.sav".into(),
        md5: "cloud-v1".into(),
        last_modified: None,
    }];
    let mut state = SyncState {
        files: BTreeMap::from([(
            "saves/slot1.sav".to_string(),
            Synced {
                local: md5_hex(b"progress"),
                remote: "cloud-v1".into(),
            },
        )]),
    };
    state.forget_missing_locations(&locations);
    let plan = cloud::plan(&cloud::scan_local(&locations).unwrap(), &remote, &state).unwrap();
    assert!(plan.delete_remote.is_empty(), "{plan:?}");
    assert_eq!(plan.download, ["saves/slot1.sav"]);
}

#[test]
fn unreadable_save_directories_fail_the_scan_instead_of_looking_empty() {
    let (_d, root) = temp();
    let saves = root.join("saves");
    std::fs::create_dir_all(saves.join("slot1")).unwrap();
    std::fs::write(saves.join("slot1/save.dat"), b"progress").unwrap();
    std::fs::write(root.join("not-a-dir"), b"").unwrap();

    // A path that cannot be listed (here: one under a regular file) is an error.
    let blocked = vec![SaveLocation {
        name: "saves".into(),
        path: root.join("not-a-dir/saves"),
    }];
    assert!(cloud::scan_local(&blocked).is_err());

    // A subdirectory without read permission is an error too (root ignores modes).
    use std::os::unix::fs::PermissionsExt;
    let slot = saves.join("slot1");
    std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(0o000)).unwrap();
    let locked = std::fs::read_dir(&slot).is_err();
    let locations = vec![SaveLocation {
        name: "saves".into(),
        path: saves.clone(),
    }];
    let scanned = cloud::scan_local(&locations);
    std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(0o755)).unwrap();
    if locked {
        assert!(scanned.is_err(), "{scanned:?}");
    }

    // A location that does not exist yet has no files.
    let missing = vec![SaveLocation {
        name: "saves".into(),
        path: root.join("missing"),
    }];
    assert!(cloud::scan_local(&missing).unwrap().is_empty());
}

#[tokio::test]
async fn malformed_cloud_listings_are_errors() {
    let endpoints_server = MockServer::start().await;
    let endpoints = Endpoints::all(&endpoints_server.uri());
    let client = reqwest::Client::new();
    for body in [
        serde_json::json!({"error": "maintenance"}),
        serde_json::json!([
            {"name": "saves/slot1.sav", "hash": "abc"},
            {"name": "saves/slot2.sav"}
        ]),
    ] {
        endpoints_server.reset().await;
        Mock::given(method("GET"))
            .and(path("/v1/4242/5555"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&body))
            .mount(&endpoints_server)
            .await;
        let result = cloud_client(&endpoints, &client).list().await;
        assert!(result.is_err(), "{body} was accepted: {result:?}");
    }

    endpoints_server.reset().await;
    Mock::given(method("GET"))
        .and(path("/v1/4242/5555"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&endpoints_server)
        .await;
    assert!(
        cloud_client(&endpoints, &client)
            .list()
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn identical_copies_are_recorded_so_later_edits_upload() {
    let server = MockServer::start().await;
    let (_d, root) = temp();
    let saves = root.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    std::fs::write(saves.join("slot1.sav"), b"progress 7").unwrap();
    let locations = vec![SaveLocation {
        name: "saves".into(),
        path: saves.clone(),
    }];
    let remote = vec![RemoteFile {
        name: "saves/slot1.sav".into(),
        md5: "cloud-v7".into(),
        last_modified: None,
    }];
    Mock::given(method("GET"))
        .and(path("/v1/4242/5555/saves/slot1.sav"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-encoding", "gzip")
                .set_body_bytes(gzip(b"progress 7")),
        )
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/v1/4242/5555/saves/slot1.sav"))
        .and(GzipUpload(b"progress 8"))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&server)
        .await;
    let endpoints = Endpoints::all(&server.uri());
    let client = reqwest::Client::new();
    let cloud_client = cloud_client(&endpoints, &client);

    let mut state = SyncState::default();
    let plan = cloud::plan(&cloud::scan_local(&locations).unwrap(), &remote, &state).unwrap();
    let unresolved = cloud::apply(
        &cloud_client,
        &locations,
        &plan,
        &BTreeMap::new(),
        &mut state,
        &mut || Ok(()),
    )
    .await
    .unwrap();
    assert!(unresolved.is_empty());

    std::fs::write(saves.join("slot1.sav"), b"progress 8").unwrap();
    let plan = cloud::plan(&cloud::scan_local(&locations).unwrap(), &remote, &state).unwrap();
    assert_eq!(plan.upload, ["saves/slot1.sav"]);
    assert!(plan.conflicts.is_empty());
    cloud::apply(
        &cloud_client,
        &locations,
        &plan,
        &BTreeMap::new(),
        &mut state,
        &mut || Ok(()),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn cloud_names_cannot_write_outside_the_save_location() {
    let server = MockServer::start().await;
    let (_d, root) = temp();
    let saves = root.join("saves");
    std::fs::create_dir_all(&saves).unwrap();
    let outside = root.join("outside.txt");
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"payload".to_vec()))
        .mount(&server)
        .await;
    let endpoints = Endpoints::all(&server.uri());
    let client = reqwest::Client::new();
    let cloud_client = cloud_client(&endpoints, &client);
    let locations = vec![SaveLocation {
        name: "saves".into(),
        path: saves,
    }];
    for name in [format!("saves/{outside}"), "saves/../outside.txt".into()] {
        let remote = vec![RemoteFile {
            name: name.clone(),
            md5: "cloud".into(),
            last_modified: None,
        }];
        let mut state = SyncState::default();
        let plan = cloud::plan(&BTreeMap::new(), &remote, &state).unwrap();
        assert_eq!(plan.download, [name.as_str()]);
        let result = cloud::apply(
            &cloud_client,
            &locations,
            &plan,
            &BTreeMap::new(),
            &mut state,
            &mut || Ok(()),
        )
        .await;
        assert!(result.is_err(), "{name} was accepted");
    }
    assert!(!outside.exists());
}

/// Serves one chunk over raw TCP; the first response promises the full body but the
/// connection is closed half way through.
#[tokio::test]
async fn chunk_survives_connection_dropped_mid_stream() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let c = chunk(7, 200_000);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let body = c.compressed.clone();
    let served = Arc::new(AtomicUsize::new(0));
    let served_srv = served.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let body = body.clone();
            let n = served_srv.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let cut = if n == 0 { body.len() / 2 } else { body.len() };
                let _ = sock.write_all(&body[..cut]).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    let files = vec![sable_providers::gog::depot::FileJob {
        path: "big.bin".into(),
        size: c.data.len() as u64,
        md5: None,
        executable: false,
        pieces: vec![sable_providers::gog::depot::Piece::V2 {
            compressed_md5: c.cmd5.clone(),
            md5: c.md5.clone(),
            size: c.data.len() as u64,
            compressed_size: c.compressed.len() as u64,
        }],
    }];
    let (_d, dest) = temp();
    let base = format!("http://{addr}/cdn");
    let client = reqwest::Client::new();
    Downloader {
        client: &client,
        cdn_base: &base,
        concurrency: 1,
    }
    .run(&files, &dest, &PauseHandle::default(), &|_| {})
    .await
    .unwrap();
    assert_eq!(served.load(Ordering::SeqCst), 2);
    assert_eq!(std::fs::read(dest.join("big.bin")).unwrap(), c.data);
}
