//! CPU fallback compositor for frames sent through PushFPS Frame Input.
//! OCR and translation stay on their existing asynchronous pipeline; this module only
//! applies the most recent caption to the newest captured frame.

use crate::{
    config::Region,
    display::{VisualData, settings::Position},
    overlay::Caption,
    stream::StreamFramePacket,
};
use image::{DynamicImage, Rgba, RgbaImage, imageops};
use std::{
    hash::{Hash, Hasher},
    ptr,
};
use windows::{
    Win32::{
        Foundation::{COLORREF, RECT},
        Graphics::Gdi::*,
    },
    core::PCWSTR,
};

pub struct FrameCompositor {
    width: u32,
    height: u32,
    layer_key: u64,
    layer: Option<TextLayer>,
    patch_source: Option<String>,
    patch_image: Option<RgbaImage>,
}

struct TextLayer {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    mask: Vec<u8>,
    foreground: [u8; 3],
    background: [u8; 3],
    background_alpha: u8,
    radius: u32,
}

impl FrameCompositor {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            layer_key: 0,
            layer: None,
            patch_source: None,
            patch_image: None,
        }
    }

    /// Composites directly into a packed RGBA8 output buffer. The PushFPS sender
    /// passes its mapped slot here while that slot is hidden behind the write seqlock.
    pub fn compose_into(
        &mut self,
        rgba: &mut [u8],
        packet: &StreamFramePacket,
    ) -> Result<(), String> {
        if packet.metadata.pixel_format != "rgba" {
            return Err("Direct PushFPS composition requires an RGBA8 frame.".into());
        }
        let expected = self.width as usize * self.height as usize * 4;
        if rgba.len() != expected
            || packet.metadata.width != self.width
            || packet.metadata.height != self.height
        {
            return Err("Captured frame dimensions do not match the PushFPS output.".into());
        }
        let source_caption = packet
            .metadata
            .overlay
            .caption
            .as_ref()
            .filter(|caption| {
                !caption.text.trim().is_empty()
                    && (caption.display_until <= 0
                        || caption.display_until >= packet.metadata.timestamp)
            });
        let patch_source = source_caption
            .and_then(|caption| caption.visual.as_ref())
            .and_then(|visual| visual.patch.as_ref())
            .and_then(|patch| patch.image.as_deref());
        if self.patch_source.as_deref() != patch_source {
            self.patch_image = patch_source.and_then(decode_data_image);
            self.patch_source = patch_source.map(str::to_owned);
        }
        let caption = source_caption
            .and_then(|caption| normalize_caption(caption, packet.metadata.source_region));
        if let Some(caption) = caption {
            self.apply_removal(rgba, &caption, &packet.metadata.removal);
            self.apply_caption(rgba, &caption);
        }
        Ok(())
    }

    fn apply_removal(&mut self, pixels: &mut [u8], caption: &Caption, mode: &str) {
        if mode == "keep" || mode == "off" {
            return;
        }
        let Some(visual) = caption.visual.as_ref() else {
            return;
        };
        let mut rects = visual
            .covers
            .iter()
            .map(|cover| cover.rect)
            .collect::<Vec<_>>();
        if rects.is_empty() {
            if let Some(patch) = visual.patch.as_ref() {
                rects.push(patch.rect);
            } else if let Some(anchor) = visual.anchor.as_ref() {
                rects.extend(anchor.lines.iter().copied());
            }
        }
        if rects.is_empty() {
            return;
        }
        let patch = self.patch_image.as_ref();
        for rect in rects {
            let (left, top, right, bottom) = rect.pixels(self.width, self.height);
            let width = right.saturating_sub(left);
            let height = bottom.saturating_sub(top);
            if width < 2 || height < 2 {
                continue;
            }
            if matches!(mode, "reconstruct" | "smart")
                && let Some(replacement) = patch.as_ref()
            {
                let resized =
                    imageops::resize(*replacement, width, height, imageops::FilterType::Triangle);
                let source = resized.as_raw();
                for row in 0..height as usize {
                    let source_start = row * width as usize * 4;
                    let target_start =
                        ((top as usize + row) * self.width as usize + left as usize) * 4;
                    pixels[target_start..target_start + width as usize * 4]
                        .copy_from_slice(&source[source_start..source_start + width as usize * 4]);
                }
            } else if mode == "solid" {
                for y in top..bottom {
                    for x in left..right {
                        let offset = (y as usize * self.width as usize + x as usize) * 4;
                        blend_into(pixels, offset, Rgba([0, 0, 0, 224]));
                    }
                }
            } else {
                let mut source_pixels = Vec::with_capacity(width as usize * height as usize * 4);
                for y in top..bottom {
                    let start = (y as usize * self.width as usize + left as usize) * 4;
                    source_pixels.extend_from_slice(&pixels[start..start + width as usize * 4]);
                }
                let Some(source) = RgbaImage::from_raw(width, height, source_pixels) else {
                    continue;
                };
                let blurred = imageops::blur(&source, (height as f32 * 0.05).clamp(2.0, 10.0));
                let source = blurred.as_raw();
                for row in 0..height as usize {
                    let source_start = row * width as usize * 4;
                    let target_start =
                        ((top as usize + row) * self.width as usize + left as usize) * 4;
                    pixels[target_start..target_start + width as usize * 4]
                        .copy_from_slice(&source[source_start..source_start + width as usize * 4]);
                }
            }
        }
    }

    fn apply_caption(&mut self, pixels: &mut [u8], caption: &Caption) {
        let key = layer_key(caption, self.width, self.height);
        if self.layer_key != key {
            self.layer = render_layer(caption, self.width, self.height);
            self.layer_key = key;
        }
        let Some(layer) = self.layer.as_ref() else {
            return;
        };
        let right = (layer.x + layer.width).min(self.width);
        let bottom = (layer.y + layer.height).min(self.height);
        let background = Rgba([
            layer.background[0],
            layer.background[1],
            layer.background[2],
            layer.background_alpha,
        ]);
        for y in layer.y.min(self.height)..bottom {
            for x in layer.x.min(self.width)..right {
                let index =
                    ((y - layer.y) as usize * layer.width as usize) + (x - layer.x) as usize;
                let alpha = layer.mask.get(index).copied().unwrap_or(0);
                let local_x = x - layer.x;
                let local_y = y - layer.y;
                let radius = layer.radius.min(layer.width.min(layer.height) / 2);
                let in_corner = if radius == 0 {
                    true
                } else {
                    let cx = if local_x < radius {
                        radius
                    } else if local_x >= layer.width - radius {
                        layer.width - radius - 1
                    } else {
                        local_x
                    };
                    let cy = if local_y < radius {
                        radius
                    } else if local_y >= layer.height - radius {
                        layer.height - radius - 1
                    } else {
                        local_y
                    };
                    let dx = i64::from(local_x.abs_diff(cx));
                    let dy = i64::from(local_y.abs_diff(cy));
                    dx * dx + dy * dy <= i64::from(radius) * i64::from(radius)
                };
                let offset = (y as usize * self.width as usize + x as usize) * 4;
                if layer.background_alpha > 0 && in_corner {
                    blend_into(pixels, offset, background);
                }
                if alpha > 0 {
                    blend_into(
                        pixels,
                        offset,
                        Rgba([
                            layer.foreground[0],
                            layer.foreground[1],
                            layer.foreground[2],
                            alpha,
                        ]),
                    );
                }
            }
        }
    }
}

