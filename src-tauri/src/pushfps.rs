//! Sender for PushFPS Frame Input API v1.
//!
//! The wire layout and seqlock protocol are implemented independently from the
//! MIT-licensed public header. PushFPS itself is not linked or embedded.

use crate::{
    native::capture::CaptureSession,
    pushfps_compositor::FrameCompositor,
    stream::{StreamOutput, StreamTask},
};
use std::{
    ffi::c_void,
    ptr::{self, NonNull},
    sync::atomic::{AtomicU32, AtomicU64, Ordering, compiler_fence},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Memory::{
                CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
                PAGE_READWRITE, UnmapViewOfFile,
            },
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::{CreateEventW, GetCurrentProcessId, SetEvent},
        },
    },
    core::PCWSTR,
};

pub const MAGIC: u32 = 0x4E49_4650;
pub const VERSION: u32 = 1;
pub const HEADER_BYTES: usize = 4096;
pub const SLOT_COUNT: usize = 3;
pub const MAX_SIDE: u32 = 8192;
pub const FORMAT_BGRA8: u32 = 1;
pub const FORMAT_RGBA8: u32 = 2;
const MAX_MAPPING_BYTES: usize = 1_000_000_000;

#[repr(C)]
struct SlotDescriptor {
    seq: AtomicU32,
    width: u32,
    height: u32,
    stride: u32,
    format: u32,
    flags: u32,
    timestamp_100ns: i64,
    frame_index: u64,
    reserved: [u8; 24],
}

#[repr(C, align(8))]
struct FrameInputHeader {
    magic: u32,
    version: u32,
    header_bytes: u32,
    slot_count: u32,
    max_width: u32,
    max_height: u32,
    slot_bytes: u64,
    fps_num: u32,
    fps_den: u32,
    sender_pid: u32,
    color_space: u32,
    latest_slot: AtomicU32,
    pad0: u32,
    frame_counter: AtomicU64,
    sender_name: [u8; 64],
    reserved: [u8; 3776],
    slots: [SlotDescriptor; SLOT_COUNT],
}

pub struct FrameInputSender {
    mapping: HANDLE,
    ready: HANDLE,
    view: NonNull<u8>,
    max_width: u32,
    max_height: u32,
    slot_bytes: usize,
    sent: u64,
}

// The mapping and event are exclusively owned by this sender and are only touched by
// its worker thread after construction; the shared consumer synchronizes via the API atomics.
unsafe impl Send for FrameInputSender {}

