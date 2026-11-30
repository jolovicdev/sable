#![allow(clippy::unwrap_used, clippy::expect_used)]

use camino::Utf8PathBuf;
use image::{Rgb, RgbImage};
use sable_core::records::MediaKind;
use sable_media::color::{self, CANVAS_BASE, TEXT_PRIMARY, contrast, oklch_to_srgb};
use sable_media::fetch::{ArtworkQuery, Fetcher};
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
    assert!(cover.path.as_str().ends_with("cover_2x3.webp"));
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
        client: &client,
        steamgriddb_api: server.uri(),
        steamgriddb_key: None,
        steam_cdn: server.uri(),
    };
    let got = fetcher
        .fetch(
            &ArtworkQuery {
                title: "Example".into(),
                steam_appid: None,
                store_cover: Some(format!("{}/cover.png", server.uri())),
            },
            &root,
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
        client: &client,
        steamgriddb_api: server.uri(),
        steamgriddb_key: Some("k".into()),
        steam_cdn: server.uri(),
    };
    let got = fetcher
        .fetch(
            &ArtworkQuery {
                title: "The Witcher 3".into(),
                steam_appid: Some("292030".into()),
                store_cover: None,
            },
            &root,
        )
        .await;
    let kinds: Vec<MediaKind> = got.iter().map(|(k, _)| *k).collect();
    assert_eq!(kinds, [MediaKind::Cover, MediaKind::HeroBanner]);
    assert!(got.iter().all(|(_, p)| p.is_file()));
}
