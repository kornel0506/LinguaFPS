use super::{
    effects::{background_corners, luminance, median, word_ink},
    geometry::{Anchor, Detection},
};
use crate::config::Region;
use image::{GrayImage, Luma, RgbImage, imageops};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedStyle {
    #[serde(default)]
    pub estimator_revision: u8,
    pub family: String,
    pub font_confidence: Option<f64>,
    pub size: f64,
    pub weight: u32,
    pub italic: bool,
    pub color: String,
    pub opacity: f64,
    pub outline_color: String,
    pub outline_width: f64,
    pub shadow_color: String,
    pub shadow_x: i32,
    pub shadow_y: i32,
    pub shadow_blur: u32,
    pub letter_spacing: f64,
    pub line_spacing: f64,
    pub alignment: String,
    pub background: String,
    pub background_opacity: f64,
}

pub const ESTIMATOR_REVISION: u8 = 3;

#[derive(Default)]
pub struct StyleMatch {
    samples: Vec<(String, DetectedStyle)>,
    confirmed: Option<DetectedStyle>,
}

impl StyleMatch {
    pub fn confirmed(&self) -> Option<&DetectedStyle> {
        self.confirmed.as_ref()
    }

    pub fn accepts(&self, text: &str, font: bool) -> bool {
        self.confirmed()
            .is_none_or(|style| font && style.font_confidence.is_none())
            && !self.samples.iter().any(|(old, _)| {
                crate::subtitle::screen_contains(old, text)
                    || crate::subtitle::screen_contains(text, old)
                    || crate::subtitle::similar(old, text, 0.84)
            })
    }

    pub fn observe(&mut self, text: String, measured: DetectedStyle) {
        if !self.accepts(&text, true) {
            return;
        }
        self.samples.push((text, measured.clone()));
        if self.samples.len() > 10 {
            self.samples.remove(0);
        }
        let reference = self.confirmed.as_ref().unwrap_or(&measured);
        let mut agreeing: Vec<_> = self
            .samples
            .iter()
            .map(|(_, style)| style)
            .filter(|style| comparable(style, reference))
            .collect();
        if agreeing.len() < 3 {
            return;
        }
        agreeing.sort_by(|a, b| a.size.total_cmp(&b.size));
        let mut result = self
            .confirmed
            .clone()
            .unwrap_or_else(|| agreeing[agreeing.len() / 2].clone());
        if self.confirmed.is_none()
            && agreeing
                .iter()
                .filter(|style| {
                    style.background_opacity > 0.0
                        && color_distance(&style.background, &result.background) <= 36
                })
                .count()
                * 2
                <= agreeing.len()
        {
            result.background_opacity = 0.0;
        }
        result.font_confidence = None;
        if let Some(face) = agreeing
            .iter()
            .copied()
            .filter(|style| {
                style
                    .font_confidence
                    .is_some_and(|confidence| confidence >= 0.32)
            })
            .find(|candidate| {
                agreeing
                    .iter()
                    .filter(|style| {
                        style.family == candidate.family
                            && style.weight == candidate.weight
                            && style.italic == candidate.italic
                            && style
                                .font_confidence
                                .is_some_and(|confidence| confidence >= 0.32)
                    })
                    .count()
                    >= 3
            })
        {
            result.family.clone_from(&face.family);
            result.font_confidence = face.font_confidence;
            result.weight = face.weight;
            result.italic = face.italic;
            result.letter_spacing = face.letter_spacing;
        }
        self.confirmed = Some(result);
    }
}

fn comparable(a: &DetectedStyle, b: &DetectedStyle) -> bool {
    (0.81..=1.23).contains(&(a.size / b.size)) && color_distance(&a.color, &b.color) <= 36
}

