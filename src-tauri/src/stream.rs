use crate::{
    config::{Region, Source},
    native::capture::{CaptureSession, Sample},
    overlay::OverlayFrame,
};
use image::{RgbImage, codecs::jpeg::JpegEncoder};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const MAX_BUFFER_BYTES: usize = 320 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StreamSettings {
    pub enabled: bool,
    pub source: Option<Source>,
    pub capture_region: Region,
    pub width: u32,
    pub height: u32,
    pub fps: u8,
    pub delay_ms: u32,
    pub quality: u8,
    pub removal: String,
    pub audio_delay_ms: u32,
    /// Minimize the control window after the direct PushFPS capture has started.
    /// This keeps window-captured games and browsers from being occluded by LinguaPlay.
    pub minimize_on_start: bool,
}

impl Default for StreamSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            source: None,
            capture_region: Region {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            width: 1920,
            height: 1080,
            fps: 30,
            delay_ms: 1000,
            quality: 72,
            removal: "smart".into(),
            audio_delay_ms: 1000,
            minimize_on_start: true,
        }
    }
}

impl StreamSettings {
    pub fn valid(&self) -> bool {
        matches!(
            (self.width, self.height),
            (1280, 720) | (1920, 1080) | (2560, 1440)
        ) && matches!(self.fps, 30 | 60)
            && self.delay_ms <= 15_000
            && (40..=95).contains(&self.quality)
            && self.audio_delay_ms <= 15_000
            && self.capture_region.valid()
            && matches!(
                self.removal.as_str(),
                "smart" | "blur" | "solid" | "keep" | "reconstruct"
            )
    }
}

#[derive(Clone, Default)]
pub struct StreamOutput(Arc<Mutex<OutputState>>);

#[derive(Default)]
struct OutputState {
    running: bool,
    direct_mode: bool,
    settings: StreamSettings,
    frames: VecDeque<Arc<StreamFrame>>,
    frame_bytes: usize,
    captions: VecDeque<(i64, Arc<OverlayFrame>)>,
    sent_fps: f64,
    dropped_frames: u64,
    processing_ms: f64,
    capture_copy_ms: f64,
    resize_ms: f64,
    pack_ms: f64,
    encode_ms: f64,
    composite_ms: f64,
    transport_ms: f64,
    capture_to_output_ms: f64,
    frame_bytes_avg: f64,
    capture_fps: f64,
    processed_fps: f64,
    processed_window: Option<Instant>,
    processed_window_frames: u32,
    fps_window: Option<Instant>,
    fps_frames: u32,
    last_output_timestamp: i64,
}

