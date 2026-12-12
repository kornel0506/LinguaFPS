//! Windows Media Foundation video-input support for USB/PCIe capture cards and cameras.

use super::capture::{PatchRequest, PatchSample, Sample, SampleUpdate};
use crate::config::Region;
use image::RgbImage;
use std::{
    ffi::c_void,
    ptr, slice,
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    },
    core::PWSTR,
};

pub struct CardTarget {
    pub id: String,
    pub name: String,
}

pub fn targets() -> Result<Vec<CardTarget>, String> {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    com.ok()
        .map_err(|error| format!("Media Foundation COM initialization failed: {error}"))?;
    let result = enumerate();
    unsafe { CoUninitialize() };
    result
}

fn enumerate() -> Result<Vec<CardTarget>, String> {
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
        .map_err(|error| format!("Media Foundation could not start: {error}"))?;
    let result = (|| unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1).map_err(|error| error.to_string())?;
        let attributes = attributes.ok_or("Media Foundation returned no device attributes.")?;
        attributes
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .map_err(|error| error.to_string())?;
        let mut devices: *mut Option<IMFActivate> = ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attributes, &mut devices, &mut count)
            .map_err(|error| error.to_string())?;
        let mut result = Vec::new();
        for index in 0..count as usize {
            let Some(activate) = (*devices.add(index)).as_ref() else {
                continue;
            };
            let name = allocated_string(activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                .unwrap_or_else(|| format!("Video input {}", index + 1));
            if let Some(id) = allocated_string(
                activate,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            ) {
                result.push(CardTarget { id, name });
            }
        }
        if !devices.is_null() {
            CoTaskMemFree(Some(devices.cast::<c_void>()));
        }
        Ok(result)
    })();
    let _ = unsafe { MFShutdown() };
    result
}

unsafe fn allocated_string(
    attributes: &IMFAttributes,
    key: &windows::core::GUID,
) -> Option<String> {
    let mut value = PWSTR::null();
    let mut length = 0u32;
    unsafe {
        attributes
            .GetAllocatedString(key, &mut value, &mut length)
            .ok()?;
    }
    if value.is_null() {
        return None;
    }
    let result =
        String::from_utf16_lossy(unsafe { slice::from_raw_parts(value.0, length as usize) })
            .trim_matches('\0')
            .to_owned();
    unsafe {
        CoTaskMemFree(Some(value.0.cast::<c_void>()));
    }
    (!result.is_empty()).then_some(result)
}

pub fn spawn(
    id: String,
    region: Region,
    interval: Duration,
    frames: watch::Sender<SampleUpdate>,
    patch_requests: watch::Receiver<Option<PatchRequest>>,
    patches: watch::Sender<Option<Arc<PatchSample>>>,
    quick_search: watch::Receiver<bool>,
    cancel: CancellationToken,
) -> Result<(JoinHandle<()>, mpsc::Receiver<Result<(), String>>), String> {
    let (ready_tx, ready_rx) = mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("linguaplay-capture-card".into())
        .spawn(move || {
            run_capture(
                id,
                region,
                interval,
                frames,
                patch_requests,
                patches,
                quick_search,
                cancel,
                ready_tx,
            )
        })
        .map_err(|error| error.to_string())?;
    Ok((handle, ready_rx))
}

