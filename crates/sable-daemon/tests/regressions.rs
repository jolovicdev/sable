//! Daemon end-to-end regression tests for artwork rollback, account-scoped
//! achievements, atomic partial config patches, and explicit metadata failures.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use camino::Utf8PathBuf;
use common::Env;
use sable_core::records::MediaKind;
use sable_ipc::{AddLocalGame, MediaInput};

/// Minimal valid 1x1 RGB PNGs with two distinct colors so processed hashes differ.
fn png_red() -> Vec<u8> {
    let mut img = Vec::new();
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in tag.iter().chain(data.iter()) {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    img.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    chunk(&mut img, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut enc, &[0, 255, 0, 0]).unwrap();
    let idat = enc.finish().unwrap();
    chunk(&mut img, b"IDAT", &idat);
    chunk(&mut img, b"IEND", &[]);
    img
}

fn png_blue() -> Vec<u8> {
    let mut img = Vec::new();
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in tag.iter().chain(data.iter()) {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    img.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    chunk(&mut img, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]);
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut enc, &[0, 0, 64, 255]).unwrap();
    let idat = enc.finish().unwrap();
    chunk(&mut img, b"IDAT", &idat);
    chunk(&mut img, b"IEND", &[]);
    img
}

#[tokio::test]
async fn failed_artwork_db_commit_preserves_existing_cover_and_cleans_orphan() {
    let mut env = Env::new();
    env.start_daemon();
    let client = env.client().await;
    let root = Utf8PathBuf::from_path_buf(env.root.clone()).unwrap();
    let exe = root.join("game.sh");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();

    let added = client
        .add_local_game(AddLocalGame {
            title: "Cover Test".into(),
            executable: exe,
            runner: "linux-native".into(),
            platform: None,
            args: vec![],
            working_dir: None,
            install_dir: None,
        })
        .await
        .unwrap();
    let slug = added.game.slug.clone();

    let first_png = root.join("cover-1.png");
    let second_png = root.join("cover-2.png");
    std::fs::write(&first_png, png_red()).unwrap();
    std::fs::write(&second_png, png_blue()).unwrap();

    client
        .set_media(
            slug.clone(),
            MediaKind::Cover,
            MediaInput::LocalFile(first_png),
        )
        .await
        .unwrap();

    let before = client.get_game(slug.clone()).await.unwrap();
    let original_cover = before
        .media
        .iter()
        .find(|m| m.kind == MediaKind::Cover)
        .expect("initial cover missing")
        .local_path
        .clone();
    assert!(original_cover.is_file());

    // Force the SQLite media_assets update to fail.
    let db_path = Utf8PathBuf::from_path_buf(env.root.join("data/sable/library.db")).unwrap();
    let db = sable_db::Db::open(&db_path).unwrap();
    db.write(|tx| {
        tx.execute_batch(
            "CREATE TRIGGER fail_media_update BEFORE UPDATE ON media_assets \
             BEGIN SELECT RAISE(ABORT, 'injected db failure'); END;",
        )?;
        Ok(())
    })
    .await
    .unwrap();

    let res = client
        .set_media(
            slug.clone(),
            MediaKind::Cover,
            MediaInput::LocalFile(second_png),
        )
        .await;
    assert!(res.is_err(), "set_media should propagate DB write failure");

    db.write(|tx| {
        tx.execute_batch("DROP TRIGGER fail_media_update;")?;
        Ok(())
    })
    .await
    .unwrap();

    let after = client.get_game(slug).await.unwrap();
    let after_cover = after
        .media
        .iter()
        .find(|m| m.kind == MediaKind::Cover)
        .expect("working cover row disappeared")
        .local_path
        .clone();
    assert_eq!(after_cover, original_cover);
    assert!(
        original_cover.is_file(),
        "working cover file was deleted despite failed DB commit"
    );
    // Only the original working cover should exist in the media directory (no leaked orphan).
    let files: Vec<_> = std::fs::read_dir(original_cover.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(files, vec![original_cover.file_name().unwrap().to_string()]);
}
