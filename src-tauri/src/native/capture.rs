use crate::config::{Region, Source};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{RgbImage, codecs::jpeg::JpegEncoder, imageops};
use serde::Serialize;
use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;
use windows::Graphics::Capture::GraphicsCaptureSession;
use windows::Win32::{
    Foundation::{CloseHandle, HWND, RECT},
    Graphics::{
        Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Gdi::{
            GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
    },
    System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::{
        GA_ROOTOWNER, GetAncestor, GetForegroundWindow, GetShellWindow, GetSystemMetrics, IsIconic,
        IsWindow, IsWindowVisible, SM_CXSCREEN, SM_CYSCREEN,
    },
};
use windows_capture::{
    capture::{CaptureControl, Context, GraphicsCaptureApiHandler},
    d3d11::StagingTexture,
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    monitor::Monitor,
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    },
    window::Window,
};

#[derive(Serialize)]
pub struct Target {
    pub source: Source,
    pub name: String,
    pub executable: String,
}

fn executable(pid: u32) -> Option<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut path = [0u16; 32768];
    let mut len = path.len() as u32;
    let result = unsafe {
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result
    };
    result
        .ok()
        .map(|_| String::from_utf16_lossy(&path[..len as usize]))
}

pub fn targets() -> Result<Vec<Target>, String> {
    let mut targets = Vec::new();
    for monitor in Monitor::enumerate().map_err(|e| e.to_string())? {
        let Ok(id) = monitor.device_name() else {
            continue;
        };
        let index = monitor.index().unwrap_or(targets.len() + 1);
        let name = monitor.name().unwrap_or_else(|_| id.clone());
        targets.push(Target {
            source: Source::Monitor(id),
            name: format!("Display {index} · {name}"),
            executable: String::new(),
        });
    }
    for window in Window::enumerate().map_err(|e| e.to_string())? {
        let Ok(pid) = window.process_id() else {
            continue;
        };
        let Ok(name) = window.title() else {
            continue;
        };
        if name.trim().is_empty()
            || (pid == std::process::id() && name != "LinguaPlay Subtitle Test")
        {
            continue;
        }
        let id = format!("{pid}:{}", window.as_raw_hwnd() as usize);
        targets.push(Target {
            source: Source::Window(id),
            name,
            executable: executable(pid).unwrap_or_default(),
        });
    }
    match super::capture_card::targets() {
        Ok(cards) => targets.extend(cards.into_iter().map(|card| Target {
            source: Source::CaptureCard(card.id),
            name: format!("Capture card · {}", card.name),
            executable: String::new(),
        })),
        Err(error) => log::debug!("Media Foundation capture-card enumeration failed: {error}"),
    }
    Ok(targets)
}

fn window_for(id: &str) -> Result<Window, String> {
    let (pid, handle) = id.split_once(':').ok_or("Invalid window selection.")?;
    let raw = handle
        .parse::<usize>()
        .map_err(|_| "Invalid window handle.")?;
    let window = Window::from_raw_hwnd(raw as *mut c_void);
    if !unsafe { IsWindow(Some(HWND(raw as *mut c_void))) }.as_bool()
        || window.process_id().ok() != pid.parse::<u32>().ok()
    {
        return Err("The selected window has closed. Select a running game or display.".into());
    }
    Ok(window)
}
fn monitor_for(id: &str) -> Result<Monitor, String> {
    Monitor::enumerate()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|m| m.device_name().is_ok_and(|name| name == id))
        .ok_or_else(|| "The selected display was disconnected.".into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
pub enum Placement {
    Visible(Bounds),
    Hidden,
}

fn is_foreground_target(hwnd: HWND) -> bool {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground == hwnd {
        return true;
    }
    let owner = unsafe { GetAncestor(foreground, GA_ROOTOWNER) };
    !owner.is_invalid() && owner == unsafe { GetAncestor(hwnd, GA_ROOTOWNER) }
}

pub fn placement(source: &Source, require_foreground: bool) -> Result<Placement, String> {
    let rect = match source {
        Source::Window(id) => {
            let window = window_for(id)?;
            let hwnd = HWND(window.as_raw_hwnd());
            if unsafe {
                IsIconic(hwnd).as_bool()
                    || !IsWindowVisible(hwnd).as_bool()
                    || (require_foreground && !is_foreground_target(hwnd))
            } {
                return Ok(Placement::Hidden);
            }
            let mut rect = RECT::default();
            if unsafe {
                DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_EXTENDED_FRAME_BOUNDS,
                    (&mut rect as *mut RECT).cast(),
                    std::mem::size_of::<RECT>() as u32,
                )
            }
            .is_err()
            {
                rect = window.rect().map_err(|e| e.to_string())?;
            }
            rect
        }
        Source::Monitor(id) => {
            let monitor = monitor_for(id)?;
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !unsafe { GetMonitorInfoW(HMONITOR(monitor.as_raw_hmonitor()), &mut info) }.as_bool()
            {
                return Err("Could not read display geometry.".into());
            }
            info.rcMonitor
        }
        Source::CaptureCard(_) => RECT {
            left: 0,
            top: 0,
            right: unsafe { GetSystemMetrics(SM_CXSCREEN) },
            bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) },
        },
    };
    let bounds = Bounds {
        x: rect.left,
        y: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
    };
    if bounds.width <= 0 || bounds.height <= 0 {
        return Ok(Placement::Hidden);
    }
    Ok(Placement::Visible(bounds))
}

