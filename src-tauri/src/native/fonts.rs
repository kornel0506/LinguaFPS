use image::{GrayImage, Luma, imageops};
use std::{collections::BTreeSet, sync::OnceLock};
use windows::{
    Win32::{
        Foundation::{COLORREF, LPARAM, SIZE},
        Graphics::Gdi::*,
    },
    core::PCWSTR,
};

const FAMILIES: &[&str] = &[
    "Segoe UI",
    "Arial",
    "Calibri",
    "Tahoma",
    "Verdana",
    "Georgia",
    "Times New Roman",
    "Consolas",
    "Trebuchet MS",
    "Arial Narrow",
];

fn trim(mask: &GrayImage) -> Option<GrayImage> {
    let mut left = mask.width();
    let mut top = mask.height();
    let mut right = 0;
    let mut bottom = 0;
    for (x, y, pixel) in mask.enumerate_pixels() {
        if pixel.0[0] < 80 {
            continue;
        }
        left = left.min(x);
        top = top.min(y);
        right = right.max(x + 1);
        bottom = bottom.max(y + 1);
    }
    (right > left && bottom > top)
        .then(|| imageops::crop_imm(mask, left, top, right - left, bottom - top).to_image())
}

pub struct FontMatch {
    pub family: String,
    pub weight: u32,
    pub italic: bool,
    pub spacing: f64,
    pub size: f64,
    pub confidence: f64,
}

struct GlyphSample {
    text: Vec<u16>,
    image: GrayImage,
    ratio: f64,
    height: f64,
}

type Candidate<'a> = (&'a str, u32, bool);
const SAMPLE_WIDTH: u32 = 56;
const SAMPLE_HEIGHT: u32 = 22;
const FONT_SIZE: i32 = 36;

pub fn closest(actual: &[(&str, GrayImage)], weight: u32) -> Option<FontMatch> {
    let samples: Vec<_> = actual
        .iter()
        .filter_map(|(word, image)| {
            let text = word.encode_utf16().take(22).collect::<Vec<_>>();
            let mask = trim(image)?;
            if text.len() < 3 || mask.height() < 7 || mask.width() < 8 {
                return None;
            }
            let height = f64::from(mask.height());
            let ratio = f64::from(mask.width()) / height;
            Some(GlyphSample {
                text,
                ratio,
                height,
                image: normalize(&mask),
            })
        })
        .take(5)
        .collect();
    let first = samples.first()?;
    let ctx = Surface::new()?;
    let mut ranked = Vec::new();
    for family in installed_families(&ctx) {
        for (weight, italic) in [(400, false), (700, false), (400, true), (700, true)] {
            let font = (family.as_str(), weight, italic);
            if let Some((score, _, _)) = score(&ctx, first, font, false) {
                ranked.push((score, font));
            }
        }
    }
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut finalists: Vec<_> = ranked
        .into_iter()
        .take(24)
        .filter_map(|(_, font)| {
            let fits = samples
                .iter()
                .filter_map(|sample| score(&ctx, sample, font, true))
                .collect::<Vec<_>>();
            if fits.len() != samples.len() {
                return None;
            }
            let n = fits.len() as f64;
            Some((
                fits.iter().map(|fit| fit.0).sum::<f64>() / n
                    + if font.1 == weight { 0.0 } else { 0.012 },
                font,
                fits.iter().map(|fit| fit.1).sum::<f64>() / n,
                fits.iter().map(|fit| fit.2).sum::<f64>() / n,
            ))
        })
        .collect();
    finalists.sort_by(|a, b| a.0.total_cmp(&b.0));
    let &(best, (family, weight, italic), spacing, size) = finalists.first()?;
    let gap = finalists
        .iter()
        .find(|(_, candidate, _, _)| candidate.0 != family)
        .map_or(0.04, |next| next.0 - best);
    let confidence =
        ((0.45 - best) * 1.7 + gap.min(0.08) * 2.0 + if samples.len() > 1 { 0.06 } else { 0.0 })
            .clamp(0.0, 1.0);
    (best < 0.38 && confidence >= 0.20).then(|| FontMatch {
        family: family.into(),
        weight,
        italic,
        spacing,
        size,
        confidence,
    })
}

fn normalize(mask: &GrayImage) -> GrayImage {
    imageops::resize(
        mask,
        SAMPLE_WIDTH,
        SAMPLE_HEIGHT,
        imageops::FilterType::Triangle,
    )
}

fn score(
    ctx: &Surface,
    sample: &GlyphSample,
    (family, weight, italic): Candidate<'_>,
    align: bool,
) -> Option<(f64, f64, f64)> {
    let candidate = ctx
        .render(&sample.text, family, weight, italic)
        .and_then(|mask| trim(&mask))?;
    let normalized = normalize(&candidate);
    let ratio = f64::from(candidate.width()) / f64::from(candidate.height());
    let distance = |dx: i32, dy: i32| {
        let mut error = 0u64;
        let mut ink = 0u64;
        for (x, y, actual) in sample.image.enumerate_pixels() {
            let (sx, sy) = (x as i32 + dx, y as i32 + dy);
            let reference = if sx >= 0 && sy >= 0 {
                normalized
                    .get_pixel_checked(sx as u32, sy as u32)
                    .map_or(0, |p| p[0])
            } else {
                0
            };
            error += u64::from(actual[0].abs_diff(reference));
            ink += u64::from(actual[0].max(reference));
        }
        error as f64 / ink.max(1) as f64
    };
    let mut best = distance(0, 0);
    if align {
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            best = best.min(distance(dx, dy) + 0.015);
        }
    }
    let aspect = (ratio / sample.ratio).ln().abs();
    let size =
        (sample.height / f64::from(candidate.height()) * f64::from(FONT_SIZE)).clamp(10.0, 110.0);
    let spacing =
        ((sample.ratio - ratio) * sample.height / (sample.text.len() - 1) as f64).clamp(-1.5, 4.0);
    Some((best * 0.72 + aspect * 0.28, spacing, size))
}

