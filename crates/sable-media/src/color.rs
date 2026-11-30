//! OKLab/OKLCH conversions, WCAG contrast, and palette extraction from artwork.
//!
//! Artwork supplies the accent colour of the interface. Whatever the cover looks
//! like (pure white, pure black, neon), the extracted accent stays readable on the
//! dark canvas and primary text stays readable on the tinted background.

use sable_core::records::Oklch;

/// sRGB colour with components in 0..=1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl Rgb {
    pub fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xff) as f32 / 255.0,
            g: ((hex >> 8) & 0xff) as f32 / 255.0,
            b: (hex & 0xff) as f32 / 255.0,
        }
    }

    pub fn from_u8(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
        }
    }

    pub fn to_u8(self) -> [u8; 3] {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        [c(self.r), c(self.g), c(self.b)]
    }

    fn in_gamut(self) -> bool {
        let ok = |v: f32| (-0.0005..=1.0005).contains(&v);
        ok(self.r) && ok(self.g) && ok(self.b)
    }
}

fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// WCAG relative luminance.
pub fn luminance(c: Rgb) -> f32 {
    0.2126 * to_linear(c.r) + 0.7152 * to_linear(c.g) + 0.0722 * to_linear(c.b)
}

/// WCAG contrast ratio, 1..=21.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn srgb_to_oklab(c: Rgb) -> [f32; 3] {
    let (r, g, b) = (to_linear(c.r), to_linear(c.g), to_linear(c.b));
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_99 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

pub fn oklab_to_srgb([l, a, b]: [f32; 3]) -> Rgb {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    Rgb {
        r: from_linear(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_),
        g: from_linear(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_),
        b: from_linear(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_),
    }
}

pub fn oklab_to_oklch([l, a, b]: [f32; 3]) -> Oklch {
    let c = (a * a + b * b).sqrt();
    let h = b.atan2(a).to_degrees().rem_euclid(360.0);
    [l, c, h]
}

pub fn oklch_to_oklab([l, c, h]: Oklch) -> [f32; 3] {
    let r = h.to_radians();
    [l, c * r.cos(), c * r.sin()]
}

/// sRGB for an OKLCH colour, reducing chroma until it fits the sRGB gamut.
pub fn oklch_to_srgb(mut lch: Oklch) -> Rgb {
    for _ in 0..40 {
        let rgb = oklab_to_srgb(oklch_to_oklab(lch));
        if rgb.in_gamut() {
            return rgb;
        }
        lch[1] *= 0.9;
    }
    let rgb = oklab_to_srgb(oklch_to_oklab([lch[0], 0.0, lch[2]]));
    Rgb {
        r: rgb.r.clamp(0.0, 1.0),
        g: rgb.g.clamp(0.0, 1.0),
        b: rgb.b.clamp(0.0, 1.0),
    }
}

/// Fixed interface colours the palette is checked against.
pub const CANVAS_BASE: u32 = 0x0B0D10;
pub const TEXT_PRIMARY: u32 = 0xF2F4F8;
/// Accent used when artwork has no usable hue (`#7AA2F7`).
pub const FALLBACK_ACCENT: Oklch = [0.7236, 0.1188, 264.05];
const ACCENT_MIN_L: f32 = 0.72;
const ACCENT_MAX_C: f32 = 0.14;
const BACKGROUND_MAX_L: f32 = 0.24;
const BACKGROUND_MAX_C: f32 = 0.05;
const MIN_CONTRAST: f32 = 4.5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Foreground accent for controls and highlights.
    pub accent: Oklch,
    /// Tint for backgrounds behind text.
    pub background: Oklch,
}

fn adjust_until_readable(mut lch: Oklch, against: Rgb, step: f32) -> Oklch {
    while contrast(oklch_to_srgb(lch), against) < MIN_CONTRAST
        && ((step > 0.0 && lch[0] < 1.0) || (step < 0.0 && lch[0] > 0.0))
    {
        lch[0] = (lch[0] + step).clamp(0.0, 1.0);
    }
    lch
}