// Monitor capture follows the chosen foreground window for this session. Ignore
// the desktop and LinguaPlay controls to avoid translating unrelated text.
#[derive(Clone, Copy)]
pub struct MonitorFocus {
    pub hwnd: usize,
    pub visible: Region,
}

pub fn monitor_focus(source: &Source, region: Region) -> Result<Option<MonitorFocus>, String> {
    let Source::Monitor(_) = source else {
        return Ok(None);
    };
    let foreground = unsafe { GetForegroundWindow() };
    let owner = unsafe { GetAncestor(foreground, GA_ROOTOWNER) };
    let hwnd = if owner.is_invalid() {
        foreground
    } else {
        owner
    };
    if hwnd.is_invalid()
        || hwnd == unsafe { GetShellWindow() }
        || unsafe { IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() }
    {
        return Ok(None);
    }
    let window = Window::from_raw_hwnd(hwnd.0);
    if window.process_id().ok() == Some(std::process::id())
        && window.title().as_deref().ok() != Some("LinguaPlay Subtitle Test")
    {
        return Ok(None);
    }
    let Ok(rect) = window.rect() else {
        return Ok(None);
    };
    let Placement::Visible(monitor) = placement(source, false)? else {
        return Ok(None);
    };
    let (x, y, r, b) = region.pixels(monitor.width as u32, monitor.height as u32);
    let (x, y, r, b) = (
        monitor.x + x as i32,
        monitor.y + y as i32,
        monitor.x + r as i32,
        monitor.y + b as i32,
    );
    let width = (r.min(rect.right) - x.max(rect.left)).max(0);
    let height = (b.min(rect.bottom) - y.max(rect.top)).max(0);
    let covered = i64::from(width) * i64::from(height);
    let area = i64::from(r - x) * i64::from(b - y);
    let visible = Region {
        x: f64::from(rect.left - monitor.x) / f64::from(monitor.width),
        y: f64::from(rect.top - monitor.y) / f64::from(monitor.height),
        width: f64::from(rect.right - rect.left) / f64::from(monitor.width),
        height: f64::from(rect.bottom - rect.top) / f64::from(monitor.height),
    };
    Ok(
        (covered > 0 && covered * 5 >= area).then_some(MonitorFocus {
            hwnd: hwnd.0 as usize,
            visible,
        }),
    )
}