fn normalize_caption(caption: &Caption, crop: Region) -> Option<Caption> {
    let region = map_to_crop(caption.region, crop)?;
    let visual = if let Some(visual) = caption.visual.as_ref() {
        let anchor = if let Some(anchor) = visual.anchor.as_ref() {
            Some(crate::display::geometry::Anchor {
                bounds: map_to_crop(anchor.bounds, crop)?,
                lines: anchor
                    .lines
                    .iter()
                    .filter_map(|rect| map_to_crop(*rect, crop))
                    .collect(),
                speaker: anchor.speaker.and_then(|rect| map_to_crop(rect, crop)),
                alignment: anchor.alignment,
                vertical: anchor.vertical,
            })
        } else {
            None
        };
        let patch = if let Some(patch) = visual.patch.as_ref() {
            Some(crate::display::effects::Patch {
                rect: map_to_crop(patch.rect, crop)?,
                image: None,
                colors: None,
                feather: 0,
                provider: None,
                notice: "",
            })
        } else {
            None
        };
        Some(VisualData {
            anchor,
            patch,
            covers: visual
                .covers
                .iter()
                .filter_map(|cover| {
                    Some(crate::display::effects::Cover {
                        rect: map_to_crop(cover.rect, crop)?,
                        colors: cover.colors,
                    })
                })
                .collect(),
            protected: visual
                .protected
                .iter()
                .filter_map(|rect| map_to_crop(*rect, crop))
                .collect(),
            detected: visual.detected.clone(),
            viewport_pixels: visual.viewport_pixels * crop.width.max(0.01),
            safe_area: visual.safe_area.and_then(|rect| map_to_crop(rect, crop)),
            effective_mode: visual.effective_mode,
        })
    } else {
        None
    };
    Some(Caption {
        captured_at: caption.captured_at,
        source: caption.source.clone(),
        text: caption.text.clone(),
        style: caption.style.clone(),
        region,
        visual,
        cue_id: caption.cue_id,
        display_until: caption.display_until,
    })
}

