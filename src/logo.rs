//! Logos: decoding (raster or SVG), the brand colour and pixel-art ramp they give a cell, GitHub's
//! default identicon, the bare mark with any app-icon or disc "plate" removed, and colour reduction
//! so every frame fits one GIF palette.

use image::{RgbaImage, imageops::FilterType};
use std::collections::BTreeMap;

/// An opaque colour.
pub type Rgb = [u8; 3];

/// The ramp for a dark monochrome logo: git-koi's ink.
const NEUTRAL_DARK: [Rgb; 5] = [
    [0x18, 0x14, 0x25],
    [0x26, 0x2b, 0x44],
    [0x3a, 0x44, 0x66],
    [0x5a, 0x69, 0x88],
    [0x8b, 0x9b, 0xb4],
];
/// The ramp for a light monochrome logo: git-koi's white body.
const NEUTRAL_LIGHT: [Rgb; 5] = [
    [0x26, 0x2b, 0x44],
    [0x5a, 0x69, 0x88],
    [0x8b, 0x9b, 0xb4],
    [0xc0, 0xcb, 0xdc],
    [0xff, 0xff, 0xff],
];

/// A logo wider or taller than this is refused, and so is one that needs more than
/// `MAX_DECODE_BYTES` to decode: a website could serve a small file that unpacks into gigabytes.
const MAX_SIDE: u32 = 4096;
const MAX_DECODE_BYTES: u64 = 64 * 1024 * 1024;
/// Every logo is brought to at most this many pixels on its long side as soon as it is decoded,
/// and an SVG is rasterised at exactly this size.
const WORKING_SIDE: u32 = 512;
/// The alpha above which a pixel counts as drawn.
const VISIBLE_ALPHA: u8 = 40;
/// A mark whose opaque pixels average a luma above this is light: drawn for dark backgrounds.
const LIGHT_MARK: f64 = 0.62;
/// Plate removal is undone when it leaves fewer visible pixels than this: the logo was all plate.
const MIN_MARK_PIXELS: usize = 120;
/// Marks are isolated on a square canvas this many pixels wide.
const MARK_CANVAS: u32 = 256;
/// A silhouette is a plate (an app icon's square or a disc) when its bounding box is about square
/// and it fills more than this share of it.
const PLATE_ASPECT: std::ops::Range<f64> = 0.9..1.1;
const PLATE_FILL: f64 = 0.72;
/// How far in from the silhouette's edge, in pixels, the plate's colour is sampled.
const PLATE_RING: i64 = 4;
/// Pixels within this RGB distance of the plate colour vanish, and fade back in over the next
/// `PLATE_FADE`, so anti-aliased edges stay smooth.
const PLATE_DISTANCE: f64 = 30.0;
const PLATE_FADE: f64 = 50.0;
/// An identicon's two colours cover at least this share of the sampled pixels.
const IDENTICON_SHARE: f64 = 0.98;
/// A logo colour counts as the brand only with at least this HSL saturation, outside the
/// near-black and near-white lightness bands, over at least `MIN_BRAND_SAMPLES` of the 32×32
/// samples.
const MIN_BRAND_SATURATION: f64 = 0.25;
const BRAND_LIGHTNESS: std::ops::Range<f64> = 0.12..0.92;
const MIN_BRAND_SAMPLES: usize = 12;
/// Below this saturation a brand colour is a grey and gets a neutral ramp.
const GREY_SATURATION: f64 = 0.2;
/// k-means rounds: enough to settle for the few thousand samples a logo gives.
const KMEANS_ROUNDS: usize = 8;

/// Decodes a logo: SVG, rasterised at `WORKING_SIDE` px on its long side, or PNG, JPEG, ICO, WebP,
/// or the first frame of a GIF, shrunk to at most `WORKING_SIDE`. None for anything else, for an
/// image over the size limits, and for one that draws nothing.
pub fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    let img = if is_svg(bytes) {
        rasterize_svg(bytes)?
    } else {
        decode_raster(bytes)?
    };
    let img = fit(img, WORKING_SIDE);
    img.pixels().any(|p| p[3] > VISIBLE_ALPHA).then_some(img)
}