struct StreamFrame {
    timestamp: i64,
    width: u32,
    height: u32,
    pixel_format: &'static str,
    pixels: Arc<Vec<u8>>,
    source_region: Region,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamStatus {
    pub running: bool,
    pub fps: f64,
    pub target_fps: u8,
    pub delay_ms: u32,
    pub buffer_seconds: f64,
    pub processing_ms: f64,
    pub capture_copy_ms: f64,
    pub resize_ms: f64,
    pub pack_ms: f64,
    pub encode_ms: f64,
    pub composite_ms: f64,
    pub transport_ms: f64,
    pub capture_to_output_ms: f64,
    pub frame_bytes: u64,
    pub pixel_format: &'static str,
    pub capture_fps: f64,
    pub processed_fps: f64,
    pub dropped_frames: u64,
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamFrameMetadata {
    pub timestamp: i64,
    pub delay_ms: u32,
    pub width: u32,
    pub height: u32,
    pub pixel_format: &'static str,
    pub removal: String,
    pub overlay: Arc<OverlayFrame>,
    pub source_region: Region,
}

pub struct StreamFramePacket {
    pub metadata: StreamFrameMetadata,
    pub pixels: Arc<Vec<u8>>,
}

pub struct StreamTask {
    pub cancel: CancellationToken,
    pub handle: JoinHandle<()>,
}

impl StreamOutput {
    pub fn begin(&self, settings: StreamSettings) -> Result<(), String> {
        if !settings.valid() {
            return Err("Stream settings are out of range.".into());
        }
        let mut state = self.0.lock().map_err(|error| error.to_string())?;
        state.running = true;
        state.direct_mode = false;
        state.settings = settings;
        state.frames.clear();
        state.frame_bytes = 0;
        state.sent_fps = 0.0;
        state.dropped_frames = 0;
        state.processing_ms = 0.0;
        state.capture_copy_ms = 0.0;
        state.resize_ms = 0.0;
        state.pack_ms = 0.0;
        state.encode_ms = 0.0;
        state.composite_ms = 0.0;
        state.transport_ms = 0.0;
        state.capture_to_output_ms = 0.0;
        state.frame_bytes_avg = 0.0;
        state.capture_fps = 0.0;
        state.processed_fps = 0.0;
        state.processed_window = Some(Instant::now());
        state.processed_window_frames = 0;
        state.fps_frames = 0;
        state.fps_window = Some(Instant::now());
        state.last_output_timestamp = 0;
        Ok(())
    }

    pub fn begin_direct(&self, settings: StreamSettings) -> Result<(), String> {
        self.begin(settings)?;
        let mut state = self.0.lock().map_err(|error| error.to_string())?;
        state.direct_mode = true;
        Ok(())
    }

    pub fn stop(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.running = false;
            state.frames.clear();
            state.frame_bytes = 0;
            if let Some(latest) = state.captions.pop_back() {
                state.captions.clear();
                state.captions.push_back(latest);
            }
        }
    }

    pub fn status(&self) -> StreamStatus {
        self.0
            .lock()
            .map(|state| {
                let buffer_seconds = state
                    .frames
                    .front()
                    .zip(state.frames.back())
                    .map_or(0.0, |(first, last)| {
                        (last.timestamp - first.timestamp).max(0) as f64 / 1000.0
                    });
                StreamStatus {
                    running: state.running,
                    fps: state.sent_fps,
                    target_fps: state.settings.fps,
                    delay_ms: state.settings.delay_ms,
                    buffer_seconds,
                    processing_ms: state.processing_ms,
                    capture_copy_ms: state.capture_copy_ms,
                    resize_ms: state.resize_ms,
                    pack_ms: state.pack_ms,
                    encode_ms: state.encode_ms,
                    composite_ms: state.composite_ms,
                    transport_ms: state.transport_ms,
                    capture_to_output_ms: state.capture_to_output_ms,
                    frame_bytes: state.frame_bytes_avg.round() as u64,
                    pixel_format: state
                        .frames
                        .back()
                        .map_or("none", |frame| frame.pixel_format),
                    capture_fps: state.capture_fps,
                    processed_fps: state.processed_fps,
                    dropped_frames: state.dropped_frames,
                    width: state.settings.width,
                    height: state.settings.height,
                }
            })
            .unwrap_or(StreamStatus {
                running: false,
                fps: 0.0,
                target_fps: 60,
                delay_ms: 0,
                buffer_seconds: 0.0,
                processing_ms: 0.0,
                capture_copy_ms: 0.0,
                resize_ms: 0.0,
                pack_ms: 0.0,
                encode_ms: 0.0,
                composite_ms: 0.0,
                transport_ms: 0.0,
                capture_to_output_ms: 0.0,
                frame_bytes: 0,
                pixel_format: "none",
                capture_fps: 0.0,
                processed_fps: 0.0,
                dropped_frames: 0,
                width: 1920,
                height: 1080,
            })
    }

    pub fn push_caption(&self, frame: OverlayFrame, timestamp: i64) {
        let Ok(mut state) = self.0.lock() else { return };
        if !state.running {
            state.captions.clear();
            state.captions.push_back((timestamp, Arc::new(frame)));
            return;
        }
        state.captions.push_back((timestamp, Arc::new(frame)));
        while state.captions.len() > 900
            || state
                .captions
                .front()
                .is_some_and(|(first, _)| timestamp.saturating_sub(*first) > 16_000)
        {
            state.captions.pop_front();
        }
    }

    pub fn push_sample(&self, sample: &Sample) -> Result<(), String> {
        let start = Instant::now();
        let (width, height, quality, fps, delay_ms) = {
            let state = self.0.lock().map_err(|error| error.to_string())?;
            if !state.running {
                return Ok(());
            }
            (
                state.settings.width,
                state.settings.height,
                state.settings.quality,
                state.settings.fps,
                state.settings.delay_ms,
            )
        };
        let rgba_only = sample.image.dimensions() == (0, 0);
        let source_dimensions = sample.dimensions();
        let resize_start = Instant::now();
        let resized = if rgba_only || source_dimensions == (width, height) {
            None
        } else {
            Some(resize_rgb_fast(&sample.image, width, height))
        };
        let resized_rgba = if rgba_only && source_dimensions != (width, height) {
            Some(Arc::new(resize_rgba_fast(
                &sample.rgba,
                source_dimensions.0,
                source_dimensions.1,
                width,
                height,
            )))
        } else {
            None
        };
        let resize_ms = resize_start.elapsed().as_secs_f64() * 1000.0;
        let image = resized.as_ref().unwrap_or(&sample.image);
        let mut pack_ms = 0.0;
        let mut encode_ms = 0.0;
        let (pixel_format, pixels) = if rgba_only {
            (
                "rgba",
                resized_rgba
                    .unwrap_or_else(|| Arc::clone(&sample.rgba)),
            )
        } else if raw_queue_fits(width, height, fps, delay_ms) {
            let rgba_bytes = width as usize * height as usize * 4;
            if resized.is_none() && sample.rgba.len() == rgba_bytes {
                ("rgba", sample.rgba.clone())
            } else {
                let pack_start = Instant::now();
                let mut rgba = Vec::with_capacity(rgba_bytes);
                for rgb in image.as_raw().chunks_exact(3) {
                    rgba.extend_from_slice(rgb);
                    rgba.push(255);
                }
                pack_ms = pack_start.elapsed().as_secs_f64() * 1000.0;
                ("rgba", Arc::new(rgba))
            }
        } else {
            let encode_start = Instant::now();
            let mut jpeg =
                Vec::with_capacity((width as usize * height as usize / 5).min(2_000_000));
            JpegEncoder::new_with_quality(&mut jpeg, quality)
                .encode(
                    image.as_raw(),
                    width,
                    height,
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|error| error.to_string())?;
            encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;
            ("jpeg", Arc::new(jpeg))
        };
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        let now = unix_ms();
        let timestamp = now.saturating_sub(sample.captured.elapsed().as_millis() as i64);
        let frame = Arc::new(StreamFrame {
            timestamp,
            width,
            height,
            pixel_format,
            pixels,
            source_region: sample.area,
        });
        let mut state = self.0.lock().map_err(|error| error.to_string())?;
        if !state.running {
            return Ok(());
        }
        if state.direct_mode {
            state.frames.clear();
            state.frame_bytes = 0;
        }
        let payload_bytes = frame.pixels.len();
        state.frame_bytes += payload_bytes;
        state.frames.push_back(frame);
        state.processing_ms = state.processing_ms * 0.8 + elapsed * 0.2;
        state.capture_copy_ms = state.capture_copy_ms * 0.8 + sample.copy_ms * 0.2;
        state.capture_fps = sample.capture_fps;
        state.resize_ms = state.resize_ms * 0.8 + resize_ms * 0.2;
        state.pack_ms = state.pack_ms * 0.8 + pack_ms * 0.2;
        state.encode_ms = state.encode_ms * 0.8 + encode_ms * 0.2;
        state.frame_bytes_avg = state.frame_bytes_avg * 0.8 + payload_bytes as f64 * 0.2;
        state.processed_window_frames += 1;
        if state
            .processed_window
            .is_some_and(|window| window.elapsed() >= Duration::from_secs(1))
        {
            let elapsed = state
                .processed_window
                .map_or(1.0, |window| window.elapsed().as_secs_f64());
            state.processed_fps = state.processed_window_frames as f64 / elapsed;
            state.processed_window_frames = 0;
            state.processed_window = Some(Instant::now());
        }
        let horizon = i64::from(state.settings.delay_ms) + 250;
        while state.frames.front().is_some_and(|first| {
            state.frame_bytes > MAX_BUFFER_BYTES
                || timestamp.saturating_sub(first.timestamp) > horizon
        }) {
            let over_budget = state.frame_bytes > MAX_BUFFER_BYTES;
            if let Some(old) = state.frames.pop_front() {
                state.frame_bytes = state.frame_bytes.saturating_sub(old.pixels.len());
                if over_budget {
                    state.dropped_frames += 1;
                }
            }
        }
        Ok(())
    }

    pub fn frame_packet(&self, since: i64) -> Result<Option<StreamFramePacket>, String> {
        let (frame, overlay, delay_ms, removal) = {
            let mut state = self.0.lock().map_err(|error| error.to_string())?;
            if !state.running {
                return Ok(None);
            }
            let target = unix_ms().saturating_sub(i64::from(state.settings.delay_ms));
            let frame = state
                .frames
                .iter()
                .rev()
                .find(|frame| frame.timestamp <= target && frame.timestamp > since)
                .cloned();
            let Some(frame) = frame else { return Ok(None) };
            let overlay = state
                .captions
                .iter()
                .rev()
                .find(|(timestamp, _)| *timestamp <= frame.timestamp)
                .map(|(_, frame)| Arc::clone(frame))
                .unwrap_or_else(|| Arc::new(OverlayFrame::default()));
            if frame.timestamp > state.last_output_timestamp {
                state.last_output_timestamp = frame.timestamp;
                state.fps_frames += 1;
                if state
                    .fps_window
                    .is_some_and(|window| window.elapsed() >= Duration::from_secs(1))
                {
                    let elapsed = state
                        .fps_window
                        .map_or(1.0, |window| window.elapsed().as_secs_f64());
                    state.sent_fps = state.fps_frames as f64 / elapsed;
                    state.fps_frames = 0;
                    state.fps_window = Some(Instant::now());
                }
            }
            (
                frame,
                overlay,
                state.settings.delay_ms,
                state.settings.removal.clone(),
            )
        };
        Ok(Some(StreamFramePacket {
            metadata: StreamFrameMetadata {
                timestamp: frame.timestamp,
                delay_ms,
                width: frame.width,
                height: frame.height,
                pixel_format: frame.pixel_format,
                removal,
                overlay,
                source_region: frame.source_region,
            },
            pixels: frame.pixels.clone(),
        }))
    }

    /// Returns the newest captured frame without a browser client's cursor or delay policy.
    /// The direct PushFPS sender consumes frames on the same thread that captures them, so
    /// newest-frame delivery avoids building a second queue or waiting for OBS polling.
    pub fn latest_direct_packet(&self) -> Result<Option<StreamFramePacket>, String> {
        let state = self.0.lock().map_err(|error| error.to_string())?;
        if !state.running {
            return Ok(None);
        }
        let Some(frame) = state.frames.back().cloned() else {
            return Ok(None);
        };
        let overlay = state
            .captions
            .iter()
            .rev()
            .find(|(timestamp, _)| *timestamp <= frame.timestamp)
                .map(|(_, frame)| Arc::clone(frame))
                .unwrap_or_else(|| Arc::new(OverlayFrame::default()));
        Ok(Some(StreamFramePacket {
            metadata: StreamFrameMetadata {
                timestamp: frame.timestamp,
                delay_ms: 0,
                width: frame.width,
                height: frame.height,
                pixel_format: frame.pixel_format,
                removal: state.settings.removal.clone(),
                overlay,
                source_region: frame.source_region,
            },
            pixels: frame.pixels.clone(),
        }))
    }

    pub fn record_direct_output(
        &self,
        composite_ms: f64,
        transport_ms: f64,
        capture_to_output_ms: f64,
        dropped: u64,
    ) {
        let Ok(mut state) = self.0.lock() else { return };
        state.composite_ms = state.composite_ms * 0.8 + composite_ms * 0.2;
        state.transport_ms = state.transport_ms * 0.8 + transport_ms * 0.2;
        state.capture_to_output_ms = state.capture_to_output_ms * 0.8 + capture_to_output_ms * 0.2;
        state.dropped_frames = state.dropped_frames.saturating_add(dropped);
        state.fps_frames += 1;
        if state
            .fps_window
            .is_some_and(|window| window.elapsed() >= Duration::from_secs(1))
        {
            let elapsed = state
                .fps_window
                .map_or(1.0, |window| window.elapsed().as_secs_f64());
            state.sent_fps = state.fps_frames as f64 / elapsed;
            state.fps_frames = 0;
            state.fps_window = Some(Instant::now());
        }
    }
}

fn raw_queue_fits(width: u32, height: u32, fps: u8, delay_ms: u32) -> bool {
    let Some(frame_bytes) = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return false;
    };
    let buffered_ms = u64::from(delay_ms) + 250;
    let buffered_frames = (buffered_ms * u64::from(fps)).div_ceil(1000) + 1;
    frame_bytes
        .checked_mul(buffered_frames)
        .is_some_and(|bytes| bytes <= MAX_BUFFER_BYTES as u64)
}

