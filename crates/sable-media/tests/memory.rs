//! Runs alone in its own process so peak RSS reflects only the work under test.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use camino::Utf8PathBuf;
use image::{Rgb, RgbImage};
use sable_core::records::MediaKind;
use sable_media::thumbs;

fn peak_rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap()
}

#[test]
fn extreme_aspect_ratio_covers_use_bounded_memory() {
    let dir = tempfile::tempdir().unwrap();
    let root = Utf8PathBuf::from_path_buf(dir.path().to_path_buf()).unwrap();
    let src = root.join("thin.png");
    RgbImage::from_pixel(1, 300, Rgb([200, 30, 30]))
        .save(&src)
        .unwrap();
    let before = peak_rss_kib();
    let cover = thumbs::process(&src, MediaKind::Cover, &root.join("out")).unwrap();
    let grown_mib = (peak_rss_kib() - before) >> 10;
    assert_eq!((cover.width, cover.height), (600, 900));
    assert!(grown_mib < 64, "peak RSS grew by {grown_mib} MiB");
}