/// Whether `bytes` look like an SVG document: an `<svg` tag, in any case, within the first 2 KiB,
/// and no `<html` (a web page that merely contains an inline SVG).
pub fn is_svg(bytes: &[u8]) -> bool {
    let head = bytes[..bytes.len().min(2048)].to_ascii_lowercase();
    let has = |tag: &[u8]| head.windows(tag.len()).any(|w| w == tag);
    has(b"<svg") && !has(b"<html")
}

fn decode_raster(bytes: &[u8]) -> Option<RgbaImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    Some(reader.decode().ok()?.to_rgba8())
}

/// Rasterises an SVG at `WORKING_SIDE` px on its long side, with straight (not premultiplied) alpha.
fn rasterize_svg(bytes: &[u8]) -> Option<RgbaImage> {
    use resvg::usvg;
    // A logo comes from an arbitrary website, so `<image href>` is never followed: usvg's default
    // resolver would read whatever local file the href names, and could block on a pipe.
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options).ok()?;
    let size = tree.size();
    let scale = WORKING_SIDE as f32 / size.width().max(size.height());
    let (w, h) = (
        ((size.width() * scale).ceil() as u32).clamp(1, WORKING_SIDE),
        ((size.height() * scale).ceil() as u32).clamp(1, WORKING_SIDE),
    );
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut data = pixmap.take();
    for p in data.as_chunks_mut::<4>().0 {
        unpremultiply(p);
    }
    RgbaImage::from_raw(w, h, data)
}

/// `img` shrunk, if it is larger, to at most `side` px on its long side.
fn fit(img: RgbaImage, side: u32) -> RgbaImage {
    let long = img.width().max(img.height());
    if long <= side {
        return img;
    }
    let k = side as f64 / long as f64;
    resize(
        &img,
        (img.width() as f64 * k).round() as u32,
        (img.height() as f64 * k).round() as u32,
    )
}

/// Turns one premultiplied RGBA pixel back into straight alpha.
fn unpremultiply(p: &mut [u8]) {
    let a = p[3] as u32;
    if a > 0 && a < 255 {
        for c in &mut p[..3] {
            *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
        }
    }
}

/// Resizes with premultiplied alpha, so transparent pixels don't bleed a dark fringe into the edges.
fn resize(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let mut pre = img.clone();
    for p in pre.pixels_mut() {
        let a = p[3] as u32;
        for c in &mut p.0[..3] {
            *c = ((*c as u32 * a + 127) / 255) as u8;
        }
    }
    let mut out = image::imageops::resize(&pre, w.max(1), h.max(1), FilterType::Lanczos3);
    for p in out.pixels_mut() {
        unpremultiply(&mut p.0);
    }
    out
}

/// The image squashed to `side`², composited onto white.
fn sample(img: &RgbaImage, side: u32) -> Vec<[f64; 3]> {
    image::imageops::resize(img, side, side, FilterType::Triangle)
        .pixels()
        .map(|p| {
            let a = p[3] as f64 / 255.0;
            [0, 1, 2].map(|i| p[i] as f64 * a + 255.0 * (1.0 - a))
        })
        .collect()
}

/// GitHub's default identicon: #f0f0f0 corners and one other colour covering the rest. Identicons
/// are flat PNGs, so it counts exact colours on a grid of untouched pixels (a smoothing resize would
/// blend the block edges into colours of their own).
pub fn is_identicon(img: &RgbaImage) -> bool {
    let (w, h) = img.dimensions();
    if w < 32 || h < 32 {
        return false;
    }
    let at = |x: u32, y: u32| img.get_pixel(x, y).0;
    let grey = |p: [u8; 4]| p[3] == 255 && p[..3].iter().all(|&c| c.abs_diff(240) <= 8);
    if ![(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)]
        .iter()
        .all(|&(x, y)| grey(at(x, y)))
    {
        return false;
    }
    let mut seen: Vec<([u8; 4], usize)> = Vec::new();
    for y in (0..h).step_by((h / 64).max(1) as usize) {
        for x in (0..w).step_by((w / 64).max(1) as usize) {
            let p = at(x, y);
            match seen.iter_mut().find(|(c, _)| *c == p) {
                Some((_, n)) => *n += 1,
                None => seen.push((p, 1)),
            }
        }
    }
    seen.sort_unstable_by_key(|s| std::cmp::Reverse(s.1));
    let total: usize = seen.iter().map(|(_, n)| n).sum();
    (seen[0].1 + seen.get(1).map_or(0, |s| s.1)) as f64 / total as f64 >= IDENTICON_SHARE
}