// Bilinear down/up-scaling avoids the more expensive generic filter setup on
// every video frame while retaining smooth subtitle edges and acceptable video quality.
fn resize_rgb_fast(source: &RgbImage, width: u32, height: u32) -> RgbImage {
    let (source_width, source_height) = source.dimensions();
    if source_width == 0 || source_height == 0 || width == 0 || height == 0 {
        return RgbImage::new(width, height);
    }
    let input = source.as_raw();
    let mut output = vec![0; width as usize * height as usize * 3];
    let x_scale = source_width as f32 / width as f32;
    let y_scale = source_height as f32 / height as f32;
    let x_steps = (0..width)
        .map(|x| {
            let source_x = ((x as f32 + 0.5) * x_scale - 0.5).clamp(0.0, (source_width - 1) as f32);
            let x0 = source_x as u32;
            let x1 = (x0 + 1).min(source_width - 1);
            let fx = ((source_x - x0 as f32) * 256.0).round() as u32;
            (x0, x1, 256 - fx, fx)
        })
        .collect::<Vec<_>>();
    let row_bytes = width as usize * 3;
    use rayon::prelude::*;
    output
        .par_chunks_mut(row_bytes)
        .enumerate()
        .for_each(|(y, row)| {
            let source_y =
                ((y as f32 + 0.5) * y_scale - 0.5).clamp(0.0, (source_height - 1) as f32);
            let y0 = source_y as u32;
            let y1 = (y0 + 1).min(source_height - 1);
            let fy = ((source_y - y0 as f32) * 256.0).round() as u32;
            let wy0 = 256 - fy;
            for (x, &(x0, x1, wx0, wx1)) in x_steps.iter().enumerate() {
                let top_left = ((y0 * source_width + x0) * 3) as usize;
                let top_right = ((y0 * source_width + x1) * 3) as usize;
                let bottom_left = ((y1 * source_width + x0) * 3) as usize;
                let bottom_right = ((y1 * source_width + x1) * 3) as usize;
                let target = x * 3;
                for channel in 0..3 {
                    let value = input[top_left + channel] as u32 * wx0 * wy0
                        + input[top_right + channel] as u32 * wx1 * wy0
                        + input[bottom_left + channel] as u32 * wx0 * fy
                        + input[bottom_right + channel] as u32 * wx1 * fy;
                    row[target + channel] = ((value + 32_768) >> 16) as u8;
                }
            }
        });
    RgbImage::from_raw(width, height, output).expect("resized RGB dimensions are valid")
}

