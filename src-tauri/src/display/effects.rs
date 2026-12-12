use super::{
    ai,
    geometry::{self, Detection},
    settings::{Inpaint, Mode, Presentation},
};
use crate::{config::Region, native::capture};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    GrayImage, ImageEncoder, Luma, Rgb, RgbImage, Rgba, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    imageops,
};
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    pub rect: Region,
    pub image: Option<String>,
    pub colors: Option<[[u8; 3]; 4]>,
    pub feather: u32,
    #[serde(skip)]
    pub provider: Option<&'static str>,
    #[serde(skip)]
    pub notice: &'static str,
}

impl Patch {
    pub fn cover(rect: Region) -> Self {
        Self {
            rect,
            image: None,
            colors: None,
            feather: 0,
            provider: None,
            notice: "",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Cover {
    pub rect: Region,
    pub colors: [[u8; 3]; 4],
}

const MAX_LINE_RESERVE: u32 = 24;

pub fn cover_regions<'a>(
    detection: &'a Detection,
    cfg: &Presentation,
) -> impl Iterator<Item = (Region, bool)> + 'a {
    let full_line = cfg.uses_line_cover();
    detection.lines.iter().flat_map(move |line| {
        let whole = full_line
            || line.words.is_empty()
            || line
                .words
                .iter()
                .map(|word| word.text.split_whitespace().count())
                .sum::<usize>()
                < line.text.split_whitespace().count();
        whole.then_some((line.rect, true)).into_iter().chain(
            line.words
                .iter()
                .filter(move |_| !whole)
                .map(|word| (word.rect, false)),
        )
    })
}

pub fn replacement_covers(
    image: &RgbImage,
    area: Region,
    detection: &Detection,
    cfg: &Presentation,
) -> Vec<Cover> {
    cover_regions(detection, cfg)
        .map(|(bounds, whole_line)| {
            let pad = cfg.mask_padding.max(cfg.dilation + 5);
            let height = bounds.height * f64::from(image.height());
            let reserve = (height * 0.45)
                .ceil()
                .clamp(8.0, f64::from(MAX_LINE_RESERVE)) as u32;
            let word_margin = (height * 0.18).ceil().clamp(3.0, 7.0) as u32;
            let (horizontal, vertical) = if whole_line {
                (pad + reserve, pad + 2)
            } else {
                (word_margin + cfg.dilation.min(5), word_margin)
            };
            let rect = padded_axes(bounds, image.width(), image.height(), horizontal, vertical);
            Cover {
                rect: geometry::map(rect, area),
                colors: background_corners(image, rect),
            }
        })
        .collect()
}

pub fn padded(rect: Region, width: u32, height: u32, pad: u32) -> Region {
    padded_axes(rect, width, height, pad, pad)
}

pub fn blur_padding(cfg: &Presentation) -> u32 {
    cfg.mask_padding.max((cfg.blur * 1.25) as u32)
}

fn padded_axes(rect: Region, width: u32, height: u32, horizontal: u32, vertical: u32) -> Region {
    let px = f64::from(horizontal) / f64::from(width);
    let py = f64::from(vertical) / f64::from(height);
    let x = (rect.x - px).max(0.0);
    let y = (rect.y - py).max(0.0);
    Region {
        x,
        y,
        width: (rect.x + rect.width + px).min(1.0) - x,
        height: (rect.y + rect.height + py).min(1.0) - y,
    }
}

pub fn reconstruction_area(
    area: Region,
    size: (u32, u32),
    cfg: &Presentation,
    covers: &[Cover],
) -> Option<Region> {
    let (width, height) = size;
    let bounds = covers
        .iter()
        .map(|cover| cover.rect)
        .reduce(geometry::union)?;
    let width = (f64::from(width) / area.width).round() as u32;
    let height = (f64::from(height) / area.height).round() as u32;
    let margin = cfg.feather.clamp(4, 10)
        + if cfg.algorithm == Inpaint::Neural {
            12
        } else {
            4
        };
    Some(padded(bounds, width, height, margin))
}

fn relative_to(full: Region, area: Region) -> Region {
    Region {
        x: (full.x - area.x) / area.width,
        y: (full.y - area.y) / area.height,
        width: full.width / area.width,
        height: full.height / area.height,
    }
}

pub fn patch(
    image: &RgbImage,
    area: Region,
    detection: &Detection,
    mode: Mode,
    cfg: &Presentation,
) -> Result<Option<Patch>, String> {
    let Some(bbox) = detection.bounds else {
        return Ok(None);
    };
    if !mode.replacement() {
        return Ok(None);
    }
    let (iw, ih) = image.dimensions();
    let covers;
    let mut blur_regions: Vec<Region> = Vec::new();
    let region = if mode == Mode::Reconstruct {
        covers = replacement_covers(image, area, detection, cfg);
        let Some(full) = reconstruction_area(area, (iw, ih), cfg, &covers) else {
            return Ok(None);
        };
        relative_to(full, area)
    } else if mode == Mode::Blur {
        covers = Vec::new();
        blur_regions = detection
            .lines
            .iter()
            .map(|line| {
                padded_axes(
                    line.rect,
                    iw,
                    ih,
                    blur_padding(cfg),
                    cfg.mask_padding.min(3),
                )
            })
            .collect();
        blur_regions
            .iter()
            .copied()
            .reduce(geometry::union)
            .unwrap_or(bbox)
    } else {
        covers = Vec::new();
        padded(bbox, iw, ih, cfg.mask_padding)
    };
    let (x, y, right, bottom) = region.pixels(iw, ih);
    let (w, h) = (right - x, bottom - y);
    let rect = geometry::map(
        geometry::from_pixels(x.into(), y.into(), w.into(), h.into(), iw, ih)
            .ok_or("Subtitle effect has an empty region.")?,
        area,
    );
    let mut patch = Patch::cover(rect);
    if mode == Mode::Solid {
        return Ok(Some(patch));
    }
    if mode == Mode::Adaptive {
        patch.colors = Some(background_corners(image, bbox));
        patch.feather = cfg.feather;
        return Ok(Some(patch));
    }
    let crop = imageops::crop_imm(image, x, y, w, h).to_image();
    if mode == Mode::Reconstruct {
        return reconstruction_patch(&crop, rect, cfg, &covers).map(Some);
    }
    let limit = [0.0, 480.0, 720.0, 960.0][usize::from(cfg.quality.clamp(1, 3))];
    let scale = (limit / w as f64).min((limit / 3.0) / h as f64).min(1.0);
    let (pw, ph) = (
        (w as f64 * scale).round().max(1.0) as u32,
        (h as f64 * scale).round().max(1.0) as u32,
    );
    let crop = if pw == w && ph == h {
        crop
    } else {
        imageops::resize(&crop, pw, ph, imageops::FilterType::Triangle)
    };
    let output = match mode {
        Mode::Blur => imageops::blur(&crop, (cfg.blur * scale as f32).max(1.0)),
        Mode::Pixelate => pixelate(
            &crop,
            (cfg.pixel_size as f64 * scale).round().max(2.0) as u32,
            cfg.pixel_strength,
        ),
        _ => unreachable!(),
    };
    if mode == Mode::Blur {
        let mut mask = GrayImage::new(pw, ph);
        for line in &blur_regions {
            let (left, top, right, bottom) = relative_to(*line, region).pixels(pw, ph);
            for y in top..bottom {
                for x in left..right {
                    mask.put_pixel(x, y, Luma([255]));
                }
            }
        }
        // A tiny feather hides hard seams while keeping the blur confined to
        // the independently measured subtitle rows, even when row widths differ.
        let alpha = imageops::fast_blur(&mask, 1.5);
        let rgba = RgbaImage::from_fn(pw, ph, |x, y| {
            let [r, g, b] = output.get_pixel(x, y).0;
            Rgba([r, g, b, alpha.get_pixel(x, y)[0]])
        });
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::NoFilter)
            .write_image(rgba.as_raw(), pw, ph, image::ExtendedColorType::Rgba8)
            .map_err(|error| error.to_string())?;
        patch.image = Some(format!("data:image/png;base64,{}", STANDARD.encode(png)));
        patch.feather = 0;
    } else {
        patch.image = Some(capture::preview(&output, pw.max(ph))?);
        patch.feather = cfg.feather;
    }
    Ok(Some(patch))
}

