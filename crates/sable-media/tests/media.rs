#![allow(clippy::unwrap_used, clippy::expect_used)]

use camino::Utf8PathBuf;
use image::{Rgb, RgbImage};
use sable_core::SableError;
use sable_core::records::MediaKind;
use sable_media::color::{self, CANVAS_BASE, TEXT_PRIMARY, contrast, oklch_to_srgb};
use sable_media::fetch::{ArtworkQuery, Fetcher, MAX_ARTWORK_BYTES};
use sable_media::thumbs;
use wiremock::matchers::{header, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap();
    (d, p)
}

fn solid(w: u32, h: u32, c: [u8; 3]) -> RgbImage {
    RgbImage::from_pixel(w, h, Rgb(c))
}

/// Contrast of the palette against the fixed interface colours.
fn check(name: &str, img: RgbImage) -> (f32, f32) {
    let p = thumbs::palette_of(&image::DynamicImage::ImageRgb8(img));
    let accent = contrast(oklch_to_srgb(p.accent), color::Rgb::from_hex(CANVAS_BASE));
    let text = contrast(
        color::Rgb::from_hex(TEXT_PRIMARY),
        oklch_to_srgb(p.background),
    );
    assert!(
        accent >= 4.5,
        "{name}: accent contrast {accent:.2} ({:?})",
        p.accent
    );
    assert!(
        text >= 4.5,
        "{name}: text contrast {text:.2} ({:?})",
        p.background
    );
    assert!(
        p.accent[0] >= 0.72,
        "{name}: accent lightness {:?}",
        p.accent
    );
    assert!(
        p.background[0] <= 0.24,
        "{name}: background lightness {:?}",
        p.background
    );
    (accent, text)
}

#[test]
fn adversarial_covers_keep_wcag_contrast() {
    check("pure white", solid(60, 90, [255, 255, 255]));
    check("pure black", solid(60, 90, [0, 0, 0]));
    check("neon magenta", solid(60, 90, [255, 0, 255]));
    check("neon green", solid(60, 90, [57, 255, 20]));
    check("dark navy", solid(60, 90, [10, 12, 60]));
    check("mid grey", solid(60, 90, [128, 128, 128]));
    let mut split = solid(60, 90, [255, 40, 40]);
    for y in 45..90 {
        for x in 0..60 {
            split.put_pixel(x, y, Rgb([20, 220, 255]));
        }
    }
    check("red and cyan", split);
}

#[test]
fn hue_follows_the_artwork_and_achromatic_falls_back() {
    let red = thumbs::palette_of(&image::DynamicImage::ImageRgb8(solid(
        40,
        40,
        [200, 30, 30],
    )));
    assert!(
        red.accent[2] < 40.0 || red.accent[2] > 340.0,
        "{:?}",
        red.accent
    );
    let white = thumbs::palette_of(&image::DynamicImage::ImageRgb8(solid(
        40,
        40,
        [255, 255, 255],
    )));
    assert!((white.accent[2] - color::FALLBACK_ACCENT[2]).abs() < 1.0);
}

#[test]
fn thumbnails_have_exact_shapes() {
    let (_d, root) = temp();
    let wide = root.join("wide.png");
    solid(1600, 400, [30, 90, 200]).save(&wide).unwrap();
    let cover = thumbs::process(&wide, MediaKind::Cover, &root.join("out")).unwrap();
    assert_eq!((cover.width, cover.height), (600, 900));
    let cover_name = cover.path.file_name().unwrap();
    assert!(
        cover_name.starts_with("cover_2x3-")
            && cover_name.ends_with(".webp")
            && cover_name.len() == "cover_2x3-".len() + 12 + ".webp".len(),
        "unexpected cover filename: {cover_name}"
    );
    let decoded = image::open(&cover.path).unwrap();
    assert_eq!(image::GenericImageView::dimensions(&decoded), (600, 900));
    assert!(cover.accent.is_some());
    let hero = thumbs::process(&wide, MediaKind::HeroBanner, &root.join("out")).unwrap();
    assert_eq!(
        (hero.width, hero.height),
        (1600, 400),
        "smaller heroes are not upscaled"
    );
    let icon = thumbs::process(&wide, MediaKind::Icon, &root.join("out")).unwrap();
    assert_eq!((icon.width, icon.height), (256, 256));
    assert!(thumbs::process(&root.join("missing.png"), MediaKind::Cover, &root).is_err());
}