fn color_distance(a: &str, b: &str) -> u32 {
    let rgb =
        |color: &str| u32::from_str_radix(color.trim_start_matches('#'), 16).unwrap_or_default();
    let (left, right) = (rgb(a), rgb(b));
    [0, 8, 16]
        .into_iter()
        .map(|shift| ((left >> shift) & 255).abs_diff((right >> shift) & 255))
        .max()
        .unwrap_or_default()
}

pub fn detect(
    image: &RgbImage,
    detection: &Detection,
    anchor: &Anchor,
    match_font: bool,
) -> Option<DetectedStyle> {
    let bounds = detection.bounds?;
    let w = image.width();
    let h = image.height();
    let mut words: Vec<_> = detection
        .lines
        .iter()
        .flat_map(|line| {
            let skip = crate::subtitle::speaker_label(&line.text)
                .map_or(0, |(name, _)| name.split_whitespace().count());
            line.words.iter().skip(skip)
        })
        .filter(|word| word.text.chars().count() >= 2)
        .collect();
    words.sort_by_key(|word| word.text.chars().count().abs_diff(5));
    let mut ink = GrayImage::new(w, h);
    let mut candidates = Vec::new();
    let mut light = GrayImage::new(w, h);
    let light_words: Vec<_> = words
        .iter()
        .take(5)
        .filter_map(|&word| {
            outlined_light_ink(image, word.rect, &mut light).map(|color| (word, color))
        })
        .collect();
    for &word in words.iter().take(5) {
        if let Some((color, _)) = word_ink(image, word.rect, &mut ink) {
            candidates.push((word, color));
        }
    }
    if !light_words.is_empty() && light_words.len() * 2 >= words.len().min(5) {
        candidates = light_words;
        ink = light;
    }
    let colors: Vec<_> = candidates.iter().map(|(_, color)| *color).collect();
    let foreground = if colors.is_empty() {
        [250, 250, 250]
    } else {
        median(&colors)
    };
    let background = median(&background_corners(image, bounds));
    let samples = candidates
        .iter()
        .filter_map(|(word, _)| {
            let (x, y, r, b) = word.rect.pixels(w, h);
            if r - x < 8 || b - y < 7 {
                return None;
            }
            let pattern = imageops::crop_imm(&ink, x, y, r - x, b - y).to_image();
            let coverage = pattern.as_raw().iter().filter(|&&value| value > 0).count() as f64
                / f64::from((r - x) * (b - y));
            (0.08..=0.76)
                .contains(&coverage)
                .then_some((word.text.as_str(), pattern, coverage))
        })
        .collect::<Vec<_>>();
    if samples.len() < 2 {
        return None;
    }
    let coverage = median_value(samples.iter().map(|sample| sample.2))?;
    let line_height = median_value(
        detection
            .lines
            .iter()
            .map(|line| line.rect.height * f64::from(h)),
    )?;
    let guessed_weight = if coverage > 0.42 { 700 } else { 500 };
    let measured = match_font
        .then(|| {
            let masks = samples
                .into_iter()
                .map(|(word, mask, _)| (word, mask))
                .collect::<Vec<_>>();
            crate::native::fonts::closest(&masks, guessed_weight)
        })
        .flatten();
    let mut size = (line_height * 1.26).clamp(10.0, 110.0);
    let mut confidence = None;
    let (family, weight, italic, spacing) = if let Some(measured) = measured {
        size = measured
            .size
            .clamp(line_height * 1.18, line_height * 1.58)
            .clamp(10.0, 110.0);
        confidence = Some(measured.confidence);
        (
            measured.family,
            measured.weight,
            measured.italic,
            measured.spacing,
        )
    } else {
        ("Segoe UI".into(), guessed_weight, false, 0.0)
    };
    let line_spacing = median_value(
        detection
            .lines
            .windows(2)
            .map(|lines| (lines[1].rect.y - lines[0].rect.y).abs() * h as f64 / size)
            .filter(|spacing| (1.0..=1.7).contains(spacing)),
    )
    .unwrap_or(1.22);
    let (ink_near, shadow): (Vec<_>, Vec<_>) = candidates
        .iter()
        .map(|(word, _)| edge_colors(image, &ink, word.rect, foreground, background))
        .unzip();
    let ink_near = consistent_color(ink_near);
    let shadow = consistent_color(shadow);
    let background_opacity = panel_opacity(image, bounds, background);
    Some(DetectedStyle {
        estimator_revision: ESTIMATOR_REVISION,
        family,
        font_confidence: confidence,
        size,
        weight,
        italic,
        color: hex(foreground),
        opacity: 1.0,
        outline_color: hex(ink_near.unwrap_or(background)),
        outline_width: if ink_near.is_some() {
            (size / 29.0).clamp(0.6, 3.2)
        } else {
            0.0
        },
        shadow_color: hex(shadow.unwrap_or(background)),
        shadow_x: 0,
        shadow_y: if shadow.is_some() { 2 } else { 0 },
        shadow_blur: if shadow.is_some() {
            (size / 8.0).round().clamp(2.0, 8.0) as u32
        } else {
            0
        },
        letter_spacing: spacing,
        line_spacing,
        alignment: anchor.alignment.into(),
        background: hex(background),
        background_opacity,
    })
}