pub fn reconstruction_patch(
    image: &RgbImage,
    rect: Region,
    cfg: &Presentation,
    covers: &[Cover],
) -> Result<Patch, String> {
    let limit = [480.0, 720.0, 960.0][usize::from(cfg.quality.clamp(1, 3) - 1)];
    let scale = (limit / f64::from(image.width()))
        .min(limit / 3.0 / f64::from(image.height()))
        .min(1.0);
    let scaled;
    let image = if scale < 1.0 {
        scaled = imageops::resize(
            image,
            (f64::from(image.width()) * scale).round().max(1.0) as u32,
            (f64::from(image.height()) * scale).round().max(1.0) as u32,
            imageops::FilterType::Triangle,
        );
        &scaled
    } else {
        image
    };
    let (width, height) = image.dimensions();
    let mut core = GrayImage::new(width, height);
    // The guard and the image use the same coverage. Scene contrast cannot shrink the mask.
    for cover in covers {
        let (left, top, right, bottom) = relative_to(cover.rect, rect).pixels(width, height);
        for row in core
            .rows_mut()
            .skip(top as usize)
            .take((bottom - top) as usize)
        {
            for pixel in row.skip(left as usize).take((right - left) as usize) {
                *pixel = Luma([255]);
            }
        }
    }
    let feather = (f64::from(cfg.feather) * scale)
        .round()
        .clamp(0.0, if cfg.uses_line_cover() { 6.0 } else { 2.0 }) as u32;
    let mask = if feather > 0 {
        dilate(&core, feather)
    } else {
        core.clone()
    };
    if !mask.as_raw().contains(&0) {
        return Err("No surrounding background was available to restore the subtitle area.".into());
    }
    let (filled, provider, notice) = if cfg.algorithm == Inpaint::Neural {
        match ai::restore(image, &mask) {
            Ok((pixels, provider)) => (pixels, Some(provider), ""),
            Err(_) => (
                reconstruct(image, &mask, Inpaint::Diffusion, cfg.quality),
                None,
                "AI reconstruction is unavailable. Diffusion refinement is active.",
            ),
        }
    } else {
        (
            reconstruct(image, &mask, cfg.algorithm, cfg.quality),
            None,
            "",
        )
    };
    let soft = (feather > 0).then(|| imageops::fast_blur(&core, (feather as f32 * 0.55).max(0.75)));
    let output = repair_layer(&filled, &core, &mask, soft.as_ref());
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::NoFilter)
        .write_image(
            output.as_raw(),
            output.width(),
            output.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|error| error.to_string())?;
    Ok(Patch {
        rect,
        image: Some(format!("data:image/png;base64,{}", STANDARD.encode(png))),
        colors: None,
        feather: 0,
        provider,
        notice,
    })
}