pub fn floating_placement(source: &Source, follow_window: bool) -> Result<Placement, String> {
    let placement = placement(source, true)?;
    if follow_window || matches!(placement, Placement::Hidden) {
        return Ok(placement);
    }
    let Source::Window(id) = source else {
        return Ok(placement);
    };
    let window = window_for(id)?;
    let monitor =
        unsafe { MonitorFromWindow(HWND(window.as_raw_hwnd()), MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return Ok(placement);
    }
    let rect = info.rcMonitor;
    Ok(Placement::Visible(Bounds {
        x: rect.left,
        y: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
    }))
}

pub struct Sample {
    pub area: Region,
    pub image: RgbImage,
    /// Contiguous WGC RGBA pixels retained for the direct video path.
    pub rgba: Arc<Vec<u8>>,
    pub copy_ms: f64,
    pub capture_fps: f64,
    pub captured: Instant,
    pub source_size: (u32, u32),
}

impl Sample {
    /// Dimensions of the cropped pixel buffer. Direct video output can omit the
    /// RGB OCR image and keep only RGBA, deriving its dimensions from the crop.
    pub fn dimensions(&self) -> (u32, u32) {
        let dimensions = self.image.dimensions();
        if dimensions.0 > 0 && dimensions.1 > 0 {
            dimensions
        } else {
            (
                (self.area.width * f64::from(self.source_size.0)).round().max(1.0) as u32,
                (self.area.height * f64::from(self.source_size.1)).round().max(1.0) as u32,
            )
        }
    }
}
type CaptureError = Box<dyn std::error::Error + Send + Sync>;
pub type SampleUpdate = Option<Result<Arc<Sample>, String>>;

#[derive(Clone, Copy, PartialEq)]
pub struct PatchRequest {
    pub area: Region,
    pub source_size: (u32, u32),
    pub interval: Duration,
    pub revision: u64,
}

pub struct PatchSample {
    pub request: PatchRequest,
    pub frame: Sample,
}

#[derive(Clone)]
pub struct CaptureFeed {
    pub frames: watch::Receiver<SampleUpdate>,
    pub patches: watch::Receiver<Option<Arc<PatchSample>>>,
    patch_request: watch::Sender<Option<PatchRequest>>,
    quick_search: watch::Sender<bool>,
    border_retained: Arc<AtomicBool>,
}

impl CaptureFeed {
    pub fn request_patch(&self, request: Option<PatchRequest>) {
        self.patch_request.send_if_modified(|current| {
            if *current == request {
                return false;
            }
            *current = request;
            true
        });
    }

    pub fn search_quickly(&self, enabled: bool) {
        self.quick_search.send_if_modified(|current| {
            if *current == enabled {
                return false;
            }
            *current = enabled;
            true
        });
    }

    pub fn border_retained(&self) -> bool {
        self.border_retained.load(Ordering::Relaxed)
    }
}

pub struct CaptureFlags {
    region: Region,
    interval: Duration,
    direct_rate: bool,
    make_rgb_image: bool,
    output: watch::Sender<SampleUpdate>,
    patch_request: watch::Receiver<Option<PatchRequest>>,
    patches: watch::Sender<Option<Arc<PatchSample>>>,
    quick_search: watch::Receiver<bool>,
    native_session: Option<oneshot::Sender<GraphicsCaptureSession>>,
}

pub struct Capture {
    flags: CaptureFlags,
    last: Option<Instant>,
    next_output: Option<Instant>,
    next_patch: Option<(u64, Duration, Instant)>,
    scratch: Vec<u8>,
    main_staging: Option<StagingTexture>,
    patch_staging: Option<StagingTexture>,
    capture_window: Option<Instant>,
    capture_window_frames: u32,
    capture_fps: f64,
}
impl GraphicsCaptureApiHandler for Capture {
    type Flags = CaptureFlags;
    type Error = CaptureError;
    fn new(context: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            flags: context.flags,
            last: None,
            next_output: None,
            next_patch: None,
            scratch: Vec::new(),
            main_staging: None,
            patch_staging: None,
            capture_window: Some(Instant::now()),
            capture_window_frames: 0,
            capture_fps: 0.0,
        })
    }

    fn on_started(&mut self, session: &GraphicsCaptureSession) {
        if self.flags.direct_rate {
            // WGC's default minimum can suppress updates near a display's
            // refresh boundary. The capture callback still caps the output.
            let interval = (self.flags.interval / 2)
                .saturating_sub(Duration::from_millis(1))
                .max(Duration::from_millis(1));
            let _ = session.SetMinUpdateInterval(interval.into());
        }
        if let Some(sender) = self.flags.native_session.take() {
            let _ = sender.send(session.clone());
        }
    }
    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let captured = Instant::now();
        let size = (frame.width(), frame.height());
        if size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        self.capture_window_frames += 1;
        if self
            .capture_window
            .is_some_and(|window| window.elapsed() >= Duration::from_secs(1))
        {
            let elapsed = self
                .capture_window
                .map_or(1.0, |window| window.elapsed().as_secs_f64());
            self.capture_fps = self.capture_window_frames as f64 / elapsed;
            self.capture_window_frames = 0;
            self.capture_window = Some(Instant::now());
        }
        let request = *self.flags.patch_request.borrow();
        if let Some(request) = request.filter(|request| request.source_size == size) {
            let next = self
                .next_patch
                .filter(|(revision, interval, _)| {
                    *revision == request.revision && *interval == request.interval
                })
                .map_or(captured, |(_, _, next)| next);
            // A zero interval follows Windows frame notifications with no artificial cap.
            if request.interval.is_zero() || captured + Duration::from_millis(1) >= next {
                self.next_patch = Some((
                    request.revision,
                    request.interval,
                    (next + request.interval).max(captured),
                ));
                if let Ok(mut sample) = copy_region(
                    frame,
                    request.area,
                    captured,
                    &mut self.scratch,
                    &mut self.patch_staging,
                    self.flags.make_rgb_image,
                ) {
                    sample.capture_fps = self.capture_fps;
                    self.flags.patches.send_replace(Some(Arc::new(PatchSample {
                        request,
                        frame: sample,
                    })));
                }
            }
        } else {
            self.next_patch = None;
        }
        let interval = if *self.flags.quick_search.borrow() {
            if self.flags.interval <= Duration::from_millis(80) {
                Duration::from_millis(16)
            } else {
                Duration::from_millis(32)
            }
        } else {
            self.flags.interval
        };
        let due = if self.flags.direct_rate {
            let interval = self.flags.interval;
            let next = self.next_output.unwrap_or(captured);
            if captured + interval / 4 >= next {
                self.next_output = Some((next + interval).max(captured + interval / 2));
                true
            } else {
                false
            }
        } else {
            self.last.is_none_or(|last| captured.duration_since(last) >= interval)
        };
        if due {
            self.last = Some(captured);
            let mut sample = copy_region(
                frame,
                self.flags.region,
                captured,
                &mut self.scratch,
                &mut self.main_staging,
                self.flags.make_rgb_image,
            )?;
            sample.capture_fps = self.capture_fps;
            self.flags.output.send_replace(Some(Ok(Arc::new(sample))));
        }
        Ok(())
    }
    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.flags
            .output
            .send_replace(Some(Err("The capture target closed.".into())));
        Ok(())
    }
}