fn map_to_crop(rect: Region, crop: Region) -> Option<Region> {
    if crop.width <= 0.0 || crop.height <= 0.0 {
        return None;
    }
    let left = (rect.x.max(crop.x) - crop.x) / crop.width;
    let top = (rect.y.max(crop.y) - crop.y) / crop.height;
    let right = ((rect.x + rect.width).min(crop.x + crop.width) - crop.x) / crop.width;
    let bottom = ((rect.y + rect.height).min(crop.y + crop.height) - crop.y) / crop.height;
    (right > left && bottom > top).then_some(Region {
        x: left.clamp(0.0, 1.0),
        y: top.clamp(0.0, 1.0),
        width: (right - left).clamp(0.0, 1.0),
        height: (bottom - top).clamp(0.0, 1.0),
    })
}

fn layer_key(caption: &Caption, width: u32, height: u32) -> u64 {
    let style = &caption.style;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    caption.cue_id.hash(&mut hasher);
    caption.text.hash(&mut hasher);
    style.font.hash(&mut hasher);
    style.size.hash(&mut hasher);
    style.weight.hash(&mut hasher);
    style.color.hash(&mut hasher);
    style.background.hash(&mut hasher);
    style.x.to_bits().hash(&mut hasher);
    style.y.to_bits().hash(&mut hasher);
    style.width.to_bits().hash(&mut hasher);
    style.opacity.to_bits().hash(&mut hasher);
    style.spacing.to_bits().hash(&mut hasher);
    format!("{:?}", caption.style.position()).hash(&mut hasher);
    if let Some(anchor) = caption
        .visual
        .as_ref()
        .and_then(|visual| visual.anchor.as_ref())
    {
        anchor.bounds.x.to_bits().hash(&mut hasher);
        anchor.bounds.y.to_bits().hash(&mut hasher);
        anchor.bounds.width.to_bits().hash(&mut hasher);
        anchor.bounds.height.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn render_layer(caption: &Caption, frame_width: u32, frame_height: u32) -> Option<TextLayer> {
    if caption.text.trim().is_empty() || frame_width == 0 || frame_height == 0 {
        return None;
    }
    let style = &caption.style;
    let anchor = caption
        .visual
        .as_ref()
        .and_then(|visual| visual.anchor.as_ref())
        .map(|anchor| anchor.bounds)
        .unwrap_or(caption.region);
    let position = style.position();
    let (x, y, width) = match position {
        Position::Floating => (
            (style.x.clamp(0.0, 1.0) * frame_width as f64) as u32,
            (style.y.clamp(0.0, 1.0) * frame_height as f64) as u32,
            (style.width.clamp(0.1, 1.0) * frame_width as f64) as u32,
        ),
        Position::Original => (
            (anchor.x.clamp(0.0, 1.0) * frame_width as f64) as u32,
            (anchor.y.clamp(0.0, 1.0) * frame_height as f64) as u32,
            (anchor.width.clamp(0.1, 1.0) * frame_width as f64) as u32,
        ),
        Position::Above => (
            (anchor.x.clamp(0.0, 1.0) * frame_width as f64) as u32,
            (anchor.y * frame_height as f64).max(0.0) as u32,
            (anchor.width.clamp(0.1, 1.0) * frame_width as f64) as u32,
        ),
        Position::Below => (
            (anchor.x.clamp(0.0, 1.0) * frame_width as f64) as u32,
            ((anchor.y + anchor.height) * frame_height as f64).min(frame_height as f64) as u32,
            (anchor.width.clamp(0.1, 1.0) * frame_width as f64) as u32,
        ),
    };
    let viewport_width = caption
        .visual
        .as_ref()
        .map_or(frame_width as f64, |visual| visual.viewport_pixels.max(1.0));
    let scale = frame_width as f64 / viewport_width;
    let font_size = (style.size as f64 * scale).clamp(10.0, 120.0) as i32;
    let padding = (style.padding as f64 * scale).clamp(0.0, 50.0) as u32;
    let layer_width = width
        .clamp(32, frame_width.saturating_sub(x).max(32))
        .min(4096);
    let rows = style.lines.clamp(1, 4);
    let layer_height = ((font_size as f64 * style.spacing.clamp(0.8, 2.0) * rows as f64).ceil()
        as u32
        + padding * 2
        + 8)
    .max((anchor.height * frame_height as f64) as u32)
    .clamp(24, frame_height.min(512));
    let layer_y = match position {
        Position::Above => y.saturating_sub(layer_height),
        Position::Below => y.saturating_sub(0),
        _ => y.min(frame_height.saturating_sub(layer_height)),
    };
    let layer_x = x.min(frame_width.saturating_sub(layer_width));
    let mask = render_text_mask(
        &caption.text,
        &style.font,
        style.weight,
        font_size,
        layer_width,
        layer_height,
        padding,
    )?;
    let (background, _) = parse_color(&style.background).unwrap_or(([16, 16, 26], 255));
    let (foreground, _) = parse_color(&style.color).unwrap_or(([255, 255, 255], 255));
    Some(TextLayer {
        x: layer_x,
        y: layer_y,
        width: layer_width,
        height: layer_height,
        mask,
        foreground,
        background,
        background_alpha: (style.opacity.clamp(0.0, 1.0) * 255.0) as u8,
        radius: (style.radius as f64 * scale).clamp(0.0, 48.0) as u32,
    })
}

fn render_text_mask(
    text: &str,
    family: &str,
    weight: u32,
    size: i32,
    width: u32,
    height: u32,
    padding: u32,
) -> Option<Vec<u8>> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) => bitmap,
            Err(_) => {
                let _ = DeleteDC(dc);
                return None;
            }
        };
        let old_bitmap = SelectObject(dc, HGDIOBJ(bitmap.0));
        let pixels = bits.cast::<u8>();
        if pixels.is_null() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(dc);
            return None;
        }
        pixels.write_bytes(0, width as usize * height as usize * 4);
        let name = family.encode_utf16().chain([0]).collect::<Vec<_>>();
        let font = CreateFontW(
            -size,
            0,
            0,
            0,
            weight.clamp(100, 1000) as i32,
            0,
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
            let _ = SelectObject(dc, old_bitmap);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(dc);
            return None;
        }
        let old_font = SelectObject(dc, HGDIOBJ(font.0));
        let _ = SetBkMode(dc, TRANSPARENT);
        let _ = SetTextColor(dc, COLORREF(0x00ff_ffff));
        let mut text_utf16 = text.encode_utf16().collect::<Vec<_>>();
        let mut rect = RECT {
            left: padding as i32,
            top: padding as i32,
            right: width as i32 - padding as i32,
            bottom: height as i32 - padding as i32,
        };
        let format = DT_CENTER | DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL;
        let _ = DrawTextW(dc, &mut text_utf16, &mut rect, format);
        let _ = GdiFlush();
        let mask = (0..width as usize * height as usize)
            .map(|index| {
                let base = pixels.add(index * 4);
                (*base).max(*base.add(1)).max(*base.add(2))
            })
            .collect();
        let _ = SelectObject(dc, old_font);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = SelectObject(dc, old_bitmap);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(dc);
        Some(mask)
    }
}