fn repair_layer(
    filled: &RgbImage,
    core: &GrayImage,
    mask: &GrayImage,
    soft: Option<&GrayImage>,
) -> RgbaImage {
    RgbaImage::from_fn(filled.width(), filled.height(), |x, y| {
        if mask.get_pixel(x, y)[0] == 0 {
            return Rgba([0; 4]);
        }
        let [r, g, b] = filled.get_pixel(x, y).0;
        let alpha = soft
            .filter(|_| core.get_pixel(x, y)[0] == 0)
            .map_or(255, |soft| soft.get_pixel(x, y)[0]);
        Rgba([r, g, b, alpha])
    })
}

fn pixelate(image: &RgbImage, size: u32, strength: f32) -> RgbImage {
    let (w, h) = image.dimensions();
    let mini = imageops::resize(
        image,
        w.div_ceil(size),
        h.div_ceil(size),
        imageops::FilterType::Triangle,
    );
    let mut output = imageops::resize(&mini, w, h, imageops::FilterType::Nearest);
    if strength < 1.0 {
        for (pixel, original) in output.pixels_mut().zip(image.pixels()) {
            for (a, b) in pixel.0.iter_mut().zip(original.0) {
                *a = (*a as f32 * strength + b as f32 * (1.0 - strength)).round() as u8;
            }
        }
    }
    output
}