impl FrameInputSender {
    pub fn open(
        channel: &str,
        max_width: u32,
        max_height: u32,
        fps_num: u32,
        fps_den: u32,
        sender_name: &str,
    ) -> Result<Self, String> {
        validate_channel(channel)?;
        if max_width == 0 || max_height == 0 || max_width > MAX_SIDE || max_height > MAX_SIDE {
            return Err(
                "PushFPS maximum frame dimensions must be between 1 and 8192 pixels.".into(),
            );
        }
        let slot_bytes = usize::try_from(u64::from(max_width) * u64::from(max_height) * 4)
            .map_err(|_| "PushFPS frame dimensions exceed this system's address space.")?;
        let mapping_bytes = HEADER_BYTES
            .checked_add(
                slot_bytes
                    .checked_mul(SLOT_COUNT)
                    .ok_or("PushFPS mapping size overflow.")?,
            )
            .filter(|size| *size <= MAX_MAPPING_BYTES)
            .ok_or("PushFPS mapping exceeds the 1 GB safety limit.")?;
        let base = format!("Local\\PushFPS.FrameInput.{channel}");
        let base_wide = wide(&base);
        let ready_name = wide(&format!("{base}.Ready"));
        let mapping = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                (mapping_bytes as u64 >> 32) as u32,
                mapping_bytes as u32,
                PCWSTR(base_wide.as_ptr()),
            )
        }
        .map_err(|error| format!("Could not create PushFPS shared memory: {error}"))?;
        let mapped = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, mapping_bytes) };
        let Some(view) = NonNull::new(mapped.Value.cast::<u8>()) else {
            unsafe {
                let _ = CloseHandle(mapping);
            }
            return Err("Could not map PushFPS shared memory into LinguaPlay.".into());
        };
        let ready = match unsafe { CreateEventW(None, false, false, PCWSTR(ready_name.as_ptr())) } {
            Ok(handle) => handle,
            Err(error) => {
                unsafe {
                    let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                        Value: view.as_ptr().cast(),
                    });
                    let _ = CloseHandle(mapping);
                }
                return Err(format!(
                    "Could not create the PushFPS frame-ready event: {error}"
                ));
            }
        };

        let mut sender = Self {
            mapping,
            ready,
            view,
            max_width,
            max_height,
            slot_bytes,
            sent: 0,
        };
        sender.initialize(fps_num, fps_den, sender_name);
        Ok(sender)
    }

    fn initialize(&mut self, fps_num: u32, fps_den: u32, sender_name: &str) {
        let view = self.view.as_ptr();
        let max_width = self.max_width;
        let max_height = self.max_height;
        let slot_bytes = self.slot_bytes as u64;
        let sender_pid = unsafe { GetCurrentProcessId() };
        unsafe {
            ptr::write_volatile(
                ptr::addr_of_mut!((*view.cast::<FrameInputHeader>()).magic),
                0,
            );
        }
        compiler_fence(Ordering::Release);
        unsafe {
            ptr::write_bytes(view, 0, HEADER_BYTES);
        }
        let header = unsafe { &mut *view.cast::<FrameInputHeader>() };
        header.version = VERSION;
        header.header_bytes = HEADER_BYTES as u32;
        header.slot_count = SLOT_COUNT as u32;
        header.max_width = max_width;
        header.max_height = max_height;
        header.slot_bytes = slot_bytes;
        header.fps_num = fps_num;
        header.fps_den = fps_den;
        header.sender_pid = sender_pid;
        header.color_space = 0;
        header.latest_slot.store(0, Ordering::Relaxed);
        header.pad0 = 0;
        header.frame_counter.store(0, Ordering::Relaxed);
        let max_bytes = header.sender_name.len().saturating_sub(1);
        let name = truncate_utf8(sender_name.as_bytes(), max_bytes);
        header.sender_name[..name.len()].copy_from_slice(name);
        compiler_fence(Ordering::Release);
        header.magic = MAGIC;
    }

    #[cfg(test)]
    pub fn send(
        &mut self,
        pixels: &[u8],
        width: u32,
        height: u32,
        stride: u32,
        format: u32,
        timestamp_100ns: Option<i64>,
        discontinuity: bool,
    ) -> Result<u64, String> {
        self.send_with(
            pixels,
            width,
            height,
            stride,
            format,
            timestamp_100ns,
            discontinuity,
            |_| Ok(()),
        )
    }

    /// Copies the source frame into the next shared slot, lets the caller finish
    /// composition there while the slot is protected by the seqlock, then publishes it.
    pub fn send_with<F>(
        &mut self,
        pixels: &[u8],
        width: u32,
        height: u32,
        stride: u32,
        format: u32,
        timestamp_100ns: Option<i64>,
        discontinuity: bool,
        compose_in_slot: F,
    ) -> Result<u64, String>
    where
        F: FnOnce(&mut [u8]) -> Result<(), String>,
    {
        if width == 0 || height == 0 || width > self.max_width || height > self.max_height {
            return Err("PushFPS frame dimensions exceed the opened channel.".into());
        }
        let row_bytes = width
            .checked_mul(4)
            .ok_or("PushFPS frame row size overflow.")?;
        if stride < row_bytes {
            return Err("PushFPS frame stride is smaller than width × 4.".into());
        }
        if !matches!(format, FORMAT_BGRA8 | FORMAT_RGBA8) {
            return Err("PushFPS supports BGRA8 and RGBA8 frames only.".into());
        }
        let needed = (height as usize - 1)
            .checked_mul(stride as usize)
            .and_then(|offset| offset.checked_add(row_bytes as usize))
            .ok_or("PushFPS input frame size overflow.")?;
        if pixels.len() < needed {
            return Err("PushFPS input buffer does not contain every pixel row.".into());
        }

        let view = self.view.as_ptr();
        let slot_bytes = self.slot_bytes;
        let header = unsafe { &*view.cast::<FrameInputHeader>() };
        let latest = header.latest_slot.load(Ordering::Acquire) as usize;
        let index = (latest + 1) % SLOT_COUNT;
        let slot_ptr = self.slot_ptr(index);
        let slot = unsafe { &*slot_ptr };
        let seq = slot.seq.fetch_add(1, Ordering::AcqRel);
        if seq & 1 != 0 {
            slot.seq.fetch_add(1, Ordering::Release);
            return Err("PushFPS slot was already marked as being written.".into());
        }

        let destination = unsafe { view.add(HEADER_BYTES + index * slot_bytes) };
        for row in 0..height as usize {
            unsafe {
                ptr::copy_nonoverlapping(
                    pixels.as_ptr().add(row * stride as usize),
                    destination.add(row * row_bytes as usize),
                    row_bytes as usize,
                );
            }
        }
        let frame_bytes = row_bytes as usize * height as usize;
        let slot_pixels = unsafe { std::slice::from_raw_parts_mut(destination, frame_bytes) };
        if let Err(error) = compose_in_slot(slot_pixels) {
            slot.seq.fetch_add(1, Ordering::Release);
            return Err(error);
        }
        let timestamp_100ns = timestamp_100ns.unwrap_or_else(qpc_100ns);
        self.sent = self.sent.wrapping_add(1);
        unsafe {
            ptr::addr_of_mut!((*slot_ptr).width).write_volatile(width);
            ptr::addr_of_mut!((*slot_ptr).height).write_volatile(height);
            ptr::addr_of_mut!((*slot_ptr).stride).write_volatile(row_bytes);
            ptr::addr_of_mut!((*slot_ptr).format).write_volatile(format);
            ptr::addr_of_mut!((*slot_ptr).flags).write_volatile(u32::from(discontinuity));
            ptr::addr_of_mut!((*slot_ptr).timestamp_100ns).write_volatile(timestamp_100ns);
            ptr::addr_of_mut!((*slot_ptr).frame_index).write_volatile(self.sent);
        }
        slot.seq.fetch_add(1, Ordering::Release);
        header.latest_slot.store(index as u32, Ordering::Release);
        header.frame_counter.fetch_add(1, Ordering::AcqRel);
        unsafe { SetEvent(self.ready) }
            .map_err(|error| format!("Could not signal PushFPS about the new frame: {error}"))?;
        Ok(self.sent)
    }

    #[cfg(test)]
    fn header(&self) -> &FrameInputHeader {
        unsafe { &*self.view.as_ptr().cast::<FrameInputHeader>() }
    }

    fn slot_ptr(&self, index: usize) -> *mut SlotDescriptor {
        unsafe {
            self.view
                .as_ptr()
                .add(
                    std::mem::offset_of!(FrameInputHeader, slots)
                        + index * std::mem::size_of::<SlotDescriptor>(),
                )
                .cast()
        }
    }
}

