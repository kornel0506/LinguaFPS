use super::capture::{self, Bounds, Placement};
use crate::config::Source;
use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use windows::{
    Graphics::Capture::{GraphicsCaptureAccess, GraphicsCaptureAccessKind, GraphicsCaptureSession},
    Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus,
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{
            CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, HGDIOBJ, RGN_DIFF,
            SetWindowRgn, UpdateWindow,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_TOPMOST,
            LWA_ALPHA, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SWP_NOACTIVATE,
            SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowPos,
            WDA_EXCLUDEFROMCAPTURE, WNDCLASSW, WS_DISABLED, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{PCWSTR, w},
};
use windows_capture::graphics_capture_api::GraphicsCaptureApi;

pub const BORDER_HOLD: Duration = Duration::from_secs(3);
const FADE_LENGTH: Duration = Duration::from_millis(320);
const OUTLINE_CLASS: PCWSTR = w!("LinguaPlay.CaptureOutline");
static ACCESS_REQUEST: Mutex<()> = Mutex::new(());
static OUTLINE_REGISTERED: OnceLock<bool> = OnceLock::new();

pub fn schedule(
    session: GraphicsCaptureSession,
    source: Source,
    cancelled: CancellationToken,
    retained: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        tokio::select! {
            _ = cancelled.cancelled() => {}
            _ = tokio::time::sleep(BORDER_HOLD) => {
                let _ = tokio::task::spawn_blocking(move || {
                    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                        retained.store(true, Ordering::Relaxed);
                        return;
                    }
                    let _winrt = WinRt;
                    let granted = {
                        let _request = ACCESS_REQUEST.lock().unwrap_or_else(|error| error.into_inner());
                        !cancelled.is_cancelled() && request_borderless()
                    };
                    if !cancelled.is_cancelled() {
                        retained.store(!granted || !blend_out(&session, &source, &cancelled), Ordering::Relaxed);
                    }
                }).await;
            }
        }
    });
}

struct WinRt;
impl Drop for WinRt {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

fn request_borderless() -> bool {
    if !GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
        return false;
    }
    let access = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
        .and_then(|operation| operation.join());
    match access {
        Ok(AppCapabilityAccessStatus::Allowed) => true,
        Ok(status) => {
            log::info!(
                "Windows retained the capture outline (access status {}).",
                status.0
            );
            false
        }
        Err(error) => {
            log::info!("Windows retained the capture outline: {error}");
            false
        }
    }
}

fn blend_out(
    session: &GraphicsCaptureSession,
    source: &Source,
    cancelled: &CancellationToken,
) -> bool {
    let outline = match capture::placement(source, true) {
        Ok(Placement::Visible(bounds)) => {
            Outline::show(bounds, matches!(source, Source::Window(_)))
                .map(|window| (window, bounds))
        }
        _ => None,
    };
    if cancelled.is_cancelled() {
        return true;
    }
    if let Err(error) = session.SetIsBorderRequired(false) {
        log::info!("Windows retained the capture outline: {error}");
        return false;
    }
    if let Some((outline, bounds)) = outline {
        let start = Instant::now();
        while !cancelled.is_cancelled() && start.elapsed() < FADE_LENGTH {
            if !matches!(capture::placement(source, true), Ok(Placement::Visible(current)) if current == bounds)
            {
                break;
            }
            let fraction = start.elapsed().as_secs_f32() / FADE_LENGTH.as_secs_f32();
            let alpha = (255.0 * (1.0 - fraction).clamp(0.0, 1.0)).round() as u8;
            unsafe {
                let _ = SetLayeredWindowAttributes(outline.0, COLORREF(0), alpha, LWA_ALPHA);
                let mut message = MSG::default();
                while PeekMessageW(&mut message, Some(outline.0), 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    }
    true
}

struct Outline(HWND);

impl Outline {
    fn show(bounds: Bounds, outside: bool) -> Option<Self> {
        const BORDER: i32 = 2;
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let instance = HINSTANCE(module.0);
            if !*OUTLINE_REGISTERED.get_or_init(|| {
                let brush = CreateSolidBrush(COLORREF(0x0005d6ff));
                if brush.is_invalid() {
                    return false;
                }
                let class = WNDCLASSW {
                    lpfnWndProc: Some(outline_proc),
                    hInstance: instance,
                    hbrBackground: brush,
                    lpszClassName: OUTLINE_CLASS,
                    ..Default::default()
                };
                let registered = RegisterClassW(&class) != 0;
                if !registered {
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }
                registered
            }) {
                return None;
            }
            let margin = if outside { BORDER } else { 0 };
            let width = bounds.width + 2 * margin;
            let height = bounds.height + 2 * margin;
            let x = bounds.x - margin;
            let y = bounds.y - margin;
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                OUTLINE_CLASS,
                w!(""),
                WS_POPUP | WS_DISABLED,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )
            .ok()?;
            let window = Self(hwnd);
            let outer = CreateRectRgn(0, 0, width, height);
            let inner = CreateRectRgn(BORDER, BORDER, width - BORDER, height - BORDER);
            let ring = !outer.is_invalid()
                && !inner.is_invalid()
                && CombineRgn(Some(outer), Some(outer), Some(inner), RGN_DIFF).0 != 0;
            let _ = DeleteObject(HGDIOBJ(inner.0));
            if !ring || SetWindowRgn(hwnd, Some(outer), false) == 0 {
                let _ = DeleteObject(HGDIOBJ(outer.0));
                return None;
            }
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).ok()?;
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA).ok()?;
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .ok()?;
            let _ = UpdateWindow(hwnd);
            Some(window)
        }
    }
}

impl Drop for Outline {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

unsafe extern "system" fn outline_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