pub fn luminance(p: [u8; 3]) -> i32 {
    (p[0] as i32 * 54 + p[1] as i32 * 183 + p[2] as i32 * 19) / 256
}

pub fn background_corners(image: &RgbImage, rect: Region) -> [[u8; 3]; 4] {
    let (w, h) = image.dimensions();
    let (left, top, right, bottom) = rect.pixels(w, h);
    let middle = left + (right - left) / 2;
    let sample = |from: u32, to: u32, upper: bool| {
        let y0 = if upper {
            top.saturating_sub(8)
        } else {
            bottom.min(h - 1)
        };
        let y1 = if upper {
            top.max(1)
        } else {
            (bottom + 8).min(h)
        };
        let side = if from == left {
            left.saturating_sub(3)
        } else {
            (right + 2).min(w - 1)
        };
        let mut pixels = Vec::new();
        if (upper && top > 0) || (!upper && bottom < h) {
            for y in y0..y1 {
                for x in (from..to.max(from + 1).min(w)).step_by(3) {
                    pixels.push(image.get_pixel(x, y).0);
                }
            }
        } else {
            let outside = side < left || side >= right;
            if outside {
                for y in (top..bottom).step_by(2) {
                    pixels.push(image.get_pixel(side, y).0);
                }
            }
        }
        if pixels.is_empty() {
            pixels.push(image.get_pixel(side, y0).0)
        }
        median(&pixels)
    };
    [
        sample(left, middle, true),
        sample(middle, right, true),
        sample(left, middle, false),
        sample(middle, right, false),
    ]
}

pub fn median(samples: &[[u8; 3]]) -> [u8; 3] {
    let mut result = [0; 3];
    if samples.is_empty() {
        return result;
    }
    for channel in 0..3 {
        let mut hist = [0usize; 256];
        for p in samples {
            hist[p[channel] as usize] += 1;
        }
        let mut sum = 0;
        for (value, count) in hist.into_iter().enumerate() {
            sum += count;
            if sum > samples.len() / 2 {
                result[channel] = value as u8;
                break;
            }
        }
    }
    result
}

pub fn word_ink(image: &RgbImage, rect: Region, mask: &mut GrayImage) -> Option<([u8; 3], usize)> {
    let (w, h) = image.dimensions();
    let (x, y, r, b) = rect.pixels(w, h);
    let palette = background_corners(image, rect);
    let background = median(&palette);
    let bg = luminance(background);
    let mut buckets = [0u32; 16];
    for yy in y..b {
        for xx in x..r {
            let delta = luminance(image.get_pixel(xx, yy).0) - bg;
            if delta.abs() >= 28 {
                buckets[(((delta + 255) / 32).clamp(0, 15)) as usize] += 1;
            }
        }
    }
    let bin = buckets
        .iter()
        .enumerate()
        .max_by_key(|(_, count)| **count)?
        .0;
    if buckets[bin] == 0 {
        return None;
    }
    let bright = bin >= 8;
    let contrast = ((bin as i32 * 32 + 16) - 255).abs();
    let threshold = (contrast / 2).clamp(18, 80);
    let mut selected = Vec::new();
    for yy in y..b {
        for xx in x..r {
            let p = image.get_pixel(xx, yy).0;
            let delta = luminance(p) - bg;
            if (bright && delta >= threshold) || (!bright && delta <= -threshold) {
                mask.put_pixel(xx, yy, Luma([255]));
                if (delta.abs() - contrast).abs() < 35 {
                    selected.push(p);
                }
            }
        }
    }
    if selected.is_empty() {
        return None;
    }
    Some((median(&selected), selected.len()))
}