impl Drop for FrameInputSender {
    fn drop(&mut self) {
        unsafe {
            ptr::addr_of_mut!((*self.view.as_ptr().cast::<FrameInputHeader>()).magic)
                .write_volatile(0);
            compiler_fence(Ordering::Release);
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view.as_ptr().cast::<c_void>(),
            });
            let _ = CloseHandle(self.ready);
            let _ = CloseHandle(self.mapping);
        }
    }
}

/// Captures the selected WGC source, feeds the asynchronous translation pipeline's
/// newest caption into a CPU compositor, and sends completed RGBA frames to PushFPS.
pub fn start_stream(
    output: StreamOutput,
    session: CaptureSession,
    width: u32,
    height: u32,
    fps: u8,
    cancel: CancellationToken,
) -> Result<StreamTask, String> {
    let sender =
        FrameInputSender::open("linguaplay", width, height, u32::from(fps), 1, "LinguaPlay")?;
    let mut frames = session.frames.clone();
    let cancel_task = cancel.clone();
    let handle = tokio::task::spawn_blocking(move || {
        let _session = session;
        let mut sender = Some(sender);
        let mut compositor = FrameCompositor::new(width, height);
        let mut was_first = true;
        let mut last_frame_at = Instant::now();
        let mut previous_capture: Option<Instant> = None;
        while !cancel_task.is_cancelled() {
            match frames.has_changed() {
                Ok(true) => {
                    let sample = frames.borrow_and_update().clone();
                    let sample = match sample {
                        Some(Ok(sample)) => sample,
                        Some(Err(error)) => {
                            log::warn!("PushFPS capture stopped: {error}");
                            break;
                        }
                        None => continue,
                    };
                    if let Err(error) = output.push_sample(&sample) {
                        log::warn!("PushFPS capture preparation failed: {error}");
                        continue;
                    }
                    let packet = match output.latest_direct_packet() {
                        Ok(Some(packet)) => packet,
                        Ok(None) => continue,
                        Err(error) => {
                            log::warn!("PushFPS frame lookup failed: {error}");
                            continue;
                        }
                    };
                    let discontinuity = was_first
                        || last_frame_at.elapsed()
                            > Duration::from_millis(1000 / u64::from(fps) * 2 + 5);
                    if sender.is_none() {
                        sender = FrameInputSender::open(
                            "linguaplay",
                            width,
                            height,
                            u32::from(fps),
                            1,
                            "LinguaPlay",
                        )
                        .ok();
                        if sender.is_none() {
                            std::thread::sleep(Duration::from_millis(250));
                            continue;
                        }
                    }
                    let expected_interval = Duration::from_millis((1000 / u64::from(fps)).max(1));
                    let dropped = previous_capture.map_or(0, |previous| {
                        let gap = sample.captured.saturating_duration_since(previous);
                        if gap > expected_interval.mul_f32(1.5) {
                            (gap.as_secs_f64() / expected_interval.as_secs_f64())
                                .round()
                                .max(1.0) as u64
                                - 1
                        } else {
                            0
                        }
                    });
                    previous_capture = Some(sample.captured);
                    let transport_start = Instant::now();
                    let mut composite_ms = 0.0;
                    let mut composition_failed = false;
                    match sender
                        .as_mut()
                        .expect("PushFPS sender was reopened")
                        .send_with(
                            packet.pixels.as_slice(),
                            width,
                            height,
                            width * 4,
                            FORMAT_RGBA8,
                            None,
                            discontinuity,
                            |slot_pixels| {
                                let start = Instant::now();
                                let result = compositor.compose_into(slot_pixels, &packet);
                                composite_ms = start.elapsed().as_secs_f64() * 1000.0;
                                composition_failed = result.is_err();
                                result
                            },
                        ) {
                        Ok(_) => {
                            let transport_ms = (transport_start.elapsed().as_secs_f64() * 1000.0
                                - composite_ms)
                                .max(0.0);
                            was_first = false;
                            last_frame_at = Instant::now();
                            output.record_direct_output(
                                composite_ms,
                                transport_ms,
                                sample.captured.elapsed().as_secs_f64() * 1000.0,
                                dropped,
                            );
                        }
                        Err(error) => {
                            if composition_failed {
                                log::warn!("PushFPS frame composition failed: {error}");
                                continue;
                            }
                            log::warn!(
                                "PushFPS frame composition/send failed; reopening the shared-memory channel: {error}"
                            );
                            sender.take();
                            std::thread::sleep(Duration::from_millis(250));
                            sender = FrameInputSender::open(
                                "linguaplay",
                                width,
                                height,
                                u32::from(fps),
                                1,
                                "LinguaPlay",
                            )
                            .ok();
                        }
                    }
                }
                Ok(false) => std::thread::sleep(Duration::from_millis(1)),
                Err(_) => break,
            }
        }
    });
    Ok(StreamTask { cancel, handle })
}