fn outlined_light_ink(image: &RgbImage, rect: Region, mask: &mut GrayImage) -> Option<[u8; 3]> {
    let (w, h) = image.dimensions();
    let (left, top, right, bottom) = rect.pixels(w, h);
    let area = (right - left) * (bottom - top);
    let radius = ((bottom - top) / 7).clamp(2, 5) as i32;
    let mut whites = Vec::new();
    let mut adjacent_dark = 0;
    for y in top..bottom {
        for x in left..right {
            let rgb = image.get_pixel(x, y).0;
            if luminance(rgb) < 218 || rgb.iter().max()? - rgb.iter().min()? > 26 {
                continue;
            }
            whites.push((x, y, rgb));
            if [(-radius, 0), (radius, 0), (0, -radius), (0, radius)]
                .into_iter()
                .any(|(dx, dy)| {
                    luminance(
                        image
                            .get_pixel(
                                x.saturating_add_signed(dx).min(w - 1),
                                y.saturating_add_signed(dy).min(h - 1),
                            )
                            .0,
                    ) < 125
                })
            {
                adjacent_dark += 1;
            }
        }
    }
    let fraction = whites.len() as f64 / f64::from(area);
    if !(0.045..=0.55).contains(&fraction) || adjacent_dark * 3 < whites.len() {
        return None;
    }
    for &(x, y, _) in &whites {
        mask.put_pixel(x, y, Luma([255]));
    }
    Some(median(
        &whites
            .into_iter()
            .map(|(_, _, rgb)| rgb)
            .collect::<Vec<_>>(),
    ))
}

fn median_value(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut values: Vec<_> = values.collect();
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

fn consistent_color(colors: Vec<Option<[u8; 3]>>) -> Option<[u8; 3]> {
    let minimum = colors.len().div_ceil(2);
    let available: Vec<_> = colors.into_iter().flatten().collect();
    (available.len() >= minimum).then(|| median(&available))
}

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn edge_colors(
    image: &RgbImage,
    mask: &GrayImage,
    rect: Region,
    ink: [u8; 3],
    bg: [u8; 3],
) -> (Option<[u8; 3]>, Option<[u8; 3]>) {
    let (w, h) = image.dimensions();
    let (x, y, r, b) = rect.pixels(w, h);
    let opposite = |rgb: [u8; 3]| {
        let (color, background, foreground) = (luminance(rgb), luminance(bg), luminance(ink));
        (foreground > background && color < background - 12)
            || (foreground < background && color > background + 12)
    };
    let mut edges = Vec::new();
    let mut shadows = Vec::new();
    for yy in y..b {
        for xx in x..r {
            if mask.get_pixel(xx, yy).0[0] == 0 {
                continue;
            }
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let (sx, sy) = (
                    xx.saturating_add_signed(dx).min(w - 1),
                    yy.saturating_add_signed(dy).min(h - 1),
                );
                if mask.get_pixel(sx, sy).0[0] == 0 {
                    let pixel = image.get_pixel(sx, sy).0;
                    if opposite(pixel) {
                        edges.push(pixel);
                    }
                }
            }
            let sy = (yy + 3).min(h - 1);
            if mask.get_pixel(xx, sy).0[0] == 0 {
                let pixel = image.get_pixel(xx, sy).0;
                if opposite(pixel) {
                    shadows.push(pixel);
                }
            }
        }
    }
    let minimum = (rect.width * w as f64 * rect.height * h as f64 * 0.035) as usize;
    (
        (edges.len() > minimum).then(|| median(&edges)),
        (shadows.len() > minimum).then(|| median(&shadows)),
    )
}

