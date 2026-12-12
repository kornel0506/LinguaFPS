use crate::{
    config::{Overlay, Region},
    native::capture::Bounds,
};
use serde::Serialize;
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::Mutex,
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, HWND_TOPMOST, IsWindowVisible,
        SW_HIDE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT,
    },
};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Caption {
    pub captured_at: i64,
    pub source: String,
    pub text: String,
    pub style: Overlay,
    pub region: Region,
    pub visual: Option<crate::display::VisualData>,
    pub cue_id: u64,
    pub display_until: i64,
}

#[derive(Clone, Default, Serialize)]
pub struct OverlayFrame {
    pub revision: u64,
    pub caption: Option<Caption>,
}

#[derive(Default)]
struct Surface {
    frame: OverlayFrame,
    rendered_count: u64,
    capture_excluded: bool,
    share_enabled: bool,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    verified_modes: std::collections::BTreeSet<String>,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    refreshes: u64,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    interruptions: u64,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    layout_changes: u64,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    painted_cue: u64,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    protected_cue: Option<u64>,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    painted_reconstruction: u64,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    first_cover_paint: Option<std::time::Instant>,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    last_painted_reconstruction: Option<String>,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    last_ai_provider: Option<&'static str>,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    painted_ai: u64,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    last_layout: Option<(u64, crate::display::settings::Mode, Region, [f64; 3])>,
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    layout_pairs: (u64, u64),
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    painted_span: Option<(u64, [f64; 2])>,
}

#[derive(Default)]
pub struct OverlayState(Mutex<Surface>, Mutex<Option<String>>);

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    app.manage(OverlayState::default());
    if let Err(error) = start_obs_browser_source(app) {
        log::warn!("Could not start OBS browser source server: {error}");
    }
    let path = "index.html?view=overlay";
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    let path = if std::env::var_os("LINGUAPLAY_SMOKE_FPS").is_some()
        || std::env::var_os("LINGUAPLAY_SMOKE_AI").is_some()
        || std::env::var_os("LINGUAPLAY_SMOKE_ENTRY").is_some()
        || std::env::var_os("LINGUAPLAY_SMOKE_STABLE").is_some()
        || std::env::var_os("LINGUAPLAY_SMOKE_WORDS").is_some()
        || std::env::var_os("LINGUAPLAY_SMOKE_ALIGN").is_some()
        || std::env::var_os("LINGUAPLAY_SMOKE_ROBBERY").is_some()
    {
        "index.html?view=overlay&measure=1"
    } else {
        path
    };
    let window = WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App(path.into()))
        .title("LinguaPlay Overlay")
        .transparent(true)
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .focused(false)
        .focusable(false)
        .resizable(false)
        .shadow(false)
        .build()?;
    window.set_ignore_cursor_events(true)?;
    let hwnd = HWND(window.hwnd()?.0);
    unsafe {
        let styles = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            styles
                | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT).0 as isize,
        );
    }
    let _ = set_capture_affinity(app, hwnd, false);
    Ok(())
}

fn start_obs_browser_source(app: &AppHandle) -> std::io::Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", OBS_BROWSER_SOURCE_PORT))?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    if let Ok(mut url) = app.state::<OverlayState>().1.lock() {
        *url = Some(format!("http://{address}/"));
    }
    let app = app.clone();
    std::thread::Builder::new()
        .name("linguaplay-obs-source".into())
        .spawn(move || loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let app = app.clone();
                    let _ = std::thread::Builder::new()
                        .name("linguaplay-obs-client".into())
                        .spawn(move || serve_obs_request(&app, stream));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => {
                    log::warn!("OBS browser source server stopped: {error}");
                    break;
                }
            }
        })?;
    log::info!("OBS browser source is available at http://{address}/");
    Ok(())
}