fn validate_channel(channel: &str) -> Result<(), String> {
    if channel.is_empty()
        || channel.len() > 32
        || !channel
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(
            "PushFPS channel names must be 1–32 ASCII letters, numbers, '-' or '_'.".into(),
        );
    }
    Ok(())
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn truncate_utf8(value: &[u8], limit: usize) -> &[u8] {
    let mut end = value.len().min(limit);
    while std::str::from_utf8(&value[..end]).is_err() {
        end -= 1;
    }
    &value[..end]
}

fn qpc_100ns() -> i64 {
    unsafe {
        let mut now = 0i64;
        let mut frequency = 0i64;
        if QueryPerformanceCounter(&mut now).is_ok()
            && QueryPerformanceFrequency(&mut frequency).is_ok()
            && frequency > 0
        {
            ((now as i128 * 10_000_000) / frequency as i128) as i64
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "paced 1440p60 sender for a live PushFPS comparison"]
    fn send_1440p60_comparison_pattern() {
        const WIDTH: u32 = 2560;
        const HEIGHT: u32 = 1440;
        const FPS: u32 = 60;
        let channel = std::env::var("LP_FRAME_INPUT_CHANNEL").expect("set the test channel");
        let format = match std::env::var("LP_FRAME_INPUT_FORMAT").as_deref() {
            Ok("rgba") => FORMAT_RGBA8,
            _ => FORMAT_BGRA8,
        };
        let mut sender = FrameInputSender::open(&channel, WIDTH, HEIGHT, FPS, 1, "LinguaPlay test")
            .expect("open the Frame Input test channel");
        let mut frame = vec![0; (WIDTH * HEIGHT * 4) as usize];
        let start = Instant::now();
        for index in 1..=FPS * 30 {
            let bar = index * 8 % WIDTH;
            for (y, row) in frame.chunks_exact_mut(WIDTH as usize * 4).enumerate() {
                let shade = (y as u32 * 255 / HEIGHT) as u8;
                let pixel = if format == FORMAT_BGRA8 {
                    [shade, 40, 255 - shade, 255]
                } else {
                    [255 - shade, 40, shade, 255]
                };
                for target in row.chunks_exact_mut(4) {
                    target.copy_from_slice(&pixel);
                }
                row[(bar * 4) as usize..((bar + 24).min(WIDTH) * 4) as usize].fill(255);
            }
            sender.send(&frame, WIDTH, HEIGHT, WIDTH * 4, format, None, false)
                .expect("publish the test frame");
            let next = start + Duration::from_secs_f64(f64::from(index) / f64::from(FPS));
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    }

    #[test]
    fn wire_layout_matches_the_documented_v1_header() {
        assert_eq!(std::mem::size_of::<SlotDescriptor>(), 64);
        assert_eq!(std::mem::size_of::<FrameInputHeader>(), HEADER_BYTES);
        assert_eq!(std::mem::offset_of!(FrameInputHeader, slots), 3904);
    }

    #[test]
    fn channel_names_follow_the_protocol_limits() {
        assert!(validate_channel("linguaplay").is_ok());
        assert!(validate_channel("subtitles_2").is_ok());
        assert!(validate_channel("").is_err());
        assert!(validate_channel("bad channel").is_err());
        assert!(validate_channel(&"x".repeat(33)).is_err());
        assert!(validate_channel("á").is_err());
    }

    #[test]
    fn utf8_sender_name_is_truncated_at_a_character_boundary() {
        let text = "字幕翻訳字幕翻訳字幕翻訳字幕翻訳字幕翻訳";
        let truncated = truncate_utf8(text.as_bytes(), 63);
        assert!(std::str::from_utf8(truncated).is_ok());
        assert!(truncated.len() <= 63);
    }

    #[test]
    fn synthetic_frames_rotate_three_shared_slots_without_partial_writes() {
        let channel = format!("lp-test-{}", unsafe { GetCurrentProcessId() });
        let mut sender = FrameInputSender::open(&channel, 4, 3, 60, 1, "LinguaPlay test")
            .expect("shared memory sender opens");
        let frames = [
            vec![1u8; 4 * 3 * 4],
            vec![2u8; 4 * 3 * 4],
            vec![3u8; 4 * 3 * 4],
            vec![4u8; 4 * 3 * 4],
        ];
        for (index, frame) in frames.iter().enumerate() {
            let sent = if index == 3 {
                sender.send_with(frame, 4, 3, 16, FORMAT_BGRA8, None, false, |slot| {
                    slot[0] = 42;
                    Ok(())
                })
            } else {
                sender.send(frame, 4, 3, 16, FORMAT_BGRA8, None, index == 0)
            }
            .expect("synthetic BGRA frame is sent");
            assert_eq!(sent, index as u64 + 1);
        }

        let header = sender.header();
        assert_eq!(header.magic, MAGIC);
        assert_eq!(header.frame_counter.load(Ordering::Acquire), 4);
        assert_eq!(header.latest_slot.load(Ordering::Acquire), 1);
        let slot = unsafe { &*sender.slot_ptr(1) };
        assert_eq!(slot.seq.load(Ordering::Acquire) & 1, 0);
        assert_eq!(slot.width, 4);
        assert_eq!(slot.height, 3);
        assert_eq!(slot.stride, 16);
        assert_eq!(slot.format, FORMAT_BGRA8);
        assert_ne!(slot.timestamp_100ns, 0);
        let pixels = unsafe {
            std::slice::from_raw_parts(
                sender.view.as_ptr().add(HEADER_BYTES + sender.slot_bytes),
                sender.slot_bytes,
            )
        };
        assert_eq!(pixels[0], 42);
        assert!(pixels[1..].iter().all(|byte| *byte == 4));
        let unchanged_slot = sender.slot_ptr(2);
        assert!(
            sender
                .send_with(&frames[0], 4, 3, 16, FORMAT_BGRA8, None, false, |_| {
                    Err("synthetic composition failure".into())
                })
                .is_err()
        );
        assert_eq!(sender.header().latest_slot.load(Ordering::Acquire), 1);
        assert_eq!(sender.header().frame_counter.load(Ordering::Acquire), 4);
        assert_eq!(
            unsafe { &*unchanged_slot }.seq.load(Ordering::Acquire) & 1,
            0
        );
    }

    #[test]
    #[ignore = "release-mode 1440p shared-memory throughput benchmark"]
    fn benchmark_synthetic_1440p60_sender() {
        use std::{hint::black_box, time::Instant};
        let channel = format!("lp-bench-{}", unsafe { GetCurrentProcessId() });
        let mut sender = FrameInputSender::open(&channel, 2560, 1440, 60, 1, "LinguaPlay bench")
            .expect("1440p shared-memory sender opens");
        let frame = vec![black_box(127u8); 2560 * 1440 * 4];
        let mut samples = Vec::with_capacity(180);
        for index in 0..180 {
            let start = Instant::now();
            sender
                .send(&frame, 2560, 1440, 2560 * 4, FORMAT_RGBA8, None, index == 0)
                .expect("1440p synthetic frame sends");
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(f64::total_cmp);
        let average = samples.iter().sum::<f64>() / samples.len() as f64;
        let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
        println!(
            "Synthetic PushFPS 1440p frame copy: average {average:.2} ms, p95 {p95:.2} ms, capacity {:.1} FPS, target 16.67 ms/frame",
            1000.0 / average
        );
    }

    #[test]
    #[ignore = "release-mode synthetic capture preparation, blur, caption composition and shared-memory benchmark"]
    fn benchmark_synthetic_1440p60_composed_video_path() {
        use crate::{
            config::{Overlay, Region},
            display::{VisualData, effects::Cover, geometry::Anchor},
            native::capture::Sample,
            overlay::{Caption, OverlayFrame},
            stream::{StreamOutput, StreamSettings},
        };
        use image::RgbImage;
        use std::{hint::black_box, sync::Arc, time::SystemTime};

        let (width, height) = (2560u32, 1440u32);
        let channel = format!("lp-full-bench-{}", unsafe { GetCurrentProcessId() });
        let mut sender = FrameInputSender::open(&channel, width, height, 60, 1, "LinguaPlay bench")
            .expect("1440p shared-memory sender opens");
        let mut compositor = FrameCompositor::new(width, height);
        let output = StreamOutput::default();
        let settings = StreamSettings {
            width,
            height,
            fps: 60,
            delay_ms: 0,
            removal: "blur".into(),
            ..StreamSettings::default()
        };
        output.begin_direct(settings).expect("direct output begins");
        let line = Region {
            x: 0.25,
            y: 0.79,
            width: 0.5,
            height: 0.055,
        };
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        output.push_caption(
            OverlayFrame {
                revision: 1,
                caption: Some(Caption {
                    captured_at: now,
                    source: "synthetic dialogue".into(),
                    text: "Ez egy tesztfelirat a képkocka teljes útvonalának mérésére.".into(),
                    style: Overlay::default(),
                    region: line,
                    visual: Some(VisualData {
                        anchor: Some(Anchor {
                            bounds: line,
                            lines: vec![line],
                            speaker: None,
                            alignment: "center",
                            vertical: "bottom",
                        }),
                        patch: None,
                        covers: vec![Cover {
                            rect: line,
                            colors: [[0, 0, 0]; 4],
                        }],
                        protected: Vec::new(),
                        detected: None,
                        viewport_pixels: width as f64,
                        safe_area: None,
                        effective_mode: None,
                    }),
                    cue_id: 1,
                    display_until: 0,
                }),
            },
            now,
        );

        let pixels = Arc::new(vec![black_box(127u8); width as usize * height as usize * 4]);
        let mut elapsed = Vec::with_capacity(90);
        let mut capture_convert = Vec::with_capacity(90);
        let mut output_prepare = Vec::with_capacity(90);
        let mut compose_times = Vec::with_capacity(90);
        let mut transfer_times = Vec::with_capacity(90);
        for index in 0..110 {
            let frame_start = Instant::now();
            let convert_start = Instant::now();
            let rgb = pixels
                .chunks_exact(4)
                .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
                .collect::<Vec<_>>();
            let image =
                RgbImage::from_raw(width, height, rgb).expect("synthetic capture converts to RGB");
            let capture_ms = convert_start.elapsed().as_secs_f64() * 1000.0;
            let sample = Sample {
                area: Region {
                    x: 0.0,
                    y: 0.0,
                    width: 1.0,
                    height: 1.0,
                },
                image,
                rgba: pixels.clone(),
                copy_ms: capture_ms,
                capture_fps: 60.0,
                captured: Instant::now(),
                source_size: (width, height),
            };
            let prep_start = Instant::now();
            output
                .push_sample(&sample)
                .expect("synthetic frame enters the output pipeline");
            let packet = output
                .latest_direct_packet()
                .expect("direct frame packet")
                .expect("frame available");
            let prep_ms = prep_start.elapsed().as_secs_f64() * 1000.0;
            let send_start = Instant::now();
            let mut compose_ms = 0.0;
            sender
                .send_with(
                    packet.pixels.as_slice(),
                    width,
                    height,
                    width * 4,
                    FORMAT_RGBA8,
                    None,
                    index == 0,
                    |slot_pixels| {
                        let start = Instant::now();
                        let result = compositor.compose_into(slot_pixels, &packet);
                        compose_ms = start.elapsed().as_secs_f64() * 1000.0;
                        result
                    },
                )
                .expect("composited synthetic frame sends");
            let transfer_ms = (send_start.elapsed().as_secs_f64() * 1000.0 - compose_ms).max(0.0);
            if index >= 20 {
                elapsed.push(frame_start.elapsed().as_secs_f64() * 1000.0);
                capture_convert.push(capture_ms);
                output_prepare.push(prep_ms);
                compose_times.push(compose_ms);
                transfer_times.push(transfer_ms);
            }
        }
        output.stop();
        fn mean(values: &[f64]) -> f64 {
            values.iter().sum::<f64>() / values.len() as f64
        }
        elapsed.sort_by(f64::total_cmp);
        let p95 = elapsed[(elapsed.len() * 95 / 100).min(elapsed.len() - 1)];
        let average = mean(&elapsed);
        println!(
            "Synthetic 1440p60 composed path: avg {:.2} ms, p95 {:.2} ms, capacity {:.1} FPS; RGBA→RGB {:.2} ms, output prep {:.2} ms, blur+caption {:.2} ms, shared-memory send {:.2} ms (capture readback/OCR/LLM/PushFPS excluded)",
            average,
            p95,
            1000.0 / average,
            mean(&capture_convert),
            mean(&output_prepare),
            mean(&compose_times),
            mean(&transfer_times)
        );
    }
}