fn panel_opacity(image: &RgbImage, rect: Region, bg: [u8; 3]) -> f64 {
    let outside = super::effects::padded(rect, image.width(), image.height(), 20);
    let surround = median(&background_corners(image, outside));
    let delta = (luminance(surround) - luminance(bg)).abs();
    if delta < 28 {
        0.0
    } else {
        (f64::from(delta) / 150.0).clamp(0.26, 0.88)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::geometry::{Line, Word, anchor, from_pixels, union};
    use image::Rgb;

    fn sample_style() -> DetectedStyle {
        let mut image = RgbImage::from_pixel(240, 120, Rgb([175; 3]));
        let mut words = Vec::new();
        for (left, text) in [(40, "Wait"), (100, "here")] {
            let rect = from_pixels(f64::from(left), 68.0, 50.0, 20.0, 240, 120).unwrap();
            words.push(Word {
                text: text.into(),
                rect,
            });
            for start in [left + 5, left + 15, left + 25, left + 35] {
                for y in 70..86 {
                    for x in start..start + 7 {
                        image.put_pixel(x, y, Rgb([17; 3]));
                    }
                }
                for y in 73..83 {
                    for x in start + 2..start + 5 {
                        image.put_pixel(x, y, Rgb([250; 3]));
                    }
                }
            }
        }
        let rect = union(words[0].rect, words[1].rect);
        let detection = Detection {
            text: "Wait here".into(),
            bounds: Some(rect),
            lines: vec![Line {
                text: "Wait here".into(),
                rect,
                words,
            }],
        };
        let area = from_pixels(0.0, 0.0, 240.0, 120.0, 240, 120).unwrap();
        detect(&image, &detection, &anchor(&detection, area).unwrap(), true).unwrap()
    }

    #[test]
    fn estimates_opaque_white_fill_even_when_the_outline_has_more_pixels() {
        let estimate = sample_style();
        assert_eq!(estimate.color, "#fafafa");
        assert_eq!(estimate.opacity, 1.0);
        assert!(estimate.size >= 23.5, "estimated {}px", estimate.size);
    }

    #[test]
    fn rejects_outliers_and_locks_the_main_caption_style() {
        let mut matcher = StyleMatch::default();
        let mut main = sample_style();
        main.family = "Arial".into();
        main.font_confidence = Some(0.49);
        matcher.observe("Mara: Wait here beside the bridge.".into(), main.clone());
        matcher.observe("Mara: Wait here beside the brldge.".into(), main.clone());
        let mut hud = main.clone();
        hud.family = "Times New Roman".into();
        hud.color = "#9d7200".into();
        hud.size *= 1.4;
        matcher.observe("Reach the other side".into(), hud.clone());
        matcher.observe("We should let the guards pass.".into(), main.clone());
        assert!(matcher.confirmed().is_none());
        matcher.observe("Did you hear that over there?".into(), main.clone());
        assert_eq!(matcher.confirmed(), Some(&main));
        matcher.observe("Open the inventory screen".into(), hud);
        assert_eq!(matcher.confirmed(), Some(&main));
    }
}