fn serve_obs_request(app: &AppHandle, mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut request = String::new();
    if BufReader::new(&mut stream).read_line(&mut request).is_err() {
        return;
    }
    let target = request.split_whitespace().nth(1).unwrap_or("/");
    let mut target_parts = target.splitn(2, '?');
    let path = target_parts.next().unwrap_or("/");
    let query = target_parts.next().unwrap_or("");
    let since = query.split('&').find_map(|part| {
            let (key, value) = part.split_once('=')?;
            (key == "since").then(|| value.parse::<u64>().ok()).flatten()
        });
    let (status, content_type, body) = match path {
        "/" | "/index.html" => ("200 OK", "text/html; charset=utf-8", OBS_BROWSER_SOURCE.as_bytes().to_vec()),
        "/stream" | "/stream/" => ("200 OK", "text/html; charset=utf-8", STREAM_BROWSER_SOURCE.as_bytes().to_vec()),
        "/stream-status" => match serde_json::to_vec(&app.state::<crate::stream::StreamOutput>().status()) {
            Ok(body) => ("200 OK", "application/json; charset=utf-8", body),
            Err(_) => ("500 Internal Server Error", "text/plain; charset=utf-8", b"stream status unavailable".to_vec()),
        },
        "/stream-frame" => {
            let since = query.split('&').find_map(|part| {
                let (key, value) = part.split_once('=')?;
                (key == "since").then(|| value.parse::<i64>().ok()).flatten()
            }).unwrap_or(-1);
            match app.state::<crate::stream::StreamOutput>().frame_packet(since) {
                Ok(Some(packet)) => match serde_json::to_vec(&packet.metadata) {
                    Ok(metadata) => {
                        let mut body = Vec::with_capacity(4 + metadata.len() + packet.pixels.len());
                        body.extend_from_slice(&(metadata.len() as u32).to_le_bytes());
                        body.extend_from_slice(&metadata);
                        body.extend_from_slice(packet.pixels.as_slice());
                        ("200 OK", "application/x-linguaplay-frame", body)
                    }
                    Err(_) => ("500 Internal Server Error", "text/plain; charset=utf-8", b"frame unavailable".to_vec()),
                },
                Ok(None) => {
                    let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n");
                    return;
                }
                Err(_) => ("500 Internal Server Error", "text/plain; charset=utf-8", b"stream unavailable".to_vec()),
            }
        }
        "/caption" => {
            let frame = app.state::<OverlayState>().0.lock()
                .map(|surface| surface.frame.clone())
                .unwrap_or_default();
            if since == Some(frame.revision) {
                let _ = stream.write_all(
                    b"HTTP/1.1 204 No Content\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                );
                return;
            }
            match serde_json::to_vec(&frame) {
                Ok(body) => ("200 OK", "application/json; charset=utf-8", body),
                Err(error) => {
                    log::warn!("Could not serialize OBS caption: {error}");
                    ("500 Internal Server Error", "text/plain; charset=utf-8", b"caption unavailable".to_vec())
                }
            }
        }
        _ => ("404 Not Found", "text/plain; charset=utf-8", b"not found".to_vec()),
    };
    let headers = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(headers.as_bytes());
    let _ = stream.write_all(&body);
}

const OBS_BROWSER_SOURCE: &str = include_str!("obs_overlay.html");
const STREAM_BROWSER_SOURCE: &str = include_str!("stream_output.html");
const OBS_BROWSER_SOURCE_PORT: u16 = 19417;

#[tauri::command]
pub fn obs_browser_source_url(state: State<'_, OverlayState>) -> Result<String, String> {
    state.1.lock().map_err(|error| error.to_string())?.clone()
        .ok_or_else(|| "OBS browser source is unavailable. Restart LinguaPlay and try again.".into())
}

fn set_capture_affinity(app: &AppHandle, hwnd: HWND, shared: bool) -> Result<(), String> {
    let affinity = if shared {
        WDA_NONE
    } else {
        WDA_EXCLUDEFROMCAPTURE
    };
    let result = unsafe { SetWindowDisplayAffinity(hwnd, affinity) };
    if let Ok(mut surface) = app.state::<OverlayState>().0.lock() {
        surface.capture_excluded = !shared && result.is_ok();
        surface.share_enabled = shared;
    }
    if let Err(error) = result {
        log::warn!(
            "Setting overlay capture affinity to {}: {error}",
            affinity.0
        );
        if shared {
            return Err(
                "Windows could not make the subtitle overlay visible to screen sharing.".into(),
            );
        }
    }
    Ok(())
}

fn set_obs_window_visibility(hwnd: HWND, shared: bool) -> Result<(), String> {
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let tool_window = WS_EX_TOOLWINDOW.0 as isize;
    let app_window = WS_EX_APPWINDOW.0 as isize;
    let next = if shared {
        (style & !tool_window) | app_window
    } else {
        (style | tool_window) & !app_window
    };
    if next != style {
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
            )
        }
        .map_err(|error| format!("Could not update the OBS overlay window style: {error}"))?;
    }
    Ok(())
}