fn installed_families(ctx: &Surface) -> &'static [String] {
    static INSTALLED: OnceLock<Vec<String>> = OnceLock::new();
    unsafe extern "system" fn visit(
        font: *const LOGFONTW,
        _: *const TEXTMETRICW,
        kind: u32,
        context: LPARAM,
    ) -> i32 {
        if kind & TRUETYPE_FONTTYPE != 0 {
            let name = String::from_utf16_lossy(unsafe { &(*font).lfFaceName })
                .trim_matches('\0')
                .to_owned();
            if !name.is_empty() && !name.starts_with('@') && name.chars().all(|c| !c.is_control()) {
                unsafe { &mut *(context.0 as *mut BTreeSet<String>) }.insert(name);
            }
        }
        1
    }
    INSTALLED.get_or_init(|| {
        let mut names = BTreeSet::<String>::new();
        let query = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        unsafe {
            EnumFontFamiliesExW(
                ctx.dc,
                &query,
                Some(visit),
                LPARAM((&mut names as *mut BTreeSet<String>) as isize),
                0,
            );
        }
        let mut families = FAMILIES
            .iter()
            .map(|name| (*name).into())
            .collect::<Vec<String>>();
        names.retain(|name| {
            !families
                .iter()
                .any(|family| name.eq_ignore_ascii_case(family))
        });
        families.extend(names.into_iter().take(150));
        families
    })
}

const WIDTH: usize = 640;
const HEIGHT: usize = 64;

struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    pixels: *mut u8,
}

impl Surface {
    fn new() -> Option<Self> {
        // The bitmap is selected for the life of the memory DC and the mapped
        // bits are only read while that bitmap remains allocated.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: WIDTH as i32,
                    biHeight: -(HEIGHT as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = std::ptr::null_mut();
            let bitmap =
                match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut pixels, None, 0) {
                    Ok(value) => value,
                    Err(_) => {
                        let _ = DeleteDC(dc);
                        return None;
                    }
                };
            let old = SelectObject(dc, HGDIOBJ(bitmap.0));
            let _ = SetBkColor(dc, COLORREF(0));
            let _ = SetTextColor(dc, COLORREF(0x00ffffff));
            Some(Self {
                dc,
                bitmap,
                old,
                pixels: pixels.cast(),
            })
        }
    }
    fn render(&self, text: &[u16], family: &str, weight: u32, italic: bool) -> Option<GrayImage> {
        let name: Vec<_> = family.encode_utf16().chain([0]).collect();
        unsafe {
            let font = CreateFontW(
                -FONT_SIZE,
                0,
                0,
                0,
                weight as i32,
                u32::from(italic),
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                PCWSTR(name.as_ptr()),
            );
            if font.is_invalid() {
                return None;
            }
            let old = SelectObject(self.dc, HGDIOBJ(font.0));
            let mut actual = [0u16; 64];
            let len = GetTextFaceW(self.dc, Some(&mut actual));
            let correct = len > 0
                && String::from_utf16_lossy(&actual[..len as usize])
                    .trim_matches('\0')
                    .eq_ignore_ascii_case(family);
            let result = if correct {
                let mut extent = SIZE::default();
                let _ = GetTextExtentPoint32W(self.dc, text, &mut extent);
                let width = (extent.cx + 8).clamp(1, WIDTH as i32) as u32;
                let height = (extent.cy + 9).clamp(1, HEIGHT as i32) as u32;
                self.pixels.write_bytes(0, WIDTH * HEIGHT * 4);
                let drawn = TextOutW(self.dc, 2, 3, text).as_bool();
                let _ = GdiFlush();
                drawn.then(|| {
                    GrayImage::from_fn(width, height, |x, y| {
                        Luma([*self.pixels.add((y as usize * WIDTH + x as usize) * 4)])
                    })
                })
            } else {
                None
            };
            let _ = SelectObject(self.dc, old);
            let _ = DeleteObject(HGDIOBJ(font.0));
            result
        }
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognizes_a_font_from_several_rendered_words() {
        let surface = Surface::new().unwrap();
        let words = ["Bridge", "around", "quietly"];
        for (family, weight, italic) in [
            ("Georgia", 700, false),
            ("Consolas", 400, true),
            ("Courier New", 400, false),
        ] {
            let samples = words
                .iter()
                .map(|word| {
                    let text = word.encode_utf16().collect::<Vec<_>>();
                    (
                        *word,
                        surface.render(&text, family, weight, italic).unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            let found = closest(&samples, weight).unwrap();
            assert_eq!(found.family, family);
            assert_eq!(found.weight, weight);
            assert_eq!(found.italic, italic);
            assert!((found.size - 36.0).abs() < 1.0);
        }
    }
}