/// The logo's brand colour: its most present saturated colour, or for a monochrome logo its main
/// non-white ink.
pub fn brand(img: &RgbaImage) -> [f64; 3] {
    let cl = kmeans(&sample(img, 32), 8);
    let saturation = |c: &[f64; 3]| {
        let [_, s, l] = rgb2hsl(*c);
        if BRAND_LIGHTNESS.contains(&l) { s } else { 0.0 }
    };
    let presence = |(c, n): &&([f64; 3], usize)| *n as f64 * saturation(c);
    let most_present = cl
        .iter()
        .filter(|(c, n)| saturation(c) > MIN_BRAND_SATURATION && *n > MIN_BRAND_SAMPLES)
        .max_by(|a, b| presence(a).total_cmp(&presence(b)));
    if let Some((colour, _)) = most_present {
        return *colour;
    }
    let mut ink: Vec<_> = cl.iter().filter(|(c, _)| rgb2hsl(*c)[2] < 0.85).collect();
    ink.sort_by_key(|q| std::cmp::Reverse(q.1));
    ink.first().map_or(cl[0].0, |q| q.0)
}

/// A stable, saturated colour for an owner with no usable logo.
pub fn monogram_brand(owner: &str) -> [f64; 3] {
    hsl2rgb([(fnv1a(owner) % 360) as f64, 0.65, 0.52]).map(f64::from)
}

/// The cell's 5-step pixel-art ramp (keyline, shadow, mid, light, highlight) round the brand colour,
/// with hue shifting: shadows drift towards blue, lights towards yellow.
pub fn ramp_from(brand: [f64; 3]) -> [Rgb; 5] {
    let [h, s, l] = rgb2hsl(brand);
    if s < GREY_SATURATION {
        return if l < 0.35 {
            NEUTRAL_DARK
        } else {
            NEUTRAL_LIGHT
        };
    }
    let l = l.clamp(0.4, 0.62);
    [
        [towards(h, 240.0, 30.0), s * 0.6, 0.13],
        [towards(h, 240.0, 15.0), s, l - 0.17],
        [h, s, l],
        [towards(h, 60.0, 12.0), s, l + 0.15],
        [towards(h, 60.0, 24.0), s * 0.8, (l + 0.3).min(0.92)],
    ]
    .map(hsl2rgb)
}

/// The nucleus tones (keyline, shadow, fill, light): pale behind a dark mark, the cell's own dark
/// tones behind a light one.
pub fn tones(ramp: &[Rgb; 5], light_mark: bool) -> [Rgb; 4] {
    if light_mark {
        return [ramp[0], ramp[0], ramp[1], ramp[2]];
    }
    let tint = |c: Rgb, t: f64| c.map(|v| (v as f64 + (255.0 - v as f64) * t).round() as u8);
    [
        ramp[0],
        tint(ramp[3], 0.3),
        tint(ramp[4], 0.6),
        [255, 255, 255],
    ]
}

/// The bare mark, at most `max_side` px on its long side, and whether it is light (made for dark
/// backgrounds). A square-ish, mostly filled silhouette (an app icon or a disc) loses its outer
/// colour. None when nothing visible is left.
pub fn mark(img: &RgbaImage, max_side: u32) -> Option<(RgbaImage, bool)> {
    let side = MARK_CANVAS;
    let k = side as f64 / img.width().max(img.height()) as f64;
    let (w, h) = (
        ((img.width() as f64 * k).round() as u32).clamp(1, side),
        ((img.height() as f64 * k).round() as u32).clamp(1, side),
    );
    let mut work = RgbaImage::new(side, side);
    image::imageops::overlay(
        &mut work,
        &resize(img, w, h),
        ((side - w) / 2) as i64,
        ((side - h) / 2) as i64,
    );
    remove_plate(&mut work);
    let (x0, y0, bw, bh, n) = bbox(&work, VISIBLE_ALPHA);
    if n == 0 {
        return None;
    }
    let k = max_side as f64 / bw.max(bh) as f64;
    let crop = image::imageops::crop_imm(&work, x0, y0, bw, bh).to_image();
    let out = resize(
        &crop,
        (bw as f64 * k).round() as u32,
        (bh as f64 * k).round() as u32,
    );
    let (mut n, mut l) = (0.0, 0.0);
    for p in out.pixels().filter(|p| p[3] > 128) {
        n += 1.0;
        l += (0.3 * p[0] as f64 + 0.59 * p[1] as f64 + 0.11 * p[2] as f64) / 255.0;
    }
    Some((out, n > 0.0 && l / n > LIGHT_MARK))
}