fn copy_region(
    frame: &mut Frame,
    region: Region,
    captured: Instant,
    scratch: &mut Vec<u8>,
    staging: &mut Option<StagingTexture>,
    make_rgb_image: bool,
) -> Result<Sample, CaptureError> {
    let start = Instant::now();
    let (fw, fh) = (frame.width(), frame.height());
    let (left, top, right, bottom) = region.pixels(fw, fh);
    let area = Region {
        x: left as f64 / fw as f64,
        y: top as f64 / fh as f64,
        width: (right - left) as f64 / fw as f64,
        height: (bottom - top) as f64 / fh as f64,
    };
    let crop_width = right - left;
    let crop_height = bottom - top;
    let format = frame.desc().Format;
    let reusable = staging.as_ref().is_some_and(|texture| {
        let desc = texture.desc();
        desc.Width >= crop_width && desc.Height >= crop_height && desc.Format == format
    });
    if !reusable {
        *staging = Some(StagingTexture::new(
            frame.device(),
            crop_width,
            crop_height,
            format,
        )?);
    }
    let buffer = frame.buffer_crop_with(
        staging
            .as_mut()
            .expect("capture staging texture was initialized"),
        left,
        top,
        right,
        bottom,
    )?;
    let rgba = Arc::new(buffer.as_nopadding_buffer(scratch).to_vec());
    let image = if make_rgb_image {
        let rgb = rgba
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
            .collect();
        RgbImage::from_raw(right - left, bottom - top, rgb)
            .ok_or("Invalid captured frame buffer.")?
    } else {
        RgbImage::new(0, 0)
    };
    Ok(Sample {
        area,
        image,
        rgba,
        copy_ms: start.elapsed().as_secs_f64() * 1000.0,
        capture_fps: 0.0,
        captured,
        source_size: (fw, fh),
    })
}

pub struct CaptureSession {
    control: Option<CaptureControl<Capture, CaptureError>>,
    pub frames: watch::Receiver<SampleUpdate>,
    pub patches: watch::Receiver<Option<Arc<PatchSample>>>,
    patch_request: watch::Sender<Option<PatchRequest>>,
    quick_search: watch::Sender<bool>,
    native_session: Option<GraphicsCaptureSession>,
    border_cancel: CancellationToken,
    border_retained: Arc<AtomicBool>,
    source_thread: Option<std::thread::JoinHandle<()>>,
}
impl CaptureSession {
    pub fn feed(&self) -> CaptureFeed {
        CaptureFeed {
            frames: self.frames.clone(),
            patches: self.patches.clone(),
            patch_request: self.patch_request.clone(),
            quick_search: self.quick_search.clone(),
            border_retained: self.border_retained.clone(),
        }
    }

    pub fn open(source: &Source, region: Region, interval_ms: u64) -> Result<Self, String> {
        Self::open_with_border(source, region, Duration::from_millis(interval_ms), DrawBorderSettings::Default, true)
    }

    pub fn open_direct_output(
        source: &Source,
        region: Region,
        fps: u8,
    ) -> Result<Self, String> {
        Self::open_with_border(
            source, region, Duration::from_secs_f64(1.0 / f64::from(fps.max(1))),
            DrawBorderSettings::Default, false,
        )
    }

