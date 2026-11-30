//! Decoding, resizing and WebP/PNG encoding of artwork, plus palette extraction.

use camino::{Utf8Path, Utf8PathBuf};
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat};
use sable_core::SableError;
use sable_core::records::{MediaKind, Oklch};

use crate::color::{self, Palette};

#[derive(Clone, Debug, PartialEq)]
pub struct Processed {
    pub path: Utf8PathBuf,
    pub width: u32,
    pub height: u32,
    pub accent: Option<Oklch>,
    pub secondary: Option<Oklch>,
}

fn invalid(path: &Utf8Path, err: impl std::fmt::Display) -> SableError {
    SableError::invalid(format!("{path}: {err}"))
}

/// Crops to the target aspect ratio in source pixels, then resizes, so memory stays
/// proportional to the source and output however extreme the aspect ratio.
fn cover_fit(img: &DynamicImage, w: u32, h: u32) -> DynamicImage {
    let (iw, ih) = img.dimensions();
    let (cw, ch) = if u64::from(iw) * u64::from(h) > u64::from(ih) * u64::from(w) {
        (
            (u64::from(ih) * u64::from(w) / u64::from(h)).max(1) as u32,
            ih,
        )
    } else {
        (
            iw,
            (u64::from(iw) * u64::from(h) / u64::from(w)).max(1) as u32,
        )
    };
    img.crop_imm((iw - cw) / 2, (ih - ch) / 2, cw, ch)
        .resize_exact(w, h, FilterType::Lanczos3)
}

fn fit_within(img: &DynamicImage, w: u32, h: u32) -> DynamicImage {
    let (iw, ih) = img.dimensions();
    if iw <= w && ih <= h {
        img.clone()
    } else {
        img.resize(w, h, FilterType::Lanczos3)
    }
}

fn save_atomic(img: &DynamicImage, out: &Utf8Path, fmt: ImageFormat) -> Result<(), SableError> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = Utf8PathBuf::from(format!("{out}.tmp"));
    img.to_rgba8()
        .save_with_format(&tmp, fmt)
        .map_err(|e| invalid(&tmp, e))?;
    std::fs::rename(&tmp, out)?;
    Ok(())
}

pub fn palette_of(img: &DynamicImage) -> Palette {
    let small = img.thumbnail(64, 64).to_rgba8();
    let (dominant, secondary) = color::dominant_colors(
        small
            .pixels()
            .filter(|p| p.0[3] > 128)
            .map(|p| [p.0[0], p.0[1], p.0[2]]),
    );
    color::palette_from(dominant, secondary)
}

/// Converts `src` into Sable's cached WebP form for `kind` at `out_dir/<kind>.webp`.
pub fn process(
    src: &Utf8Path,
    kind: MediaKind,
    out_dir: &Utf8Path,
) -> Result<Processed, SableError> {
    // Downloaded artwork has no reliable extension, so the format comes from the contents.
    let img = image::ImageReader::open(src)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| invalid(src, e))?
        .decode()
        .map_err(|e| invalid(src, e))?;
    let shaped = match kind {
        MediaKind::Cover => cover_fit(&img, 600, 900),
        MediaKind::HeroBanner => fit_within(&img, 1920, 1080),
        MediaKind::Logo => fit_within(&img, 800, 400),
        MediaKind::Icon => cover_fit(&img, 256, 256),
    };
    let path = out_dir.join(format!("{}.webp", kind.as_str()));
    save_atomic(&shaped, &path, ImageFormat::WebP)?;
    let (width, height) = shaped.dimensions();
    let (accent, secondary) = match kind {
        MediaKind::Cover | MediaKind::HeroBanner => {
            let p = palette_of(&img);
            (Some(p.accent), Some(p.background))
        }
        _ => (None, None),
    };
    Ok(Processed {
        path,
        width,
        height,
        accent,
        secondary,
    })
}

/// Decodes an embedded Windows `.ico` and writes a 256x256 PNG atomically to `out`.
pub fn ico_to_png(ico: &[u8], out: &Utf8Path) -> Result<Utf8PathBuf, SableError> {
    let img =
        image::load_from_memory_with_format(ico, ImageFormat::Ico).map_err(|e| invalid(out, e))?;
    save_atomic(&cover_fit(&img, 256, 256), out, ImageFormat::Png)?;
    Ok(out.to_path_buf())
}