/// Bounding box (x, y, w, h) of pixels with alpha above `thr`, and their count.
fn bbox(img: &RgbaImage, thr: u8) -> (u32, u32, u32, u32, usize) {
    let (mut x0, mut y0, mut x1, mut y1, mut n) = (u32::MAX, u32::MAX, 0, 0, 0);
    for (x, y, _) in img.enumerate_pixels().filter(|(_, _, p)| p[3] > thr) {
        (x0, y0, x1, y1, n) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y), n + 1);
    }
    if n == 0 {
        (0, 0, 0, 0, 0)
    } else {
        (x0, y0, x1 - x0 + 1, y1 - y0 + 1, n)
    }
}

/// Removes an app icon's or a disc's plate: when the silhouette is about square and well filled
/// (`PLATE_ASPECT`, `PLATE_FILL`), the most common colour just inside its edge fades out. Undone
/// when too little is left, because then the logo was all plate.
///
/// Note: a shape heuristic. A square logo that is all mark would lose its edge colour; no real
/// logo has done so yet.
fn remove_plate(img: &mut RgbaImage) {
    let (x0, y0, w, h, n) = bbox(img, 128);
    let aspect = w as f64 / h.max(1) as f64;
    if n == 0 || !PLATE_ASPECT.contains(&aspect) || n as f64 / (w * h) as f64 <= PLATE_FILL {
        return;
    }
    // The plate's colour: the most common one on the silhouette's outer ring, in 4-bit buckets.
    let mut counts: BTreeMap<u16, (usize, Rgb)> = BTreeMap::new();
    let opaque = |x: i64, y: i64| {
        x >= 0
            && y >= 0
            && x < img.width() as i64
            && y < img.height() as i64
            && img.get_pixel(x as u32, y as u32)[3] > 128
    };
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let p = img.get_pixel(x, y);
            if p[3] <= 128
                || [
                    (PLATE_RING, 0),
                    (-PLATE_RING, 0),
                    (0, PLATE_RING),
                    (0, -PLATE_RING),
                ]
                .iter()
                .all(|&(dx, dy)| opaque(x as i64 + dx, y as i64 + dy))
            {
                continue;
            }
            let key = ((p[0] >> 4) as u16) << 8 | ((p[1] >> 4) as u16) << 4 | (p[2] >> 4) as u16;
            counts.entry(key).or_insert((0, [p[0], p[1], p[2]])).0 += 1;
        }
    }
    let Some(&(_, plate)) = counts.values().max_by_key(|(c, _)| *c) else {
        return;
    };
    let before = img.clone();
    for p in img.pixels_mut() {
        let d = (0..3)
            .map(|i| (p[i] as f64 - plate[i] as f64).powi(2))
            .sum::<f64>()
            .sqrt();
        p[3] = p[3].min((255.0 * ((d - PLATE_DISTANCE) / PLATE_FADE).clamp(0.0, 1.0)) as u8);
    }
    if bbox(img, VISIBLE_ALPHA).4 < MIN_MARK_PIXELS {
        *img = before;
    }
}

/// Reduces `px` to at most `k` colours (k-means) and returns each pixel's new colour.
pub fn quantize(px: &[[f64; 3]], k: usize) -> Vec<Rgb> {
    if px.is_empty() {
        return Vec::new();
    }
    let pal: Vec<Rgb> = kmeans(px, k)
        .into_iter()
        .map(|(c, _)| c.map(|v| v.round().clamp(0.0, 255.0) as u8))
        .collect();
    px.iter().map(|&c| nearest(c, &pal)).collect()
}