/// Clamps a dominant artwork colour into the accent and background ranges.
pub fn palette_from(dominant: Option<Oklch>, secondary: Option<Oklch>) -> Palette {
    let base = dominant.filter(|c| c[1] >= 0.03).unwrap_or(FALLBACK_ACCENT);
    let accent = adjust_until_readable(
        [
            base[0].clamp(ACCENT_MIN_L, 0.86),
            base[1].min(ACCENT_MAX_C),
            base[2],
        ],
        Rgb::from_hex(CANVAS_BASE),
        0.01,
    );
    let tint = secondary.filter(|c| c[1] >= 0.03).unwrap_or(base);
    let background = adjust_until_readable(
        [
            tint[0].min(BACKGROUND_MAX_L),
            tint[1].min(BACKGROUND_MAX_C),
            tint[2],
        ],
        Rgb::from_hex(TEXT_PRIMARY),
        -0.01,
    );
    Palette { accent, background }
}

/// Dominant and secondary colours of an image, favouring saturated, frequent colours.
pub fn dominant_colors(pixels: impl Iterator<Item = [u8; 3]>) -> (Option<Oklch>, Option<Oklch>) {
    const HUE_BINS: usize = 24;
    let mut bins = [(0.0f32, [0.0f32; 3], 0u32); HUE_BINS];
    let mut total = 0u32;
    for [r, g, b] in pixels {
        total += 1;
        let lab = srgb_to_oklab(Rgb::from_u8(r, g, b));
        let lch = oklab_to_oklch(lab);
        if lch[1] < 0.03 || lch[0] < 0.12 || lch[0] > 0.97 {
            continue;
        }
        let bin = ((lch[2] / 360.0 * HUE_BINS as f32) as usize).min(HUE_BINS - 1);
        // Weight by chroma so a small saturated area beats a large muddy one.
        let w = lch[1];
        bins[bin].0 += w;
        bins[bin].1[0] += lab[0] * w;
        bins[bin].1[1] += lab[1] * w;
        bins[bin].1[2] += lab[2] * w;
        bins[bin].2 += 1;
    }
    if total == 0 {
        return (None, None);
    }
    let mut order: Vec<usize> = (0..HUE_BINS)
        .filter(|i| bins[*i].2 * 200 >= total)
        .collect();
    order.sort_by(|a, b| bins[*b].0.total_cmp(&bins[*a].0));
    let color = |i: usize| {
        let (w, sum, _) = bins[i];
        oklab_to_oklch([sum[0] / w, sum[1] / w, sum[2] / w])
    };
    let first = order.first().map(|i| color(*i));
    let second = first.and_then(|f| {
        order.iter().skip(1).map(|i| color(*i)).find(|c| {
            let d = (c[2] - f[2]).abs();
            d.min(360.0 - d) > 40.0
        })
    });
    (first, second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_round_trips_and_matches_reference() {
        let white = srgb_to_oklab(Rgb::from_hex(0xffffff));
        assert!((white[0] - 1.0).abs() < 1e-3 && white[1].abs() < 1e-3);
        let accent = oklab_to_oklch(srgb_to_oklab(Rgb::from_hex(0x7AA2F7)));
        assert!((accent[0] - FALLBACK_ACCENT[0]).abs() < 0.01, "{accent:?}");
        assert!((accent[2] - FALLBACK_ACCENT[2]).abs() < 1.0, "{accent:?}");
        let back = oklab_to_srgb(srgb_to_oklab(Rgb::from_hex(0x3ECF8E))).to_u8();
        assert_eq!(back, [0x3e, 0xcf, 0x8e]);
    }

    #[test]
    fn contrast_matches_wcag_examples() {
        assert!((contrast(Rgb::from_hex(0xffffff), Rgb::from_hex(0x000000)) - 21.0).abs() < 0.01);
        assert!(contrast(Rgb::from_hex(TEXT_PRIMARY), Rgb::from_hex(CANVAS_BASE)) > 15.0);
    }
}