fn resize_rgba_fast(
    source: &[u8],
    source_width: u32,
    source_height: u32,
    width: u32,
    height: u32,
) -> Vec<u8> {
    if source_width == 0
        || source_height == 0
        || width == 0
        || height == 0
        || source.len() < source_width as usize * source_height as usize * 4
    {
        return Vec::new();
    }
    let mut output = vec![0; width as usize * height as usize * 4];
    let x_scale = source_width as f32 / width as f32;
    let y_scale = source_height as f32 / height as f32;
    let x_steps = (0..width)
        .map(|x| {
            let source_x = ((x as f32 + 0.5) * x_scale - 0.5)
                .clamp(0.0, (source_width - 1) as f32);
            let x0 = source_x as u32;
            let x1 = (x0 + 1).min(source_width - 1);
            let fx = ((source_x - x0 as f32) * 256.0).round() as u32;
            (x0, x1, 256 - fx, fx)
        })
        .collect::<Vec<_>>();
    let row_bytes = width as usize * 4;
    use rayon::prelude::*;
    output
        .par_chunks_mut(row_bytes)
        .enumerate()
        .for_each(|(y, row)| {
            let source_y = ((y as f32 + 0.5) * y_scale - 0.5)
                .clamp(0.0, (source_height - 1) as f32);
            let y0 = source_y as u32;
            let y1 = (y0 + 1).min(source_height - 1);
            let fy = ((source_y - y0 as f32) * 256.0).round() as u32;
            let wy0 = 256 - fy;
            for (x, &(x0, x1, wx0, wx1)) in x_steps.iter().enumerate() {
                let top_left = ((y0 * source_width + x0) * 4) as usize;
                let top_right = ((y0 * source_width + x1) * 4) as usize;
                let bottom_left = ((y1 * source_width + x0) * 4) as usize;
                let bottom_right = ((y1 * source_width + x1) * 4) as usize;
                let target = x * 4;
                for channel in 0..4 {
                    let value = source[top_left + channel] as u32 * wx0 * wy0
                        + source[top_right + channel] as u32 * wx1 * wy0
                        + source[bottom_left + channel] as u32 * wx0 * fy
                        + source[bottom_right + channel] as u32 * wx1 * fy;
                    row[target + channel] = ((value + 32_768) >> 16) as u8;
                }
            }
        });
    output
}