fn dilate(mask: &GrayImage, radius: u32) -> GrayImage {
    if radius == 0 {
        return mask.clone();
    }
    let (w, h) = mask.dimensions();
    let horizontal = GrayImage::from_fn(w, h, |x, y| {
        let marked = (x.saturating_sub(radius)..=(x + radius).min(w - 1))
            .any(|xx| mask.get_pixel(xx, y).0[0] > 0);
        Luma([if marked { 255 } else { 0 }])
    });
    GrayImage::from_fn(w, h, |x, y| {
        let marked = (y.saturating_sub(radius)..=(y + radius).min(h - 1))
            .any(|yy| horizontal.get_pixel(x, yy).0[0] > 0);
        Luma([if marked { 255 } else { 0 }])
    })
}

// Fill the mask from its boundary, then optionally relax masked pixels using
// their neighbors. Boundary pixels outside the mask remain fixed.
fn reconstruct(image: &RgbImage, mask: &GrayImage, algorithm: Inpaint, quality: u8) -> RgbImage {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let mut pending: Vec<_> = mask.as_raw().iter().map(|&v| v > 0).collect();
    let mut queue = VecDeque::new();
    let neighbors = |i: usize| {
        let (x, y) = (i % w, i / w);
        [
            (x > 0).then(|| i - 1),
            (x + 1 < w).then(|| i + 1),
            (y > 0).then(|| i - w),
            (y + 1 < h).then(|| i + w),
        ]
        .into_iter()
        .flatten()
    };
    let mut out = image.clone();
    for (i, &missing) in pending.iter().enumerate() {
        if missing && neighbors(i).any(|j| !pending[j]) {
            queue.push_back(i);
        }
    }
    let average = |source: &RgbImage, i: usize, missing: &[bool]| -> Option<Rgb<u8>> {
        let mut sum = [0u32; 3];
        let mut count = 0;
        for j in neighbors(i).filter(|&j| !missing[j]) {
            let p = source.get_pixel((j % w) as u32, (j / w) as u32);
            for c in 0..3 {
                sum[c] += u32::from(p[c]);
            }
            count += 1;
        }
        (count > 0).then(|| Rgb(sum.map(|v| (v / count) as u8)))
    };
    while let Some(i) = queue.pop_front() {
        if !pending[i] {
            continue;
        }
        if let Some(p) = average(&out, i, &pending) {
            out.put_pixel((i % w) as u32, (i / w) as u32, p);
            pending[i] = false;
            queue.extend(neighbors(i).filter(|&j| pending[j]));
        }
    }
    if matches!(algorithm, Inpaint::Diffusion) {
        let masked: Vec<_> = mask
            .as_raw()
            .iter()
            .enumerate()
            .filter_map(|(index, value)| (*value != 0).then_some(index))
            .collect();
        let mut next = out.clone();
        for _ in 0..(usize::from(quality) * 4) {
            for &i in &masked {
                if let Some(p) = average(&out, i, &pending) {
                    next.put_pixel((i % w) as u32, (i / w) as u32, p);
                }
            }
            std::mem::swap(&mut out, &mut next);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_blur_preserves_the_gap_and_shorter_row_shape() {
        let full = Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        let lines = vec![
            geometry::Line {
                text: "First long subtitle row".into(),
                rect: Region {
                    x: 0.20,
                    y: 0.20,
                    width: 0.60,
                    height: 0.08,
                },
                words: vec![],
            },
            geometry::Line {
                text: "Short second row".into(),
                rect: Region {
                    x: 0.20,
                    y: 0.40,
                    width: 0.25,
                    height: 0.08,
                },
                words: vec![],
            },
        ];
        let detection = Detection {
            text: "First long subtitle row\nShort second row".into(),
            bounds: Some(geometry::union(lines[0].rect, lines[1].rect)),
            lines,
        };
        let cfg = Presentation {
            blur: 4.0,
            mask_padding: 2,
            quality: 3,
            ..Default::default()
        };
        let frame = RgbImage::from_pixel(200, 90, Rgb([50, 80, 110]));
        let patch = patch(&frame, full, &detection, Mode::Blur, &cfg)
            .unwrap()
            .unwrap();
        let encoded = patch.image.unwrap();
        let raw = STANDARD
            .decode(encoded.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let rgba = image::load_from_memory_with_format(&raw, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        let pixel = |x: u32, y: u32| {
            let local_x = ((f64::from(x) / 200.0 - patch.rect.x) / patch.rect.width
                * f64::from(rgba.width()))
            .round() as u32;
            let local_y = ((f64::from(y) / 90.0 - patch.rect.y) / patch.rect.height
                * f64::from(rgba.height()))
            .round() as u32;
            rgba.get_pixel(
                local_x.min(rgba.width() - 1),
                local_y.min(rgba.height() - 1),
            )[3]
        };
        assert!(pixel(145, 21) > 200, "the long first row should be blurred");
        assert_eq!(
            pixel(145, 32),
            0,
            "the empty interline gap should stay sharp"
        );
        assert_eq!(
            pixel(130, 40),
            0,
            "the short second row should not become a full-width box"
        );
        assert!(
            pixel(70, 40) > 200,
            "the short second row should still be blurred"
        );
    }

    #[test]
    fn repairs_glyph_pixels_and_keeps_background_outside_mask() {
        let mut image = RgbImage::from_pixel(40, 25, Rgb([25, 62, 91]));
        for y in 8..17 {
            for x in 15..19 {
                image.put_pixel(x, y, Rgb([255; 3]));
            }
        }
        let mask = GrayImage::from_fn(40, 25, |x, y| {
            Luma([if (14..20).contains(&x) && (7..18).contains(&y) {
                255
            } else {
                0
            }])
        });
        assert_eq!(mask.get_pixel(16, 12).0[0], 255);
        for mode in [Inpaint::Boundary, Inpaint::Diffusion] {
            let filled = reconstruct(&image, &mask, mode, 2);
            assert_eq!(filled.get_pixel(16, 12).0, [25, 62, 91]);
            assert_eq!(filled.get_pixel(3, 3), image.get_pixel(3, 3));
            let layer = repair_layer(&filled, &mask, &mask, None);
            assert_eq!(layer.get_pixel(16, 12).0, [25, 62, 91, 255]);
            assert_eq!(layer.get_pixel(3, 3).0, [0; 4]);
        }
    }

    #[test]
    fn reconstruction_png_leaves_the_live_scene_visible_and_uses_the_current_frame() {
        let word = Region {
            x: 0.40,
            y: 0.30,
            width: 0.15,
            height: 0.40,
        };
        let detection = Detection {
            bounds: Some(word),
            lines: vec![geometry::Line {
                text: "Hi".into(),
                rect: word,
                words: vec![geometry::Word {
                    text: "Hi".into(),
                    rect: word,
                }],
            }],
            ..Default::default()
        };
        let full = Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        for background in [[23, 44, 61], [55, 31, 13]] {
            let mut frame = RgbImage::from_pixel(80, 40, Rgb(background));
            for y in 13..27 {
                for x in 34..39 {
                    frame.put_pixel(x, y, Rgb([250; 3]));
                }
                frame.put_pixel(40, y, Rgb([5; 3]));
            }
            let cfg = Presentation {
                full_line_mask: false,
                ..Default::default()
            };
            let covers = replacement_covers(&frame, full, &detection, &cfg);
            let patch = reconstruction_patch(&frame, full, &cfg, &covers).unwrap();
            let data = patch.image.unwrap();
            let raw = STANDARD
                .decode(data.strip_prefix("data:image/png;base64,").unwrap())
                .unwrap();
            let rgba = image::load_from_memory_with_format(&raw, image::ImageFormat::Png)
                .unwrap()
                .into_rgba8();
            assert_eq!(rgba.get_pixel(0, 0).0, [0; 4]);
            assert_eq!(
                rgba.get_pixel(40, 20).0,
                [background[0], background[1], background[2], 255]
            );
            assert_eq!(
                rgba.get_pixel(36, 20).0,
                [background[0], background[1], background[2], 255]
            );
        }
    }

    #[test]
    fn word_diffusion_keeps_the_gap_and_removes_low_contrast_glyphs() {
        let full = Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        let line = Region {
            x: 0.20,
            y: 0.3,
            width: 0.60,
            height: 0.4,
        };
        let words: Vec<_> = [0.20, 0.65]
            .into_iter()
            .map(|x| geometry::Word {
                text: "Hi".into(),
                rect: Region {
                    x,
                    width: 0.15,
                    ..line
                },
            })
            .collect();
        let text = Detection {
            bounds: Some(line),
            lines: vec![geometry::Line {
                text: "Hi Hi".into(),
                rect: line,
                words,
            }],
            ..Default::default()
        };
        let cfg = Presentation {
            algorithm: Inpaint::Diffusion,
            full_line_mask: false,
            ..Default::default()
        };
        assert!(!cfg.uses_line_cover());
        let background = [52, 83, 101];
        let mut frame = RgbImage::from_pixel(100, 50, Rgb(background));
        for y in 18..31 {
            for x in [24, 25, 26, 69, 70, 71] {
                frame.put_pixel(x, y, Rgb([56, 87, 105]));
            }
            for x in 45..53 {
                frame.put_pixel(x, y, Rgb([14, 128, 190]));
            }
        }
        let covers = replacement_covers(&frame, full, &text, &cfg);
        assert_eq!(covers.len(), 2);
        let patch = reconstruction_patch(&frame, full, &cfg, &covers).unwrap();
        let data = patch.image.unwrap();
        let raw = STANDARD
            .decode(data.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let layer = image::load_from_memory_with_format(&raw, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(layer.get_pixel(25, 24).0, [52, 83, 101, 255]);
        assert_eq!(layer.get_pixel(70, 24).0, [52, 83, 101, 255]);
        assert_eq!(layer.get_pixel(49, 24)[3], 0);
        assert_eq!(layer.get_pixel(10, 24)[3], 0);
        let old_ai_settings = Presentation {
            algorithm: Inpaint::Neural,
            ..cfg.clone()
        };
        assert_eq!(
            replacement_covers(&frame, full, &text, &old_ai_settings).len(),
            1
        );
        let mut incomplete = text.clone();
        incomplete.lines[0].words.pop();
        assert_eq!(
            cover_regions(&incomplete, &cfg).collect::<Vec<_>>(),
            [(line, true)]
        );
    }

    #[test]
    fn full_line_covers_glyphs_between_old_word_boxes() {
        let region = Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        let line = Region {
            x: 0.15,
            y: 0.30,
            width: 0.70,
            height: 0.30,
        };
        let detection = Detection {
            bounds: Some(line),
            lines: vec![geometry::Line {
                rect: line,
                text: "Wait".into(),
                words: vec![geometry::Word {
                    text: "Wait".into(),
                    rect: Region {
                        width: 0.18,
                        ..line
                    },
                }],
            }],
            ..Default::default()
        };
        let cfg = Presentation {
            algorithm: Inpaint::Diffusion,
            ..Default::default()
        };
        let background = [50, 75, 95];
        let mut frame = RgbImage::from_pixel(140, 80, Rgb(background));
        let covers = replacement_covers(&frame, region, &detection, &cfg);
        // The next frame shows a changed line at a position its OCR has not seen yet.
        for y in 26..45 {
            for x in 72..80 {
                frame.put_pixel(x, y, Rgb([255; 3]));
            }
        }
        let patch = reconstruction_patch(&frame, region, &cfg, &covers).unwrap();
        let data = patch.image.unwrap();
        let raw = STANDARD
            .decode(data.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let rgba = image::load_from_memory_with_format(&raw, image::ImageFormat::Png)
            .unwrap()
            .into_rgba8();
        assert_eq!(rgba.get_pixel(75, 35).0, [50, 75, 95, 255]);
        assert_eq!(rgba.get_pixel(58, 35).0, [50, 75, 95, 255]);
        assert_eq!(rgba.get_pixel(75, 4).0, [0; 4]);
    }
}