fn run_capture(
    id: String,
    region: Region,
    interval: Duration,
    frames: watch::Sender<SampleUpdate>,
    patch_requests: watch::Receiver<Option<PatchRequest>>,
    patches: watch::Sender<Option<Arc<PatchSample>>>,
    quick_search: watch::Receiver<bool>,
    cancel: CancellationToken,
    ready: mpsc::Sender<Result<(), String>>,
) {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if let Err(error) = com.ok() {
        let _ = ready.send(Err(format!(
            "Media Foundation COM initialization failed: {error}"
        )));
        return;
    }
    let startup = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
    if let Err(error) = startup {
        let _ = ready.send(Err(format!("Media Foundation could not start: {error}")));
        unsafe { CoUninitialize() };
        return;
    }
    let opened = unsafe { open_reader(&id) };
    let (source, reader, width, height, stride) = match opened {
        Ok(value) => value,
        Err(error) => {
            let _ = ready.send(Err(error));
            let _ = unsafe { MFShutdown() };
            unsafe { CoUninitialize() };
            return;
        }
    };
    let _ = ready.send(Ok(()));
    let mut last_capture = Instant::now() - Duration::from_secs(2);
    let mut last_patch = Instant::now() - Duration::from_secs(2);
    let mut fps_window = Instant::now();
    let mut fps_frames = 0u32;
    let mut capture_fps = 0.0;
    let mut scratch = vec![0u8; width as usize * height as usize * 4];
    let video_stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

    while !cancel.is_cancelled() {
        let mut sample = None;
        let mut _timestamp = 0i64;
        if let Err(error) = unsafe {
            reader.ReadSample(
                video_stream,
                0,
                None,
                None,
                Some(&mut _timestamp),
                Some(&mut sample),
            )
        } {
            frames.send_replace(Some(Err(format!(
                "Capture card stopped delivering frames: {error}"
            ))));
            break;
        }
        let Some(sample) = sample else { continue };
        let mut target_interval = interval;
        if *quick_search.borrow() {
            target_interval = target_interval.min(Duration::from_millis(16));
        }
        if last_capture.elapsed() < target_interval {
            continue;
        }
        let captured = Instant::now();
        let copy_start = Instant::now();
        let buffer = match unsafe { sample.ConvertToContiguousBuffer() } {
            Ok(buffer) => buffer,
            Err(error) => {
                frames.send_replace(Some(Err(format!(
                    "Capture card frame buffer failed: {error}"
                ))));
                break;
            }
        };
        let mut data = ptr::null_mut();
        let mut current_len = 0u32;
        if let Err(error) = unsafe { buffer.Lock(&mut data, None, Some(&mut current_len)) } {
            frames.send_replace(Some(Err(format!(
                "Capture card frame could not be read: {error}"
            ))));
            break;
        }
        let minimum = stride.unsigned_abs() as usize * height as usize;
        if data.is_null() || (current_len as usize) < minimum {
            let _ = unsafe { buffer.Unlock() };
            frames.send_replace(Some(Err(
                "Capture card returned an incomplete RGB32 frame.".into(),
            )));
            break;
        }
        let source_bytes = unsafe { slice::from_raw_parts(data, current_len as usize) };
        for y in 0..height as usize {
            let source_y = if stride < 0 {
                height as usize - 1 - y
            } else {
                y
            };
            let src = source_y * stride.unsigned_abs() as usize;
            let dst = y * width as usize * 4;
            for x in 0..width as usize {
                let i = src + x * 4;
                let j = dst + x * 4;
                // MF RGB32 uses B,G,R,X byte order on Windows; the shared sender uses RGBA.
                scratch[j..j + 4].copy_from_slice(&[
                    source_bytes[i + 2],
                    source_bytes[i + 1],
                    source_bytes[i],
                    255,
                ]);
            }
        }
        let _ = unsafe { buffer.Unlock() };
        let copy_ms = copy_start.elapsed().as_secs_f64() * 1000.0;
        fps_frames += 1;
        if fps_window.elapsed() >= Duration::from_secs(1) {
            capture_fps = fps_frames as f64 / fps_window.elapsed().as_secs_f64();
            fps_frames = 0;
            fps_window = Instant::now();
        }
        let frame_sample = match make_sample(
            &scratch,
            width,
            height,
            region,
            captured,
            copy_ms,
            capture_fps,
        ) {
            Ok(sample) => sample,
            Err(error) => {
                frames.send_replace(Some(Err(error)));
                break;
            }
        };
        frames.send_replace(Some(Ok(Arc::new(frame_sample))));
        last_capture = captured;

        if let Some(request) = *patch_requests.borrow()
            && request.source_size == (width, height)
            && (request.interval.is_zero() || last_patch.elapsed() >= request.interval)
        {
            if let Ok(frame) = make_sample(
                &scratch,
                width,
                height,
                request.area,
                captured,
                copy_ms,
                capture_fps,
            ) {
                patches.send_replace(Some(Arc::new(PatchSample { request, frame })));
                last_patch = captured;
            }
        }
    }
    let _ = unsafe { reader.Flush(video_stream) };
    let _ = unsafe { source.Shutdown() };
    let _ = unsafe { MFShutdown() };
    unsafe { CoUninitialize() };
}