#[cfg(test)]
mod tests {
    use super::{StreamOutput, StreamSettings, resize_rgb_fast};
    use crate::config::Region;
    use crate::native::capture::Sample;
    use image::{Rgb, RgbImage};
    use std::sync::Arc;

    fn rgba(image: &RgbImage) -> Arc<Vec<u8>> {
        Arc::new(
            image
                .as_raw()
                .chunks_exact(3)
                .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
                .collect(),
        )
    }

    #[test]
    fn fast_resize_preserves_solid_color_and_dimensions() {
        let source = RgbImage::from_pixel(17, 9, Rgb([31, 127, 241]));
        let resized = resize_rgb_fast(&source, 11, 7);
        assert_eq!(resized.dimensions(), (11, 7));
        assert!(resized.pixels().all(|pixel| pixel.0 == [31, 127, 241]));
    }

    #[test]
    fn fast_resize_interpolates_between_pixels() {
        let mut source = RgbImage::new(2, 2);
        source.put_pixel(0, 0, Rgb([0, 0, 0]));
        source.put_pixel(1, 0, Rgb([255, 255, 255]));
        source.put_pixel(0, 1, Rgb([255, 255, 255]));
        source.put_pixel(1, 1, Rgb([0, 0, 0]));
        let resized = resize_rgb_fast(&source, 3, 3);
        assert_eq!(resized.get_pixel(1, 1).0, [128, 128, 128]);
    }