/// Composites `c` with opacity `a` (0–255) over `bg`.
pub fn over(c: [u8; 4], bg: Rgb) -> [f64; 3] {
    let a = c[3] as f64 / 255.0;
    [0, 1, 2].map(|i| c[i] as f64 * a + bg[i] as f64 * (1.0 - a))
}

/// A photo cropped to its centre square, `side`² px, composited onto white.
pub fn photo(img: &RgbaImage, side: u32) -> Vec<[f64; 3]> {
    let s = img.width().min(img.height());
    let crop = image::imageops::crop_imm(img, (img.width() - s) / 2, (img.height() - s) / 2, s, s)
        .to_image();
    resize(&crop, side, side)
        .pixels()
        .map(|p| over(p.0, [255, 255, 255]))
        .collect()
}

/// The palette colour closest to `c`, by luma-weighted distance.
fn nearest(c: [f64; 3], pal: &[Rgb]) -> Rgb {
    let d = |p: &Rgb| {
        0.3 * (p[0] as f64 - c[0]).powi(2)
            + 0.59 * (p[1] as f64 - c[1]).powi(2)
            + 0.11 * (p[2] as f64 - c[2]).powi(2)
    };
    *pal.iter()
        .min_by(|a, b| d(a).total_cmp(&d(b)))
        .expect("palette is never empty")
}

/// Up to `k` colour clusters of `px` and how many pixels each holds, empty clusters dropped. Plain
/// k-means seeded by farthest points, so the result is deterministic; logos give at most a few
/// thousand samples, so the quadratic cost doesn't matter.
fn kmeans(px: &[[f64; 3]], k: usize) -> Vec<([f64; 3], usize)> {
    let d2 = |a: &[f64; 3], b: &[f64; 3]| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>();
    let mut cs = vec![px[0]];
    while cs.len() < k {
        let (mut far, mut fd) = (px[0], -1.0);
        for p in px {
            let d = cs.iter().map(|c| d2(p, c)).fold(f64::INFINITY, f64::min);
            if d > fd {
                (far, fd) = (*p, d);
            }
        }
        if fd < 1.0 {
            break;
        }
        cs.push(far);
    }
    let mut n = vec![0; cs.len()];
    for _ in 0..KMEANS_ROUNDS {
        let mut sum = vec![[0.0; 4]; cs.len()];
        for p in px {
            let bi = (0..cs.len())
                .min_by(|&a, &b| d2(p, &cs[a]).total_cmp(&d2(p, &cs[b])))
                .expect("at least one centre");
            (0..3).for_each(|i| sum[bi][i] += p[i]);
            sum[bi][3] += 1.0;
        }
        for (c, s) in cs.iter_mut().zip(&sum) {
            if s[3] > 0.0 {
                *c = [s[0] / s[3], s[1] / s[3], s[2] / s[3]];
            }
        }
        n = sum.iter().map(|s| s[3] as usize).collect();
    }
    cs.into_iter().zip(n).filter(|&(_, n)| n > 0).collect()
}

/// RGB (0–255) to HSL: hue in degrees, saturation and lightness 0–1.
fn rgb2hsl([r, g, b]: [f64; 3]) -> [f64; 3] {
    let (r, g, b) = (r / 255.0, g / 255.0, b / 255.0);
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((mx + mn) / 2.0, mx - mn);
    if d == 0.0 {
        return [0.0, 0.0, l];
    }
    let h = if mx == r {
        ((g - b) / d + 6.0) % 6.0
    } else if mx == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [h * 60.0, d / (1.0 - (2.0 * l - 1.0).abs()), l]
}

/// HSL (hue in degrees, saturation and lightness 0–1) to RGB.
fn hsl2rgb([h, s, l]: [f64; 3]) -> Rgb {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let (r, g, b) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + l - c / 2.0) * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// Hue `h` turned at most `deg` degrees towards hue `to`, the short way round.
fn towards(h: f64, to: f64, deg: f64) -> f64 {
    let diff = (to - h + 540.0) % 360.0 - 180.0;
    (h + diff.signum() * diff.abs().min(deg) + 360.0) % 360.0
}