#[tokio::test]
async fn fetched_store_covers_are_processed() {
    let server = MockServer::start().await;
    let mut png = std::io::Cursor::new(Vec::new());
    solid(60, 90, [200, 30, 30])
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    Mock::given(path("/cover.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png.into_inner()))
        .mount(&server)
        .await;
    let (_d, root) = temp();
    let client = reqwest::Client::new();
    let fetcher = Fetcher {
        steamgriddb_api: server.uri(),
        steam_cdn: server.uri(),
        steam_store_api: server.uri(),
        gog_catalog_api: server.uri(),
        ..Fetcher::new(&client)
    };
    let got = fetcher
        .fetch(
            &ArtworkQuery {
                title: "Example".into(),
                steam_appid: None,
                store_cover: Some(format!("{}/cover.png", server.uri())),
            },
            &root,
            &[MediaKind::Cover],
        )
        .await;
    assert_eq!(got.len(), 1);
    let cover = thumbs::process(&got[0].1, MediaKind::Cover, &root.join("out")).unwrap();
    assert_eq!((cover.width, cover.height), (600, 900));
}

#[tokio::test]
async fn fetches_from_steam_cdn_and_steamgriddb() {
    let server = MockServer::start().await;
    let png = {
        let mut buf = std::io::Cursor::new(Vec::new());
        solid(10, 15, [1, 2, 3])
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    };
    Mock::given(path("/steam/apps/292030/library_600x900_2x.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png.clone()))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/292030/library_hero.jpg"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/292030/logo.png"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(path("/games/steam/292030"))
        .and(header("authorization", "Bearer k"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": {"id": 77}})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/heroes/game/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"data": [{"url": format!("{}/img/hero.png", server.uri())}]}),
        ))
        .mount(&server)
        .await;
    Mock::given(path("/logos/game/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": []})))
        .mount(&server)
        .await;
    Mock::given(path("/icons/game/77"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(path("/img/hero.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png))
        .mount(&server)
        .await;

    let (_d, root) = temp();
    let client = reqwest::Client::new();
    let fetcher = Fetcher {
        steamgriddb_api: server.uri(),
        steamgriddb_key: Some("k".into()),
        steam_cdn: server.uri(),
        steam_store_api: server.uri(),
        gog_catalog_api: server.uri(),
        ..Fetcher::new(&client)
    };
    let got = fetcher
        .fetch(
            &ArtworkQuery {
                title: "The Witcher 3".into(),
                steam_appid: Some("292030".into()),
                store_cover: None,
            },
            &root,
            &[
                MediaKind::Cover,
                MediaKind::HeroBanner,
                MediaKind::Logo,
                MediaKind::Icon,
            ],
        )
        .await;
    let kinds: Vec<MediaKind> = got.iter().map(|(k, _)| *k).collect();
    assert_eq!(kinds, [MediaKind::Cover, MediaKind::HeroBanner]);
    assert!(got.iter().all(|(_, p)| p.is_file()));
}

#[tokio::test]
async fn resolves_steam_appid_and_fetches_only_missing_kinds() {
    let server = MockServer::start().await;
    let png = {
        let mut buf = std::io::Cursor::new(Vec::new());
        solid(10, 15, [4, 5, 6])
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    };
    Mock::given(path("/api/storesearch/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [
                {"id": 100, "name": "Hades II"},
                {"id": 1145360, "name": "Hades"}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/1145360/library_600x900_2x.jpg"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/1145360/library_600x900.jpg"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/1145360/header.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png.clone()))
        .mount(&server)
        .await;
    Mock::given(path("/steam/apps/1145360/library_hero.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(png))
        .mount(&server)
        .await;

    let (_d, root) = temp();
    let client = reqwest::Client::new();
    let fetcher = Fetcher {
        steam_cdn: server.uri(),
        steam_store_api: server.uri(),
        gog_catalog_api: server.uri(),
        ..Fetcher::new(&client)
    };
    assert_eq!(
        fetcher.resolve_steam_appid("Hades!").await.as_deref(),
        Some("1145360")
    );
    let got = fetcher
        .fetch(
            &ArtworkQuery {
                title: "Hades".into(),
                steam_appid: None,
                store_cover: None,
            },
            &root,
            &[MediaKind::Cover],
        )
        .await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, MediaKind::Cover);
}

#[tokio::test]
async fn search_candidates_combines_and_deduplicates_sources() {
    let server = MockServer::start().await;
    Mock::given(path("/api/storesearch/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items": [
                {"id": 292030, "name": "The Witcher 3: Wild Hunt"},
                {"id": 20920, "name": "The Witcher 2"}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(path("/games/steam/292030"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": {"id": 88}})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/grids/game/88"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {"url": format!("{}/sgdb/1.png", server.uri()), "thumb": format!("{}/sgdb/1t.png", server.uri()), "width": 600, "height": 900},
                {"url": format!("{}/steam/apps/292030/library_600x900.jpg", server.uri()), "thumb": "dup"}
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(path("/v1/catalog"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "products": [
                {"title": "The Witcher 3", "coverVertical": format!("{}/gog/cover.png", server.uri())}
            ]
        })))
        .mount(&server)
        .await;
    let gog_png = {
        let mut buf = std::io::Cursor::new(Vec::new());
        solid(4, 4, [10, 20, 30])
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    };
    Mock::given(path("/gog/cover.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(gog_png.clone()))
        .mount(&server)
        .await;
    Mock::given(path("/bad.html"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"<html>nope</html>".to_vec()))
        .mount(&server)
        .await;

    let (_d, root) = temp();
    let client = reqwest::Client::new();
    let fetcher = Fetcher {
        client: &client,
        steamgriddb_api: server.uri(),
        steamgriddb_key: Some("k".into()),
        steam_cdn: server.uri(),
        steam_store_api: server.uri(),
        gog_catalog_api: server.uri(),
    };
    let candidates = fetcher
        .search_candidates("The Witcher 3", MediaKind::Cover, Some("292030"))
        .await
        .unwrap();
    let urls: Vec<&str> = candidates.iter().map(|c| c.url.as_str()).collect();
    assert_eq!(urls.len(), 4);
    assert_eq!(candidates[0].source, "steam");
    assert!(candidates[0].url.ends_with("/library_600x900.jpg"));
    assert_eq!(candidates[0].url, candidates[0].thumb_url);
    assert!(
        candidates
            .iter()
            .any(|c| c.source == "steamgriddb" && c.width == Some(600))
    );
    assert!(candidates.iter().any(|c| c.source == "gog"));

    let dl = fetcher
        .download_to(
            &format!("{}/gog/cover.png", server.uri()),
            &root.join("dl.png"),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read(dl).unwrap(), gog_png);

    let non_image = fetcher
        .download_to(&format!("{}/bad.html", server.uri()), &root.join("bad.png"))
        .await;
    assert!(matches!(non_image, Err(SableError::InvalidInput { .. })));
    assert!(!root.join("bad.png").exists());
}

#[test]
fn replacing_artwork_writes_new_filename_and_removes_old() {
    let (_d, root) = temp();
    let out = root.join("out");
    let red = root.join("red.png");
    let blue = root.join("blue.png");
    solid(60, 90, [200, 30, 30]).save(&red).unwrap();
    solid(60, 90, [30, 60, 200]).save(&blue).unwrap();

    let first = thumbs::process(&red, MediaKind::Cover, &out).unwrap();
    assert!(first.path.is_file());

    let legacy = out.join("cover_2x3.webp");
    let unrelated = out.join("hero_banner-deadbeef0000.webp");
    std::fs::write(&legacy, b"legacy").unwrap();
    std::fs::write(&unrelated, b"keep").unwrap();

    let second = thumbs::process(&blue, MediaKind::Cover, &out).unwrap();
    assert_ne!(second.path, first.path);
    assert!(second.path.is_file());
    // Old files remain intact until the database commit succeeds and prune_stale runs.
    assert!(first.path.is_file());
    assert!(legacy.is_file());
    assert!(unrelated.is_file());

    thumbs::prune_stale(&out, MediaKind::Cover, &second.path);
    assert!(second.path.is_file());
    assert!(!first.path.exists());
    assert!(!legacy.exists());
    assert!(unrelated.is_file());
}

#[tokio::test]
async fn fetch_rejects_bad_schemes_oversized_and_falls_back_on_sgdb_404() {
    let server = MockServer::start().await;
    Mock::given(path("/huge.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0u8; MAX_ARTWORK_BYTES + 1]))
        .mount(&server)
        .await;
    Mock::given(path("/games/steam/999"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(path("/search/autocomplete/Example%20Game"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": [{"id": 555}]})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/grids/game/555"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"url": format!("{}/sgdb/fallback.png", server.uri())}]
        })))
        .mount(&server)
        .await;

    let (_d, root) = temp();
    let client = reqwest::Client::new();
    let fetcher = Fetcher {
        client: &client,
        steamgriddb_api: server.uri(),
        steamgriddb_key: Some("k".into()),
        steam_cdn: server.uri(),
        steam_store_api: server.uri(),
        gog_catalog_api: server.uri(),
    };

    let bad_scheme = fetcher
        .download_to("file:///etc/passwd", &root.join("bad.png"))
        .await;
    assert!(matches!(bad_scheme, Err(SableError::InvalidInput { .. })));

    let too_big = fetcher
        .download_to(
            &format!("{}/huge.bin", server.uri()),
            &root.join("huge.bin"),
        )
        .await;
    assert!(matches!(too_big, Err(SableError::InvalidInput { .. })));

    let fallback = fetcher
        .search_candidates("Example Game", MediaKind::Cover, Some("999"))
        .await
        .unwrap();
    assert!(
        fallback
            .iter()
            .any(|c| c.source == "steamgriddb" && c.url.ends_with("/sgdb/fallback.png"))
    );

    let invalid_appid = fetcher
        .search_candidates("Example Game", MediaKind::Cover, Some("../bad"))
        .await
        .unwrap();
    assert!(!invalid_appid.iter().any(|c| c.url.contains("../bad")));
}