pub async fn prepare_capture(app: &AppHandle, shared: bool) -> Result<(), String> {
    let window = app
        .get_webview_window("overlay")
        .ok_or("Subtitle overlay is unavailable.")?;
    let owner = app.clone();
    let (ready, prepared) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let result = window
            .hwnd()
            .map_err(|error| error.to_string())
            .and_then(|handle| {
                let hwnd = HWND(handle.0);
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                publish(&owner, None);
                set_capture_affinity(&owner, hwnd, shared)?;
                if let Err(error) = set_obs_window_visibility(hwnd, shared) {
                    let _ = set_capture_affinity(&owner, hwnd, !shared);
                    return Err(error);
                }
                // OBS filters many owned/tool windows from its Window Capture
                // selector. AppWindow makes this dedicated HWND enumerable,
                // and a useful initial size avoids tiny-window filters before
                // the first caption arrives. The presentation loop then moves
                // and resizes it over the captured game.
                if shared {
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            320,
                            120,
                            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
                        )
                    }
                    .map_err(|error| format!("Could not expose the OBS overlay window: {error}"))?;
                }
                Ok(())
            });
        let _ = ready.send(result);
    })
    .map_err(|error| error.to_string())?;
    prepared.await.map_err(|error| error.to_string())?
}

pub fn monitor_is_clean(app: &AppHandle) -> bool {
    app.state::<OverlayState>()
        .0
        .lock()
        .is_ok_and(|state| state.capture_excluded)
}

pub fn share_enabled(app: &AppHandle) -> bool {
    app.state::<OverlayState>()
        .0
        .lock()
        .is_ok_and(|surface| surface.share_enabled)
}

fn publish(app: &AppHandle, caption: Option<Caption>) {
    let state = app.state::<OverlayState>();
    let mut frame = {
        let mut surface = state
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
        if surface.frame.caption.is_some() && caption.is_none() {
            surface.interruptions += 1;
        }
        #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
        if let (Some(previous), Some(current)) = (&surface.frame.caption, &caption) {
            let changed_layout = previous.cue_id == current.cue_id
                && previous
                    .visual
                    .as_ref()
                    .zip(current.visual.as_ref())
                    .is_some_and(|(a, b)| a.anchor != b.anchor || a.detected != b.detected);
            let refreshed = previous.cue_id == current.cue_id
                && previous.display_until == current.display_until
                && previous.style.position() == current.style.position()
                && previous.style.effect() == current.style.effect()
                && previous
                    .visual
                    .as_ref()
                    .and_then(|visual| visual.patch.as_ref())
                    .and_then(|patch| patch.image.as_ref())
                    .zip(
                        current
                            .visual
                            .as_ref()
                            .and_then(|visual| visual.patch.as_ref())
                            .and_then(|patch| patch.image.as_ref()),
                    )
                    .is_some_and(|(a, b)| a != b);
            surface.layout_changes += u64::from(changed_layout);
            surface.refreshes += u64::from(refreshed);
        }
        surface.frame.revision += 1;
        surface.frame.caption = caption;
        surface.frame.clone()
    };
    let live_frame = frame.clone();
    let wall_now = crate::stream::unix_ms();
    let timestamp = frame.caption.as_ref().map_or(wall_now, |caption| {
        if caption.captured_at > 0 { caption.captured_at } else { wall_now }
    });
    if let Some(caption) = frame.caption.as_mut()
        && caption.display_until > 0
    {
        caption.display_until = timestamp.saturating_add(caption.display_until.saturating_sub(wall_now));
    }
    app.state::<crate::stream::StreamOutput>().push_caption(frame.clone(), timestamp);
    if let Err(error) = app.emit_to("overlay", "caption", live_frame) {
        log::warn!("Could not send the subtitle to the overlay: {error}");
    }
}

pub fn update(app: &AppHandle, caption: Caption) {
    let owner = app.clone();
    let _ = app.run_on_main_thread(move || publish(&owner, Some(caption)));
}

pub fn present(app: &AppHandle, bounds: Bounds, caption: Option<Caption>) {
    let Some(window) = app.get_webview_window("overlay") else {
        return;
    };
    let owner = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Ok(handle) = window.hwnd() else {
            return;
        };
        let foreground = unsafe { GetForegroundWindow() };
        if let Err(error) = unsafe {
            SetWindowPos(
                HWND(handle.0),
                Some(HWND_TOPMOST),
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        } {
            log::warn!("Could not place translation overlay: {error}");
            return;
        }
        if unsafe { GetForegroundWindow() != foreground } {
            log::warn!("Foreground window changed while presenting the overlay.");
        }
        if let Some(caption) = caption {
            publish(&owner, Some(caption));
        } else if owner
            .state::<OverlayState>()
            .0
            .lock()
            .is_ok_and(|surface| surface.frame.caption.is_some())
        {
            publish(&owner, None);
        }
    });
}