    pub fn open_preview(source: &Source, region: Region, interval_ms: u64) -> Result<Self, String> {
        Self::open_with_border(
            source,
            region,
            Duration::from_millis(interval_ms),
            DrawBorderSettings::WithoutBorder,
            true,
        )
        .or_else(|_| Self::open(source, region, interval_ms))
    }

    fn open_with_border(
        source: &Source,
        region: Region,
        interval: Duration,
        border: DrawBorderSettings,
        make_rgb_image: bool,
    ) -> Result<Self, String> {
        let (sender, frames) = watch::channel(None);
        let (patch_request, requests) = watch::channel(None);
        let (patch_sender, patches) = watch::channel(None);
        let (quick_search, search) = watch::channel(false);
        let (native_session, mut started) = oneshot::channel();
        if let Source::CaptureCard(id) = source {
            let cancellation = CancellationToken::new();
            let (thread, started) = super::capture_card::spawn(
                id.clone(),
                region,
                interval,
                sender,
                requests,
                patch_sender,
                search,
                cancellation.clone(),
            )?;
            match started.recv_timeout(Duration::from_secs(8)) {
                Ok(Ok(())) => {
                    return Ok(Self {
                        control: None,
                        frames,
                        patches,
                        patch_request,
                        quick_search,
                        native_session: None,
                        border_cancel: cancellation,
                        border_retained: Arc::default(),
                        source_thread: Some(thread),
                    });
                }
                Ok(Err(error)) => {
                    cancellation.cancel();
                    let _ = thread.join();
                    return Err(error);
                }
                Err(error) => {
                    cancellation.cancel();
                    let _ = thread.join();
                    return Err(format!("Capture card did not start in time: {error}"));
                }
            }
        }
        let flags = CaptureFlags {
            region,
            interval,
            direct_rate: !make_rgb_image,
            make_rgb_image,
            output: sender,
            patch_request: requests,
            patches: patch_sender,
            quick_search: search,
            native_session: Some(native_session),
        };
        fn options<T: TryInto<windows_capture::settings::GraphicsCaptureItemType>>(
            item: T,
            flags: <Capture as GraphicsCaptureApiHandler>::Flags,
            border: DrawBorderSettings,
        ) -> Settings<<Capture as GraphicsCaptureApiHandler>::Flags, T> {
            Settings::new(
                item,
                CursorCaptureSettings::WithoutCursor,
                border,
                SecondaryWindowSettings::Default,
                MinimumUpdateIntervalSettings::Default,
                DirtyRegionSettings::Default,
                ColorFormat::Rgba8,
                flags,
            )
        }
        let control = match source {
            Source::Window(id) => {
                Capture::start_free_threaded(options(window_for(id)?, flags, border))
            }
            Source::Monitor(id) => {
                Capture::start_free_threaded(options(monitor_for(id)?, flags, border))
            }
            Source::CaptureCard(_) => unreachable!("capture cards use Media Foundation"),
        }
        .map_err(|e| format!("Windows Graphics Capture could not start: {e}"))?;
        Ok(Self {
            control: Some(control),
            frames,
            patches,
            patch_request,
            quick_search,
            native_session: started.try_recv().ok(),
            border_cancel: CancellationToken::new(),
            border_retained: Arc::default(),
            source_thread: None,
        })
    }

    pub fn fade_capture_border(&self, source: &Source) {
        if let Some(session) = &self.native_session {
            super::border::schedule(
                session.clone(),
                source.clone(),
                self.border_cancel.clone(),
                self.border_retained.clone(),
            );
        }
    }

    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    pub fn border_required(&self) -> Option<bool> {
        self.native_session.as_ref()?.IsBorderRequired().ok()
    }
}
impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.border_cancel.cancel();
        if let Some(control) = self.control.take() {
            if let Err(e) = control.stop() {
                log::debug!("Capture shutdown: {e}");
            }
        }
        if let Some(thread) = self.source_thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn preview(image: &RgbImage, max: u32) -> Result<String, String> {
    let ratio = (max as f64 / image.width().max(image.height()) as f64).min(1.0);
    let scaled;
    let image = if ratio < 1.0 {
        scaled = imageops::resize(
            image,
            (image.width() as f64 * ratio).max(1.0) as u32,
            (image.height() as f64 * ratio).max(1.0) as u32,
            imageops::FilterType::Triangle,
        );
        &scaled
    } else {
        image
    };
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 76)
        .encode_image(image)
        .map_err(|e| e.to_string())?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(bytes)))
}