/// FNV-1a, the seed for everything that must stay the same from one day to the next.
pub fn fnv1a(s: &str) -> u32 {
    s.chars()
        .fold(2166136261u32, |h, c| (h ^ c as u32).wrapping_mul(16777619))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn identicon_is_recognised_and_a_logo_is_not() {
        // 5×5 blocks of one colour on #f0f0f0, like GitHub's default
        let ident = RgbaImage::from_fn(420, 420, |x, y| {
            let (bx, by) = (
                (x as i32 - 35).div_euclid(70),
                (y as i32 - 35).div_euclid(70),
            );
            let on = (0..5).contains(&bx) && (0..5).contains(&by) && (bx + by) % 2 == 0;
            Rgba(if on {
                [204, 106, 155, 255]
            } else {
                [240, 240, 240, 255]
            })
        });
        assert!(is_identicon(&ident));
        let logo = RgbaImage::from_fn(128, 128, |x, y| {
            Rgba(if (x as i32 - 64).pow(2) + (y as i32 - 64).pow(2) < 1600 {
                [230, 60, 60, 255]
            } else {
                [0, 0, 0, 0]
            })
        });
        assert!(!is_identicon(&logo));
    }

    #[test]
    fn a_disc_icon_loses_its_plate_and_keeps_its_mark() {
        // dark disc with a white bar: the bar must survive, the disc must go
        let icon = RgbaImage::from_fn(200, 200, |x, y| {
            let inside = (x as i32 - 100).pow(2) + (y as i32 - 100).pow(2) < 95 * 95;
            let bar = (60..140).contains(&x) && (90..110).contains(&y);
            Rgba(match (inside, bar) {
                (true, true) => [255, 255, 255, 255],
                (true, false) => [20, 20, 20, 255],
                _ => [0, 0, 0, 0],
            })
        });
        let (m, light) = mark(&icon, 64).expect("the white bar is left");
        assert!(light, "a white mark is light");
        assert_eq!(m.width(), 64, "the bar is refit to the long side");
        assert!(m.height() < 24, "only the bar is left, not the disc");
    }

    #[test]
    fn ramps_follow_the_brand_and_greys_get_the_neutral_ramps() {
        let red = ramp_from([220.0, 40.0, 50.0]);
        assert!(red[2][0] > red[2][2], "a red brand gives a red mid tone");
        assert!(
            red.windows(2)
                .all(|w| w[0].iter().map(|&v| v as u32).sum::<u32>()
                    < w[1].iter().map(|&v| v as u32).sum::<u32>()),
            "dark to light"
        );
        assert_eq!(ramp_from([30.0, 30.0, 30.0]), NEUTRAL_DARK);
        assert_eq!(ramp_from([228.0; 3]), NEUTRAL_LIGHT);
    }

    #[test]
    fn an_svg_never_reads_a_local_file() {
        let dir = std::env::temp_dir().join(format!("oss-cells-logo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let red = dir.join("red.svg");
        std::fs::write(&red, r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="red"/></svg>"#).unwrap();
        let logo = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="8" height="8"><image width="8" height="8" href="{0}" xlink:href="{0}"/></svg>"#,
            red.display()
        );
        assert!(
            decode(logo.as_bytes()).is_none(),
            "the referenced file must not be drawn"
        );
        assert!(
            decode(&std::fs::read(&red).unwrap()).is_some(),
            "the file itself is a fine SVG"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn oversized_images_are_refused_and_large_ones_shrunk() {
        let png = |w: u32, h: u32| {
            let mut bytes = Vec::new();
            image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba([200, 30, 30, 255])))
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            bytes
        };
        assert!(decode(&png(MAX_SIDE + 1, 1)).is_none());
        let big = decode(&png(2000, 1000)).unwrap();
        assert_eq!(big.dimensions(), (WORKING_SIDE, WORKING_SIDE / 2));
    }

    #[test]
    fn gif_logos_decode_and_web_pages_are_not_svg() {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(4, 4, Rgba([10, 120, 200, 255])))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Gif,
            )
            .unwrap();
        assert!(decode(&bytes).is_some());
        assert!(is_svg(
            b"<?xml version=\"1.0\"?><SVG viewBox=\"0 0 1 1\"></SVG>"
        ));
        assert!(!is_svg(
            b"<!doctype html><html><body><svg></svg></body></html>"
        ));
    }
}