unsafe fn open_reader(
    id: &str,
) -> Result<(IMFMediaSource, IMFSourceReader, u32, u32, i32), String> {
    let mut attributes = None;
    unsafe { MFCreateAttributes(&mut attributes, 1) }.map_err(|error| error.to_string())?;
    let attributes = attributes.ok_or("Media Foundation returned no capture-device attributes.")?;
    unsafe {
        attributes.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )
    }
    .map_err(|error| error.to_string())?;
    let mut devices: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count = 0u32;
    unsafe { MFEnumDeviceSources(&attributes, &mut devices, &mut count) }
        .map_err(|error| error.to_string())?;
    let mut selected = None;
    for index in 0..count as usize {
        let Some(activate) = (unsafe { (*devices.add(index)).as_ref() }) else {
            continue;
        };
        if unsafe {
            allocated_string(
                activate,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            )
        }
        .as_deref()
            == Some(id)
        {
            selected = Some(
                unsafe { activate.ActivateObject::<IMFMediaSource>() }
                    .map_err(|error| error.to_string())?,
            );
            break;
        }
    }
    if !devices.is_null() {
        unsafe {
            CoTaskMemFree(Some(devices.cast::<c_void>()));
        }
    }
    let source = selected.ok_or("The selected capture card is no longer available.")?;
    let mut reader_attributes = None;
    unsafe { MFCreateAttributes(&mut reader_attributes, 1) }.map_err(|error| error.to_string())?;
    let reader_attributes =
        reader_attributes.ok_or("Media Foundation returned no reader attributes.")?;
    unsafe { reader_attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }
        .map_err(|error| error.to_string())?;
    let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source, &reader_attributes) }
        .map_err(|error| format!("Could not open capture card video reader: {error}"))?;
    let media_type = unsafe { MFCreateMediaType() }.map_err(|error| error.to_string())?;
    unsafe { media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video) }
        .map_err(|error| error.to_string())?;
    unsafe { media_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32) }
        .map_err(|error| error.to_string())?;
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    unsafe { reader.SetCurrentMediaType(stream, None, &media_type) }
        .map_err(|error| format!("Capture card did not accept RGB32 output: {error}"))?;
    let actual =
        unsafe { reader.GetCurrentMediaType(stream) }.map_err(|error| error.to_string())?;
    let size = unsafe { actual.GetUINT64(&MF_MT_FRAME_SIZE) }
        .map_err(|error| format!("Capture card did not report its frame size: {error}"))?;
    let width = (size >> 32) as u32;
    let height = size as u32;
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err("Capture card dimensions must be between 1 and 8192 pixels.".into());
    }
    let stride = unsafe { actual.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.unwrap_or(width * 4) as i32;
    Ok((
        source,
        reader,
        width,
        height,
        if stride == 0 {
            (width * 4) as i32
        } else {
            stride
        },
    ))
}

fn make_sample(
    rgba: &[u8],
    width: u32,
    height: u32,
    region: Region,
    captured: Instant,
    copy_ms: f64,
    capture_fps: f64,
) -> Result<Sample, String> {
    if !region.valid() {
        return Err("Capture region is outside the capture-card frame.".into());
    }
    let (left, top, right, bottom) = region.pixels(width, height);
    let area = Region {
        x: left as f64 / width as f64,
        y: top as f64 / height as f64,
        width: (right - left) as f64 / width as f64,
        height: (bottom - top) as f64 / height as f64,
    };
    let crop_width = right - left;
    let crop_height = bottom - top;
    let mut pixels = Vec::with_capacity(crop_width as usize * crop_height as usize * 4);
    let mut rgb = Vec::with_capacity(crop_width as usize * crop_height as usize * 3);
    for y in top..bottom {
        for x in left..right {
            let index = (y as usize * width as usize + x as usize) * 4;
            pixels.extend_from_slice(&rgba[index..index + 4]);
            rgb.extend_from_slice(&rgba[index..index + 3]);
        }
    }
    let image = RgbImage::from_raw(crop_width, crop_height, rgb)
        .ok_or("Capture card crop has invalid RGB dimensions.")?;
    Ok(Sample {
        area,
        image,
        rgba: Arc::new(pixels),
        copy_ms,
        capture_fps,
        captured,
        source_size: (width, height),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_capture_card_crop_preserves_rgba_order_and_source_coordinates() {
        let mut pixels = vec![0u8; 4 * 3 * 4];
        for y in 0..3usize {
            for x in 0..4usize {
                let i = (y * 4 + x) * 4;
                pixels[i..i + 4].copy_from_slice(&[x as u8, y as u8, 200, 255]);
            }
        }
        let sample = make_sample(
            &pixels,
            4,
            3,
            Region {
                x: 0.25,
                y: 1.0 / 3.0,
                width: 0.5,
                height: 2.0 / 3.0,
            },
            Instant::now(),
            1.0,
            60.0,
        )
        .unwrap();
        assert_eq!(sample.image.dimensions(), (2, 2));
        assert_eq!(sample.rgba[0..4], [1, 1, 200, 255]);
        assert_eq!(
            sample.area,
            Region {
                x: 0.25,
                y: 1.0 / 3.0,
                width: 0.5,
                height: 2.0 / 3.0
            }
        );
    }
}