    #[test]
    fn raw_transport_is_used_only_when_the_delay_buffer_fits_in_memory() {
        assert!(super::raw_queue_fits(2560, 1440, 60, 0));
        assert!(super::raw_queue_fits(1280, 720, 30, 2_000));
        assert!(!super::raw_queue_fits(2560, 1440, 60, 125));
        assert!(!super::raw_queue_fits(2560, 1440, 30, 1_000));
    }

    #[test]
    #[ignore = "manual release-mode resize benchmark"]
    fn benchmark_fast_resize_for_obs_sizes() {
        use std::{hint::black_box, time::Instant};
        for (source_size, output_size) in [
            ((1920, 1080), (1280, 720)),
            ((2560, 1440), (1280, 720)),
            ((2560, 1440), (1920, 1080)),
            ((2560, 1440), (2560, 1440)),
        ] {
            let source = RgbImage::from_pixel(source_size.0, source_size.1, Rgb([120, 80, 40]));
            for _ in 0..3 {
                black_box(resize_rgb_fast(&source, output_size.0, output_size.1));
            }
            let iterations = 60;
            let start = Instant::now();
            for _ in 0..iterations {
                black_box(resize_rgb_fast(&source, output_size.0, output_size.1));
            }
            let ms = start.elapsed().as_secs_f64() * 1000.0 / iterations as f64;
            println!(
                "resize only {}x{} -> {}x{}: {:.2} ms/frame ({:.1} resize FPS)",
                source_size.0,
                source_size.1,
                output_size.0,
                output_size.1,
                ms,
                1000.0 / ms
            );

            if matches!(output_size, (1280, 720) | (1920, 1080) | (2560, 1440)) {
                let output = StreamOutput::default();
                output
                    .begin(StreamSettings {
                        enabled: true,
                        source: None,
                        capture_region: Region {
                            x: 0.0,
                            y: 0.0,
                            width: 1.0,
                            height: 1.0,
                        },
                        width: output_size.0,
                        height: output_size.1,
                        fps: 30,
                        delay_ms: 1000,
                        quality: 72,
                        removal: "keep".into(),
                        audio_delay_ms: 0,
                        minimize_on_start: false,
                    })
                    .expect("benchmark stream settings are valid");
                let sample = Sample {
                    area: crate::config::Region {
                        x: 0.0,
                        y: 0.0,
                        width: 1.0,
                        height: 1.0,
                    },
                    image: source.clone(),
                    rgba: rgba(&source),
                    copy_ms: 0.0,
                    capture_fps: 60.0,
                    captured: Instant::now(),
                    source_size,
                };
                for _ in 0..3 {
                    output
                        .push_sample(&sample)
                        .expect("benchmark frame accepted");
                }
                let iterations = 60;
                let start = Instant::now();
                for _ in 0..iterations {
                    output
                        .push_sample(&sample)
                        .expect("benchmark frame accepted");
                }
                let ms = start.elapsed().as_secs_f64() * 1000.0 / iterations as f64;
                let status = output.status();
                println!(
                    "full CPU frame prep {}x{} -> {}x{}: {:.2} ms/frame, resize {:.2} ms, RGBA pack {:.2} ms, JPEG encode {:.2} ms",
                    source_size.0,
                    source_size.1,
                    output_size.0,
                    output_size.1,
                    ms,
                    status.resize_ms,
                    status.pack_ms,
                    status.encode_ms
                );
            }
        }

        let output = StreamOutput::default();
        output
            .begin(StreamSettings {
                enabled: true,
                source: None,
                capture_region: Region {
                    x: 0.0,
                    y: 0.0,
                    width: 1.0,
                    height: 1.0,
                },
                width: 2560,
                height: 1440,
                fps: 60,
                delay_ms: 0,
                quality: 72,
                removal: "keep".into(),
                audio_delay_ms: 0,
                minimize_on_start: false,
            })
            .expect("raw low-latency settings are valid");
        let source = RgbImage::from_pixel(2560, 1440, Rgb([120, 80, 40]));
        let rgba = rgba(&source);
        let sample = Sample {
            area: crate::config::Region {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
            image: source,
            rgba,
            copy_ms: 0.0,
            capture_fps: 60.0,
            captured: Instant::now(),
            source_size: (2560, 1440),
        };
        for _ in 0..3 {
            output.push_sample(&sample).expect("raw frame accepted");
        }
        let start = Instant::now();
        for _ in 0..60 {
            output.push_sample(&sample).expect("raw frame accepted");
        }
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0 / 60.0;
        let status = output.status();
        println!(
            "full-frame low-latency RGBA 2560x1440: {:.2} ms/frame, resize {:.2} ms, pack {:.2} ms, frame {:.0} KB",
            elapsed_ms,
            status.resize_ms,
            status.pack_ms,
            status.frame_bytes as f64 / 1024.0,
        );
    }
}

pub fn start_capture(
    output: StreamOutput,
    source: Source,
    capture_region: Region,
    fps: u8,
    cancel: CancellationToken,
) -> Result<StreamTask, String> {
    let session = CaptureSession::open(&source, capture_region, 1000 / u64::from(fps))?;
    session.fade_capture_border(&source);
    let mut frames = session.frames.clone();
    let task_cancel = cancel.clone();
    let handle = tokio::task::spawn_blocking(move || {
        let _session = session;
        loop {
            if task_cancel.is_cancelled() {
                break;
            }
            match frames.has_changed() {
                Ok(true) => {
                    let sample = frames.borrow_and_update().clone();
                    if let Some(Ok(sample)) = sample
                        && let Err(error) = output.push_sample(&sample)
                    {
                        log::warn!("Stream frame processing failed: {error}");
                    }
                }
                Ok(false) => std::thread::sleep(Duration::from_millis(2)),
                Err(_) => break,
            }
        }
    });
    Ok(StreamTask { cancel, handle })
}

pub fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