fn decode_data_image(value: &str) -> Option<RgbaImage> {
    let encoded = value.split_once(',').map_or(value, |(_, encoded)| encoded);
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    image::load_from_memory(&bytes)
        .ok()
        .map(DynamicImage::into_rgba8)
}

fn parse_color(value: &str) -> Option<([u8; 3], u8)> {
    let hex = value.strip_prefix('#')?;
    let rgb = match hex.len() {
        6 => [
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ],
        8 => [
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ],
        _ => return None,
    };
    let alpha = if hex.len() == 8 {
        u8::from_str_radix(&hex[6..8], 16).ok()?
    } else {
        255
    };
    Some((rgb, alpha))
}

#[cfg(test)]
fn blend(dst: Rgba<u8>, src: Rgba<u8>) -> Rgba<u8> {
    let a = u32::from(src[3]);
    let inv = 255 - a;
    Rgba([
        ((u32::from(src[0]) * a + u32::from(dst[0]) * inv + 127) / 255) as u8,
        ((u32::from(src[1]) * a + u32::from(dst[1]) * inv + 127) / 255) as u8,
        ((u32::from(src[2]) * a + u32::from(dst[2]) * inv + 127) / 255) as u8,
        255,
    ])
}

fn blend_into(pixels: &mut [u8], offset: usize, source: Rgba<u8>) {
    let alpha = u32::from(source[3]);
    let inverse = 255 - alpha;
    for channel in 0..3 {
        pixels[offset + channel] = ((u32::from(source[channel]) * alpha
            + u32::from(pixels[offset + channel]) * inverse
            + 127)
            / 255) as u8;
    }
    pixels[offset + 3] = 255;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_blend_keeps_transparent_edges_stable() {
        assert_eq!(
            blend(Rgba([20, 40, 60, 255]), Rgba([220, 200, 180, 0])),
            Rgba([20, 40, 60, 255])
        );
        assert_eq!(
            blend(Rgba([0, 0, 0, 255]), Rgba([255, 255, 255, 255])),
            Rgba([255, 255, 255, 255])
        );
    }

    #[test]
    fn color_parser_accepts_rgb_and_alpha_hex() {
        assert_eq!(parse_color("#1020ff"), Some(([16, 32, 255], 255)));
        assert_eq!(parse_color("#1020ff80"), Some(([16, 32, 255], 128)));
    }

    #[test]
    fn maps_subtitle_coordinates_into_a_selected_source_crop() {
        let crop = Region {
            x: 0.25,
            y: 0.5,
            width: 0.5,
            height: 0.25,
        };
        let mapped = map_to_crop(
            Region {
                x: 0.5,
                y: 0.625,
                width: 0.25,
                height: 0.125,
            },
            crop,
        )
        .unwrap();
        assert!((mapped.x - 0.5).abs() < 0.0001);
        assert!((mapped.y - 0.5).abs() < 0.0001);
        assert!((mapped.width - 0.5).abs() < 0.0001);
        assert!((mapped.height - 0.5).abs() < 0.0001);
        assert!(
            map_to_crop(
                Region {
                    x: 0.0,
                    y: 0.0,
                    width: 0.1,
                    height: 0.1
                },
                crop
            )
            .is_none()
        );
    }
}