pub fn hide(app: &AppHandle) {
    let Some(window) = app.get_webview_window("overlay") else {
        return;
    };
    let owner = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(handle) = window.hwnd() {
            let _ = unsafe { ShowWindow(HWND(handle.0), SW_HIDE) };
        }
        publish(&owner, None);
    });
}

#[tauri::command]
pub fn caption_snapshot(state: State<'_, OverlayState>) -> Result<OverlayFrame, String> {
    state
        .0
        .lock()
        .map(|surface| surface.frame.clone())
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn caption_rendered(
    window: tauri::WebviewWindow,
    revision: u64,
    top: f64,
    bottom: f64,
    left: f64,
    right: f64,
    mask_verified: Option<bool>,
    state: State<'_, OverlayState>,
) -> bool {
    if !(top.is_finite()
        && bottom.is_finite()
        && bottom > top
        && left.is_finite()
        && right.is_finite()
        && right > left)
    {
        return false;
    }
    let Ok(handle) = window.hwnd() else {
        return false;
    };
    if !unsafe { IsWindowVisible(HWND(handle.0)) }.as_bool() {
        return false;
    }
    let Ok(mut surface) = state.0.lock() else {
        return false;
    };
    if surface.frame.revision != revision || surface.frame.caption.is_none() {
        return false;
    }
    if surface
        .frame
        .caption
        .as_ref()
        .is_some_and(|caption| caption.text.is_empty())
    {
        #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
        surface
            .first_cover_paint
            .get_or_insert_with(std::time::Instant::now);
        return true;
    }
    #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
    {
        use crate::display::settings::Mode;
        surface.painted_span = Some((revision, [top, bottom]));
        let caption = surface.frame.caption.as_ref().unwrap();
        let cue_id = caption.cue_id;
        let effect = caption.style.effect();
        let mode = if effect.replacement() {
            effect
        } else {
            caption.style.position().mode()
        };
        let visual = caption.visual.as_ref();
        let protected = mask_verified == Some(true)
            && visual.is_some_and(|data| {
                data.protected.iter().any(|region| {
                    data.anchor
                        .as_ref()
                        .is_some_and(|anchor| region.y > anchor.bounds.y)
                        && (bottom <= region.y || top >= region.y + region.height)
                })
            });
        let patch = visual.and_then(|data| data.patch.as_ref());
        let provider = patch.and_then(|patch| patch.provider);
        let stable_layout = caption.style.presentation.stable_layout;
        let anchor = visual
            .and_then(|data| data.anchor.as_ref())
            .map(|anchor| anchor.bounds);
        let painted_reconstruction = patch
            .and_then(|patch| patch.image.as_ref())
            .filter(|image| {
                mode == Mode::Reconstruct
                    && image.starts_with("data:image/png;")
                    && surface.last_painted_reconstruction.as_ref() != Some(image)
            })
            .cloned();
        let verifies = match mode {
            Mode::Floating => true,
            Mode::Original | Mode::Above | Mode::Below => visual
                .and_then(|data| data.anchor.as_ref())
                .is_some_and(|anchor| match mode {
                    Mode::Above => bottom <= anchor.bounds.y + 0.015,
                    Mode::Below => top >= anchor.bounds.y + anchor.bounds.height - 0.015,
                    _ => (top - anchor.bounds.y).abs() < 0.025,
                }),
            Mode::Solid => {
                patch.is_some_and(|patch| patch.image.is_none() && patch.colors.is_none())
            }
            Mode::Adaptive => patch.is_some_and(|patch| patch.colors.is_some()),
            Mode::Blur | Mode::Pixelate | Mode::Reconstruct => {
                patch.is_some_and(|patch| patch.image.is_some())
            }
        };
        if verifies {
            surface.verified_modes.insert(mode.key().into());
            if stable_layout {
                if let Some(anchor) = anchor {
                    let current = [left, top, right];
                    if let Some((previous, old_mode, old_anchor, geometry)) = surface.last_layout {
                        if previous != cue_id && old_mode == mode && old_anchor == anchor {
                            surface.layout_pairs.0 += 1;
                            surface.layout_pairs.1 += u64::from(
                                geometry
                                    .iter()
                                    .zip(current)
                                    .any(|(a, b)| (a - b).abs() > 0.001),
                            );
                        }
                    }
                    surface.last_layout = Some((cue_id, mode, anchor, current));
                }
            }
        }
        surface.painted_cue = cue_id;
        if protected {
            surface.protected_cue = Some(cue_id);
        }
        if let Some(image) = painted_reconstruction {
            surface.painted_reconstruction += 1;
            surface.last_painted_reconstruction = Some(image);
            if provider.is_some() {
                surface.painted_ai += 1;
                surface.last_ai_provider = provider;
            }
        }
    }
    #[cfg(not(any(debug_assertions, feature = "desktop-smoke")))]
    let _ = mask_verified;
    surface.rendered_count += 1;
    if surface.rendered_count == 1 {
        log::info!("Caption rendered in the visible native overlay.");
    }
    true
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn current_painted_span(app: &AppHandle) -> Option<[f64; 2]> {
    let state = app.state::<OverlayState>();
    let surface = state.0.lock().ok()?;
    let (revision, span) = surface.painted_span?;
    (surface.frame.revision == revision).then_some(span)
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn painted_style(app: &AppHandle) -> Option<crate::display::style::DetectedStyle> {
    let state = app.state::<OverlayState>();
    let surface = state.0.lock().ok()?;
    let caption = surface.frame.caption.as_ref()?;
    if surface.painted_cue != caption.cue_id {
        return None;
    }
    caption.visual.as_ref()?.detected.clone()
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn stable_layout_pairs(app: &AppHandle) -> (u64, u64) {
    app.state::<OverlayState>()
        .0
        .lock()
        .map(|state| state.layout_pairs)
        .unwrap_or_default()
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn painted_ai(app: &AppHandle) -> (u64, Option<&'static str>) {
    app.state::<OverlayState>()
        .0
        .lock()
        .map(|state| (state.painted_ai, state.last_ai_provider))
        .unwrap_or_default()
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn painted_reconstruction(app: &AppHandle) -> u64 {
    app.state::<OverlayState>()
        .0
        .lock()
        .map(|state| state.painted_reconstruction)
        .unwrap_or_default()
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn first_cover_paint(app: &AppHandle) -> Option<std::time::Instant> {
    app.state::<OverlayState>()
        .0
        .lock()
        .ok()
        .and_then(|surface| surface.first_cover_paint)
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn cover_count(app: &AppHandle) -> usize {
    app.state::<OverlayState>()
        .0
        .lock()
        .ok()
        .and_then(|state| {
            state
                .frame
                .caption
                .as_ref()?
                .visual
                .as_ref()
                .map(|visual| visual.covers.len())
        })
        .unwrap_or(0)
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn source_is_rendered(app: &AppHandle, text: &str) -> bool {
    app.state::<OverlayState>().0.lock().is_ok_and(|state| {
        state.frame.caption.as_ref().is_some_and(|caption| {
            caption.cue_id == state.painted_cue && caption.source.to_lowercase().contains(text)
        })
    })
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn objective_is_protected(app: &AppHandle) -> bool {
    app.state::<OverlayState>().0.lock().is_ok_and(|state| {
        state.frame.caption.as_ref().is_some_and(|caption| {
            state.protected_cue == Some(caption.cue_id)
                && caption
                    .visual
                    .as_ref()
                    .is_some_and(|visual| !visual.protected.is_empty())
        })
    })
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn interruptions(app: &AppHandle) -> u64 {
    app.state::<OverlayState>()
        .0
        .lock()
        .map(|surface| surface.interruptions)
        .unwrap_or_default()
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn layout_changes(app: &AppHandle) -> u64 {
    app.state::<OverlayState>()
        .0
        .lock()
        .map(|surface| surface.layout_changes)
        .unwrap_or_default()
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn refreshed_patches(app: &AppHandle) -> u64 {
    app.state::<OverlayState>()
        .0
        .lock()
        .map(|surface| surface.refreshes)
        .unwrap_or_default()
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn verified_mode(app: &AppHandle, mode: &str) -> bool {
    app.state::<OverlayState>()
        .0
        .lock()
        .is_ok_and(|surface| surface.verified_modes.contains(mode))
}

#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
pub fn rendered_count(app: &AppHandle) -> u64 {
    app.state::<OverlayState>()
        .0
        .lock()
        .map(|surface| surface.rendered_count)
        .unwrap_or_default()
}
