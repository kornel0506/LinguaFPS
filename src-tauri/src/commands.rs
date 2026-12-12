#[cfg(any(debug_assertions, feature = "desktop-smoke"))]
mod smoke;
mod studio;

use crate::{
    cloud::{self, Cloud, Provider},
    config::{Overlay, Profile, Region, Settings, Source},
    db::{Database, History, Preset},
    native::{
        capture::{self, CaptureSession},
        ocr::{self, WindowsOcr},
        system,
    },
    ollama::{Model, Ollama, Translation},
    overlay,
    pipeline::{self, Controls, Running, Runtime, Translator},
    shortcuts, subtitle,
};
use serde::Serialize;
use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE},
};

struct MainWindowCaptureGuard(usize);

impl Drop for MainWindowCaptureGuard {
    fn drop(&mut self) {
        let hwnd = HWND(self.0 as *mut std::ffi::c_void);
        let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_NONE) };
    }
}

fn exclude_main_window_from_capture(app: &AppHandle) -> Result<MainWindowCaptureGuard, String> {
    let main = app
        .get_webview_window("main")
        .ok_or("LinguaPlay's main window is unavailable.")?;
    let hwnd = main.hwnd().map_err(|error| error.to_string())?;
    unsafe { SetWindowDisplayAffinity(HWND(hwnd.0), WDA_EXCLUDEFROMCAPTURE) }.map_err(|error| {
        format!("Windows could not exclude LinguaPlay's own window from monitor capture: {error}")
    })?;
    Ok(MainWindowCaptureGuard(hwnd.0 as usize))
}

struct App {
    db: Arc<Database>,
    ollama: Ollama,
    cloud_client: reqwest::Client,
    running: Mutex<Option<Running>>,
    capture_tool: Mutex<()>,
    studio: Mutex<studio::Studio>,
    download: Mutex<Option<CancellationToken>>,
    preview: Arc<AtomicBool>,
    overlay_preview: std::sync::atomic::AtomicU64,
    system: Mutex<sysinfo::System>,
    shortcut_errors: std::sync::Mutex<Vec<String>>,
    settings_write: Mutex<()>,
    close_pending: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    ollama_start: Mutex<()>,
    stream: Mutex<Option<crate::stream::StreamTask>>,
}

impl App {
    fn translator(&self, settings: &Settings) -> Result<Translator, String> {
        if settings.cloud.provider == Provider::Ollama {
            Ok(Translator::Local(self.ollama.clone()))
        } else {
            Cloud::open(self.cloud_client.clone(), &self.db, &settings.cloud)
                .map(Translator::Online)
        }
    }
}

#[tauri::command]
fn load_settings(state: State<'_, App>) -> Result<Settings, String> {
    state.db.settings()
}

#[tauri::command]
async fn save_settings(
    app: AppHandle,
    state: State<'_, App>,
    settings: Settings,
) -> Result<Vec<String>, String> {
    settings.validate()?;
    let _write = state.settings_write.lock().await;
    let previous = state.db.settings()?;
    let changed = previous.hotkeys != settings.hotkeys;
    if previous.active_profile_id.is_none() && settings.active_profile_id.is_some() {
        let global = state.db.global_overlay()?;
        state.db.save_global_overlay(&global)?;
    }
    if previous.launch_at_sign_in != settings.launch_at_sign_in {
        system::set_autostart(settings.launch_at_sign_in)?;
    }
    if let Err(error) = state.db.write_preferences(
        &settings,
        previous.active_profile_id == settings.active_profile_id,
    ) {
        if previous.launch_at_sign_in != settings.launch_at_sign_in {
            let _ = system::set_autostart(previous.launch_at_sign_in);
        }
        return Err(error);
    }
    if changed {
        let (send, receive) = tokio::sync::oneshot::channel();
        let bindings = settings.hotkeys;
        let window_app = app.clone();
        app.run_on_main_thread(move || {
            let errors = shortcuts::register(&window_app, &bindings);
            if let Ok(mut stored) = window_app.state::<App>().shortcut_errors.lock() {
                *stored = errors.clone();
            }
            let _ = send.send(errors);
        })
        .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())
    } else {
        state
            .shortcut_errors
            .lock()
            .map(|errors| errors.clone())
            .map_err(|e| e.to_string())
    }
}

#[tauri::command]
async fn close_settings_saved(state: State<'_, App>) -> Result<(), String> {
    if let Some(ack) = state.close_pending.lock().await.take() {
        let _ = ack.send(());
    }
    Ok(())
}

#[tauri::command]
async fn install_update(
    app: AppHandle,
    state: State<'_, App>,
    version: String,
) -> Result<(), String> {
    let _settings = state.settings_write.lock().await;
    crate::updates::install(&app, &version, async {
        let _ = session_control(app.clone(), "stop".into()).await;
    })
    .await
}

async fn close_main(app: AppHandle, quit: bool) {
    let state = app.state::<App>();
    let (send, receive) = tokio::sync::oneshot::channel();
    {
        let mut pending = state.close_pending.lock().await;
        if pending.is_some() {
            return;
        }
        *pending = Some(send);
    }
    if app.emit_to("main", "flush-settings", ()).is_ok() {
        let _ = tokio::time::timeout(Duration::from_secs(2), receive).await;
    }
    let mut pending = state.close_pending.lock().await;
    *pending = None;
    if !quit
        && state
            .db
            .settings()
            .is_ok_and(|settings| settings.minimize_to_tray)
    {
        if let Some(main) = app.get_webview_window("main") {
            let _ = main.hide();
        }
    } else {
        drop(pending);
        let _ = session_control(app.clone(), "stop".into()).await;
        let _ = stop_stream(app.clone()).await;
        app.exit(0);
    }
}

#[tauri::command]
async fn targets() -> Result<Vec<capture::Target>, String> {
    tokio::task::spawn_blocking(capture::targets)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn ocr_languages() -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(ocr::languages)
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
struct Snapshot {
    image: String,
    raw: String,
    clean: String,
}

#[tauri::command]
async fn capture_preview(
    state: State<'_, App>,
    settings: Settings,
    full: bool,
    recognize: bool,
) -> Result<Snapshot, String> {
    settings.validate()?;
    let _permit = state
        .capture_tool
        .try_lock()
        .map_err(|_| "A capture preview is already in progress.")?;
    let source = settings
        .source
        .clone()
        .ok_or("Select a window or display.")?;
    let region = if full {
        Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }
    } else {
        settings.region
    };
    tokio::task::spawn_blocking(move || {
        if matches!(
            capture::placement(&source, false)?,
            capture::Placement::Hidden
        ) {
            return Err("Restore the selected window before capturing it.".into());
        }
        let session = CaptureSession::open_preview(&source, region, 80)?;
        let frames = session.frames.clone();
        // WGC publishes from its own thread. Wait on the async timer through the runtime;
        // dropping the capture session happens back on this blocking thread.
        let mut frames = frames;
        let sample = tauri::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(4), frames.wait_for(Option::is_some))
                .await
                .map_err(|_| {
                    "No frame arrived. Restore the game, or try borderless mode.".to_string()
                })?
                .map_err(|_| "Windows Graphics Capture stopped.".to_string())?
                .clone()
                .ok_or("No frame arrived.".to_string())?
        })?;
        drop(session);
        let image = capture::preview(&sample.image, 1100)?;
        let (raw, clean) = if recognize {
            let ocr = WindowsOcr::open(&settings.ocr_language, &settings.source_language)?;
            let detection = ocr::recognize_frame(&ocr, &sample.image, &settings)?;
            let verified = ocr::corrected_text(&detection);
            let clean = subtitle::clean(if verified.is_empty() {
                &detection.text
            } else {
                &verified
            });
            (detection.text, clean)
        } else {
            (String::new(), String::new())
        };
        Ok(Snapshot { image, clean, raw })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_models(state: State<'_, App>, endpoint: String) -> Result<Vec<Model>, String> {
    state.ollama.models(&endpoint).await
}

#[tauri::command]
fn ollama_installed() -> bool {
    system::ollama_executable().is_some()
}

#[tauri::command]
async fn start_ollama(state: State<'_, App>, endpoint: String) -> Result<Vec<Model>, String> {
    let url = crate::ollama::endpoint(&endpoint)?;
    let _launch = state.ollama_start.lock().await;
    if let Ok(Ok(models)) =
        tokio::time::timeout(Duration::from_millis(650), state.ollama.models(&endpoint)).await
    {
        return Ok(models);
    }
    if url.scheme() != "http" {
        return Err("Ollama can be started here only for a local HTTP endpoint.".into());
    }
    let host = match url.host_str().unwrap_or("localhost") {
        "localhost" => "127.0.0.1",
        host => host,
    };
    let port = url.port_or_known_default().unwrap_or(11434);
    let mut child = system::launch_ollama(&format!("{host}:{port}"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(14);
    loop {
        if let Ok(Ok(models)) =
            tokio::time::timeout(Duration::from_millis(800), state.ollama.models(&endpoint)).await
        {
            return Ok(models);
        }
        if child
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Err("Ollama exited before its local API became available.".into());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("Ollama started, but its local API did not respond.".into());
        }
        tokio::time::sleep(Duration::from_millis(220)).await;
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct OllamaInstallProgress {
    stage: &'static str,
    downloaded: u64,
    total: Option<u64>,
}

#[tauri::command]
async fn install_ollama(
    app: AppHandle,
    state: State<'_, App>,
    endpoint: String,
    progress: tauri::ipc::Channel<OllamaInstallProgress>,
) -> Result<Vec<Model>, String> {
    let url = crate::ollama::endpoint(&endpoint)?;
    if url.scheme() != "http" || !matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "::1"))
    {
        return Err("Ollama installation is supported only for a local endpoint.".into());
    }
    let _launch = state.ollama_start.lock().await;
    if let Ok(Ok(models)) =
        tokio::time::timeout(Duration::from_secs(2), state.ollama.models(&endpoint)).await
    {
        return Ok(models);
    }

    if system::ollama_executable().is_none() {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .timeout(Duration::from_secs(600))
            .build()
            .map_err(|error| error.to_string())?;
        let response = client
            .get("https://ollama.com/download/OllamaSetup.exe")
            .send()
            .await
            .map_err(|_| {
                "Could not download the official Ollama installer. Check your internet connection."
                    .to_string()
            })?
            .error_for_status()
            .map_err(|_| "The official Ollama installer could not be downloaded.".to_string())?;
        let host = response.url().host_str().unwrap_or_default();
        if !(host == "ollama.com"
            || host.ends_with(".ollama.com")
            || host.ends_with(".githubusercontent.com"))
        {
            return Err("The Ollama download redirected to an untrusted host.".into());
        }
        let total = response.content_length();
        let folder = app
            .path()
            .app_cache_dir()
            .map_err(|error| error.to_string())?;
        tokio::fs::create_dir_all(&folder)
            .await
            .map_err(|error| error.to_string())?;
        let installer_path = folder.join("OllamaSetup.exe");
        let mut file = tokio::fs::File::create(&installer_path)
            .await
            .map_err(|error| error.to_string())?;
        let mut response = response;
        let mut downloaded = 0u64;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "The Ollama installer download was interrupted.".to_string())?
        {
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
                .await
                .map_err(|error| error.to_string())?;
            downloaded += chunk.len() as u64;
            let _ = progress.send(OllamaInstallProgress {
                stage: "downloading",
                downloaded,
                total,
            });
        }
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(|error| error.to_string())?;
        drop(file);
        if downloaded < 1_000_000 {
            let _ = tokio::fs::remove_file(&installer_path).await;
            return Err("The Ollama installer download was incomplete.".into());
        }
        let _ = progress.send(OllamaInstallProgress {
            stage: "installing",
            downloaded,
            total,
        });
        let mut installer = system::run_ollama_installer(&installer_path)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(900);
        loop {
            if let Some(status) = installer.try_wait().map_err(|error| error.to_string())? {
                if !status.success() {
                    return Err("The Ollama installer did not complete successfully.".into());
                }
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(
                    "Ollama installation timed out. Finish or close the installer, then try again."
                        .into(),
                );
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let _ = tokio::fs::remove_file(&installer_path).await;
    }

    let _ = progress.send(OllamaInstallProgress {
        stage: "starting",
        downloaded: 0,
        total: None,
    });
    let host = match url.host_str().unwrap_or("localhost") {
        "localhost" => "127.0.0.1",
        host => host,
    };
    let port = url.port_or_known_default().unwrap_or(11434);
    let mut child = system::launch_ollama(&format!("{host}:{port}"))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(Ok(models)) =
            tokio::time::timeout(Duration::from_millis(800), state.ollama.models(&endpoint)).await
        {
            return Ok(models);
        }
        if child
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Err("Ollama exited before its local API became available.".into());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("Ollama was installed, but its local API did not respond.".into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tauri::command]
fn cloud_key_status(state: State<'_, App>, options: cloud::Options) -> Result<bool, String> {
    cloud::key_present(&state.db, &options)
}

#[tauri::command]
fn update_cloud_key(
    state: State<'_, App>,
    options: cloud::Options,
    key: Option<String>,
) -> Result<(), String> {
    cloud::update_key(&state.db, &options, key.as_deref())
}

#[tauri::command]
async fn test_translation(
    state: State<'_, App>,
    settings: Settings,
    text: String,
) -> Result<Translation, String> {
    settings.validate()?;
    state
        .translator(&settings)?
        .translate(&settings, &text, &[])
        .await
}

#[tauri::command]
async fn pull_model(
    app: AppHandle,
    state: State<'_, App>,
    endpoint: String,
    model: String,
) -> Result<(), String> {
    let cancel = CancellationToken::new();
    {
        let mut download = state.download.lock().await;
        if download.is_some() {
            return Err("A model download is already running.".into());
        }
        *download = Some(cancel.clone());
    }
    let result = tokio::select! {
        _=cancel.cancelled()=>Err("Download cancelled.".into()),
        result=state.ollama.pull(&endpoint,&model,cancel.clone(),|value|{let _=app.emit_to("main","model-progress",value);})=>result,
    };
    *state.download.lock().await = None;
    result
}

#[tauri::command]
async fn cancel_download(state: State<'_, App>) -> Result<(), String> {
    if let Some(cancel) = state.download.lock().await.as_ref() {
        cancel.cancel();
    }
    Ok(())
}

#[tauri::command]
async fn delete_model(
    state: State<'_, App>,
    endpoint: String,
    model: String,
) -> Result<(), String> {
    if state
        .running
        .lock()
        .await
        .as_ref()
        .is_some_and(|r| !r.task.is_finished())
    {
        return Err("Stop translation before deleting a model.".into());
    }
    state.ollama.delete(&endpoint, &model).await
}

#[tauri::command]
async fn start_translation(app: AppHandle, settings: Settings, game: String) -> Result<(), String> {
    start_session(app, settings, game, false, true, None).await
}

#[tauri::command]
async fn translation_status(state: State<'_, App>) -> Result<bool, String> {
    Ok(state
        .running
        .lock()
        .await
        .as_ref()
        .is_some_and(|run| !run.task.is_finished()))
}

async fn start_session(
    app: AppHandle,
    mut settings: Settings,
    game: String,
    single: bool,
    local_overlay: bool,
    capture_feed: Option<capture::CaptureFeed>,
) -> Result<(), String> {
    settings.validate()?;
    settings.region = session_capture_region(settings.region, single);
    let source = settings
        .source
        .clone()
        .ok_or("Select a capture source before starting.")?;
    let state = app.state::<App>();
    let mut current = state.running.lock().await;
    if current.as_ref().is_some_and(|run| !run.task.is_finished()) {
        return Err("A translation session is already running.".into());
    }
    let translator = state.translator(&settings)?;
    let model_digest = match &translator {
        Translator::Local(ollama) => ollama
            .models(&settings.endpoint)
            .await?
            .into_iter()
            .find(|model| model.name == settings.model)
            .ok_or(
                "The selected local model is unavailable. Install or choose a model in AI Models.",
            )?
            .digest,
        Translator::Online(cloud) => cloud.identity(),
    };
    let cancel = CancellationToken::new();
    state.overlay_preview.fetch_add(1, Ordering::SeqCst);
    overlay::prepare_capture(
        &app,
        settings.share_overlay && matches!(source, Source::Window(_)),
    )
    .await?;
    let (control, receiver) = watch::channel(Controls::default());
    let (appearance, overlay_receiver) = watch::channel(settings.overlay.clone());
    let runtime = Runtime {
        app: app.clone(),
        db: state.db.clone(),
        translator,
        settings,
        cancel: cancel.clone(),
        controls: receiver,
        appearance: overlay_receiver,
        preview: state.preview.clone(),
        model_digest,
        single,
        local_overlay,
        capture_feed,
    };
    let game = game.trim().chars().take(100).collect::<String>();
    let task = tokio::spawn(pipeline::run(
        runtime,
        source,
        if game.is_empty() {
            "Unassigned".into()
        } else {
            game
        },
    ));
    *current = Some(Running {
        cancel,
        controls: control,
        appearance,
        task,
    });
    Ok(())
}

fn session_capture_region(selected: Region, single: bool) -> Region {
    if single {
        Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }
    } else {
        selected
    }
}

#[tauri::command]
async fn apply_overlay_style(state: State<'_, App>, style: Overlay) -> Result<(), String> {
    Settings {
        overlay: style.clone(),
        ..Settings::default()
    }
    .validate()?;
    if let Some(running) = state
        .running
        .lock()
        .await
        .as_mut()
        .filter(|run| !run.task.is_finished())
    {
        running.appearance.send_replace(style);
    }
    Ok(())
}

#[tauri::command]
async fn session_control(app: AppHandle, action: String) -> Result<(), String> {
    let state = app.state::<App>();
    let mut current = state.running.lock().await;
    let Some(run) = current.as_mut().filter(|run| !run.task.is_finished()) else {
        return Err("No translation session is running.".into());
    };
    match action.as_str() {
        "stop" => {
            run.cancel.cancel();
            if let Some(run) = current.take() {
                let _ = run.task.await;
            }
        }
        "pause" => {
            run.controls
                .send_modify(|controls| controls.paused = !controls.paused);
        }
        "overlay" => {
            run.controls
                .send_modify(|controls| controls.hidden = !controls.hidden);
        }
        "original" => {
            run.controls
                .send_modify(|controls| controls.original = !controls.original);
        }
        "cycle" => {
            use crate::display::settings::Position;
            let updated = {
                let mut updated = run.appearance.borrow().clone();
                let mut cycle = Vec::new();
                for position in updated
                    .presentation
                    .cycle
                    .iter()
                    .copied()
                    .map(Position::from_mode)
                {
                    if !cycle.contains(&position) {
                        cycle.push(position);
                    }
                }
                if cycle.is_empty() {
                    return Err("No display modes are enabled for cycling.".into());
                }
                let current = updated.position();
                let index = cycle
                    .iter()
                    .position(|position| *position == current)
                    .map_or(0, |index| (index + 1) % cycle.len());
                updated.position = Some(cycle[index]);
                updated
            };
            run.appearance.send_replace(updated.clone());
            let _ = app.emit_to("main", "overlay-position", updated.position());
        }
        "manual" => {
            run.controls
                .send_modify(|controls| controls.manual = controls.manual.wrapping_add(1));
        }
        _ => return Err("Unknown translation action.".into()),
    }
    Ok(())
}

#[tauri::command]
async fn start_stream(
    app: AppHandle,
    state: State<'_, App>,
    settings: Settings,
) -> Result<(), String> {
    settings.validate()?;
    let source = settings
        .stream
        .source
        .clone()
        .or_else(|| settings.source.clone())
        .ok_or("Select a game, window, or display for the stream output.")?;
    let mut current = state.stream.lock().await;
    if let Some(old) = current.take() {
        old.cancel.cancel();
        let _ = old.handle.await;
    }
    let output = app.state::<crate::stream::StreamOutput>().inner().clone();
    output.stop();
    output.begin(settings.stream.clone())?;
    let cancel = CancellationToken::new();
    let task_output = output.clone();
    let fps = settings.stream.fps;
    let capture_region = settings.stream.capture_region;
    let task_cancel = cancel.clone();
    let task = match tokio::task::spawn_blocking(move || {
        crate::stream::start_capture(task_output, source, capture_region, fps, task_cancel)
    })
    .await
    {
        Ok(Ok(task)) => task,
        Ok(Err(error)) => {
            output.stop();
            return Err(error);
        }
        Err(error) => {
            output.stop();
            return Err(error.to_string());
        }
    };
    *current = Some(task);
    Ok(())
}

#[tauri::command]
async fn start_pushfps_stream(
    app: AppHandle,
    state: State<'_, App>,
    settings: Settings,
) -> Result<(), String> {
    settings.validate()?;
    let source = settings
        .stream
        .source
        .clone()
        .or_else(|| settings.source.clone())
        .ok_or("Select a game, window, or display for the PushFPS input.")?;
    let mut current = state.stream.lock().await;
    if let Some(old) = current.take() {
        old.cancel.cancel();
        let _ = old.handle.await;
    }
    // Full-monitor capture must not feed LinguaPlay's own controls or preview back
    // into the translated video. The guard restores normal capture when the stream stops.
    let capture_guard = if matches!(&source, Source::Monitor(_)) {
        Some(exclude_main_window_from_capture(&app)?)
    } else {
        None
    };
    let output = app.state::<crate::stream::StreamOutput>().inner().clone();
    output.stop();
    let mut stream_settings = settings.stream.clone();
    let minimize_on_start = stream_settings.minimize_on_start;
    // PushFPS consumes the newest frame directly; a delay queue only adds latency and memory.
    stream_settings.enabled = true;
    stream_settings.delay_ms = 0;
    output.begin_direct(stream_settings.clone())?;
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let task_output = output.clone();
    let (width, height, fps, capture_region) = (
        stream_settings.width,
        stream_settings.height,
        stream_settings.fps,
        stream_settings.capture_region,
    );
    let capture_source = source.clone();
    let session = match tokio::task::spawn_blocking(move || {
        CaptureSession::open_direct_output(&capture_source, capture_region, fps)
    })
    .await
    {
        Ok(Ok(session)) => session,
        Ok(Err(error)) => {
            output.stop();
            return Err(error);
        }
        Err(error) => {
            output.stop();
            return Err(error.to_string());
        }
    };
    session.fade_capture_border(&source);
    let capture_feed = session.feed();
    if let Err(error) = start_session(
        app.clone(),
        settings.clone(),
        "PushFPS".into(),
        false,
        false,
        Some(capture_feed),
    )
    .await
    {
        output.stop();
        return Err(error);
    }
    let task = match tokio::task::spawn_blocking(move || {
        crate::pushfps::start_stream(task_output, session, width, height, fps, task_cancel)
    })
    .await
    {
        Ok(Ok(task)) => task,
        Ok(Err(error)) => {
            output.stop();
            let _ = session_control(app.clone(), "stop".into()).await;
            return Err(error);
        }
        Err(error) => {
            output.stop();
            let _ = session_control(app.clone(), "stop".into()).await;
            return Err(error.to_string());
        }
    };
    let crate::stream::StreamTask {
        cancel: task_cancel,
        handle: worker,
    } = task;
    let handle = if let Some(guard) = capture_guard {
        tokio::spawn(async move {
            let _capture_guard = guard;
            let _ = worker.await;
        })
    } else {
        worker
    };
    *current = Some(crate::stream::StreamTask {
        cancel: task_cancel,
        handle,
    });
    drop(current);
    if minimize_on_start {
        if let Some(main) = app.get_webview_window("main") {
            let _ = main.minimize();
        }
    }
    Ok(())
}

#[tauri::command]
async fn stop_stream(app: AppHandle) -> Result<(), String> {
    let state = app.state::<App>();
    if let Some(task) = state.stream.lock().await.take() {
        task.cancel.cancel();
        let _ = task.handle.await;
    }
    app.state::<crate::stream::StreamOutput>().stop();
    Ok(())
}

#[tauri::command]
fn stream_status(state: State<'_, crate::stream::StreamOutput>) -> crate::stream::StreamStatus {
    state.status()
}

#[tauri::command]
fn set_live_preview(state: State<'_, App>, enabled: bool) {
    state.preview.store(enabled, Ordering::Relaxed);
}

#[tauri::command]
fn list_profiles(state: State<'_, App>) -> Result<Vec<Profile>, String> {
    state.db.profiles()
}

#[tauri::command]
fn save_profile(state: State<'_, App>, mut profile: Profile) -> Result<(), String> {
    profile.updated_at = pipeline::now();
    profile.settings.upgrade_timing();
    profile.settings.active_profile_id = None;
    profile.validate()?;
    state.db.profile(&profile)
}

#[tauri::command]
fn delete_profile(state: State<'_, App>, id: String) -> Result<(), String> {
    state.db.delete_profile(&id)
}

#[tauri::command]
fn list_presets(state: State<'_, App>) -> Result<Vec<Preset>, String> {
    state.db.presets()
}

#[tauri::command]
fn global_overlay(state: State<'_, App>) -> Result<Overlay, String> {
    state.db.global_overlay()
}

#[tauri::command]
fn save_global_overlay(state: State<'_, App>, style: Overlay) -> Result<(), String> {
    Settings {
        overlay: style.clone(),
        ..Settings::default()
    }
    .validate()?;
    state.db.save_global_overlay(&style)
}

#[tauri::command]
fn rename_preset(state: State<'_, App>, old: String, name: String) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err("Enter a preset name of up to 60 characters.".into());
    }
    state.db.rename_preset(&old, name)
}

#[tauri::command]
fn save_preset(state: State<'_, App>, mut preset: Preset) -> Result<(), String> {
    preset.name = preset.name.trim().to_string();
    if preset.name.is_empty() || preset.name.chars().count() > 60 {
        return Err("Enter a preset name of up to 60 characters.".into());
    }
    Settings {
        overlay: preset.style.clone(),
        ..Settings::default()
    }
    .validate()?;
    state.db.save_preset(&preset)
}

#[tauri::command]
fn delete_preset(state: State<'_, App>, name: String) -> Result<(), String> {
    state.db.delete_preset(&name)
}

#[tauri::command]
fn history(
    state: State<'_, App>,
    search: String,
    game: String,
    limit: u32,
) -> Result<Vec<History>, String> {
    state.db.history(&search, &game, limit)
}

#[tauri::command]
fn clear_data(state: State<'_, App>, kind: String) -> Result<(), String> {
    state.db.clear(&kind)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceMetrics {
    cpu_percent: f32,
    memory_used: u64,
    memory_total: u64,
    gpus: Option<Vec<system::Gpu>>,
}

#[tauri::command]
async fn system_metrics(state: State<'_, App>) -> Result<DeviceMetrics, String> {
    let (values, gpus) = tokio::join!(
        async {
            let mut system = state.system.lock().await;
            system.refresh_cpu_usage();
            system.refresh_memory();
            (
                system.global_cpu_usage(),
                system.used_memory(),
                system.total_memory(),
            )
        },
        tokio::task::spawn_blocking(system::nvidia)
    );
    Ok(DeviceMetrics {
        cpu_percent: values.0,
        memory_used: values.1,
        memory_total: values.2,
        gpus: gpus.ok().flatten(),
    })
}

#[tauri::command]
async fn test_overlay(app: AppHandle, settings: Settings, demo: bool) -> Result<(), String> {
    let state = app.state::<App>();
    let session = state.running.lock().await;
    if session.as_ref().is_some_and(|r| !r.task.is_finished()) {
        return Err("Stop live translation before testing sample subtitles.".into());
    }
    let window = app
        .get_webview_window("main")
        .ok_or("Main window is unavailable.")?;
    let monitor = window
        .current_monitor()
        .map_err(|e| e.to_string())?
        .ok_or("The display is unavailable.")?;
    let position = monitor.position();
    let size = monitor.size();
    let bounds = capture::Bounds {
        x: position.x,
        y: position.y,
        width: size.width as i32,
        height: size.height as i32,
    };
    let chosen = settings.source.clone();
    let shared = settings.share_overlay && matches!(chosen, Some(Source::Window(_)));
    let bounds = if let Some(source) = chosen.as_ref() {
        match capture::floating_placement(source, false)? {
            capture::Placement::Visible(target)
                if demo
                    && settings.overlay.position()
                        == crate::display::settings::Position::Floating
                    && !settings.overlay.presentation.follow_window =>
            {
                target
            }
            _ => match capture::placement(source, false)? {
                capture::Placement::Visible(target) => target,
                capture::Placement::Hidden => {
                    return Err("Restore the selected application to test the overlay.".into());
                }
            },
        }
    } else {
        bounds
    };
    let preview = studio::preview(&state, settings, demo, !demo).await?;
    let mut caption = preview.caption;
    if caption.text.is_empty() {
        caption.text = "Mara: A híd már nem bírja sokáig.".into();
    }
    let timeout = caption.style.duration_ms;
    caption.cue_id = pipeline::now() as u64;
    caption.display_until = pipeline::now() + timeout as i64;
    // The timer belongs to this preview. Starting a session or another preview invalidates it.
    let token = state
        .overlay_preview
        .fetch_add(1, Ordering::SeqCst)
        .wrapping_add(1);
    overlay::prepare_capture(&app, shared).await?;
    overlay::present(&app, bounds, Some(caption));
    drop(session);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(timeout)).await;
        if app.state::<App>().overlay_preview.load(Ordering::SeqCst) == token {
            let _ = overlay::prepare_capture(&app, false).await;
        }
    });
    Ok(())
}

#[tauri::command]
async fn open_test_screen(app: AppHandle) -> Result<Source, String> {
    let window = match app.get_webview_window("test-screen") {
        Some(window) => {
            window.show().map_err(|e| e.to_string())?;
            window.set_focus().map_err(|e| e.to_string())?;
            window
        }
        None => WebviewWindowBuilder::new(
            &app,
            "test-screen",
            WebviewUrl::App("index.html?view=test".into()),
        )
        .title("LinguaPlay Subtitle Test")
        .inner_size(880.0, 540.0)
        .center()
        .build()
        .map_err(|e| e.to_string())?,
    };
    let handle = window.hwnd().map_err(|e| e.to_string())?.0 as usize;
    Ok(Source::Window(format!("{}:{handle}", std::process::id())))
}

pub async fn dispatch(app: AppHandle, action: &str) {
    let state = app.state::<App>();
    let result = match action {
        "quit" => {
            close_main(app.clone(), true).await;
            Ok(())
        }
        "edit" | "open" => {
            shortcuts::open(&app);
            if action == "edit" {
                let _ = app.emit_to("main", "navigate", "overlay");
            }
            Ok(())
        }
        "toggle" => {
            let running = state
                .running
                .lock()
                .await
                .as_ref()
                .is_some_and(|r| !r.task.is_finished());
            if running {
                session_control(app.clone(), "stop".into()).await
            } else {
                match state.db.settings() {
                    Ok(settings) => {
                        let game = state
                            .db
                            .active_profile(&settings)
                            .ok()
                            .flatten()
                            .map(|p| p.name)
                            .unwrap_or_default();
                        start_translation(app.clone(), settings, game).await
                    }
                    Err(error) => Err(error),
                }
            }
        }
        "manual" => {
            let running = state
                .running
                .lock()
                .await
                .as_ref()
                .is_some_and(|run| !run.task.is_finished());
            if running {
                session_control(app.clone(), action.into()).await
            } else {
                match state.db.settings() {
                    Ok(settings) => {
                        let game = state
                            .db
                            .active_profile(&settings)
                            .ok()
                            .flatten()
                            .map(|p| p.name)
                            .unwrap_or_default();
                        start_session(app.clone(), settings, game, true, true, None).await
                    }
                    Err(error) => Err(error),
                }
            }
        }
        action => session_control(app.clone(), action.into()).await,
    };
    if let Err(error) = result {
        let _ = app.emit_to("main", "notice", error);
    }
}

async fn detect_games(app: AppHandle) {
    let mut seen = HashSet::new();
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let state = app.state::<App>();
        let Ok(profiles) = state.db.profiles() else {
            continue;
        };
        let auto: Vec<_> = profiles
            .into_iter()
            .filter(|p| p.auto_start && !p.executable.is_empty())
            .collect();
        if auto.is_empty() {
            seen.clear();
            continue;
        }
        let Ok(windows) = targets().await else {
            continue;
        };
        let mut matched = HashSet::new();
        let mut next = None;
        for target in windows {
            let Source::Window(id) = &target.source else {
                continue;
            };
            if target.executable.is_empty() {
                continue;
            }
            if let Some(profile) = auto.iter().find(|p| {
                let exe = std::path::Path::new(&target.executable)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                target.executable.eq_ignore_ascii_case(&p.executable)
                    || exe.eq_ignore_ascii_case(&p.executable)
            }) {
                let key = (profile.id.clone(), id.clone());
                if next.is_none() && !seen.contains(&key) {
                    next = Some((profile.clone(), target.source));
                }
                matched.insert(key);
            }
        }
        seen = matched;
        if state
            .running
            .lock()
            .await
            .as_ref()
            .is_some_and(|r| !r.task.is_finished())
        {
            continue;
        }
        if let Some((profile, source)) = next {
            let mut settings = profile.settings;
            settings.share_overlay = state.db.settings().is_ok_and(|prefs| prefs.share_overlay);
            settings.active_profile_id = Some(profile.id);
            settings.source = Some(source);
            if let Err(error) = start_translation(app.clone(), settings, profile.name).await {
                let _ = app.emit_to("main", "notice", error);
            }
        }
    }
}

pub fn run() {
    let result = tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .level(log::LevelFilter::Info)
                .build(),
        )
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            app.manage(crate::updates::Updates::default());
            if let Ok(folder) = app.path().resource_dir() {
                let bundled = folder.join("ai");
                #[cfg(debug_assertions)]
                let bundled = if bundled.is_dir() {
                    bundled
                } else {
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ai")
                };
                crate::display::ai::set_resources(bundled);
            }
            #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
            let smoke_dir = smoke::data_dir();
            #[cfg(not(any(debug_assertions, feature = "desktop-smoke")))]
            let smoke_dir: Option<std::path::PathBuf> = None;
            let smoke_mode = smoke_dir.is_some();
            let folder = smoke_dir.unwrap_or(app.path().app_data_dir()?);
            std::fs::create_dir_all(&folder).map_err(|error| {
                std::io::Error::other(format!(
                    "Could not create app data directory {}: {error}",
                    folder.display()
                ))
            })?;
            let db_path = folder.join("linguaplay.sqlite3");
            let db = Database::open(&db_path).map_err(|error| {
                std::io::Error::other(format!(
                    "Could not open LinguaPlay database {}: {error}",
                    db_path.display()
                ))
            })?;
            let settings = db.settings()?;
            app.manage(App {
                db: Arc::new(db),
                ollama: Ollama::new()?,
                cloud_client: cloud::client()?,
                running: Mutex::new(None),
                capture_tool: Mutex::new(()),
                studio: Mutex::new(studio::Studio::default()),
                download: Mutex::new(None),
                preview: Arc::new(AtomicBool::new(false)),
                system: Mutex::new(sysinfo::System::new()),
                shortcut_errors: std::sync::Mutex::new(Vec::new()),
                settings_write: Mutex::new(()),
                close_pending: Mutex::new(None),
                ollama_start: Mutex::new(()),
                stream: Mutex::new(None),
                overlay_preview: std::sync::atomic::AtomicU64::new(0),
            });
            app.manage(crate::stream::StreamOutput::default());
            overlay::setup(app.handle())?;
            #[cfg(any(debug_assertions, feature = "desktop-smoke"))]
            if smoke_mode {
                tauri::async_runtime::spawn(smoke::run(app.handle().clone()));
                return Ok(());
            }
            let _ = smoke_mode;
            shortcuts::tray(app.handle())?;
            let errors = shortcuts::register(app.handle(), &settings.hotkeys);
            if !errors.is_empty() {
                log::warn!("Global shortcut registration: {}", errors.join(", "));
            }
            *app.state::<App>()
                .shortcut_errors
                .lock()
                .map_err(|e| e.to_string())? = errors;
            tauri::async_runtime::spawn(detect_games(app.handle().clone()));
            if !std::env::args_os().any(|arg| arg == "--tray") {
                if let Some(main) = app.get_webview_window("main") {
                    main.show()?;
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                tauri::async_runtime::spawn(close_main(window.app_handle().clone(), false));
            }
        })
        .invoke_handler(tauri::generate_handler![
            load_settings,
            save_settings,
            close_settings_saved,
            crate::updates::update_status,
            crate::updates::check_update,
            crate::updates::download_update,
            install_update,
            targets,
            ocr_languages,
            capture_preview,
            list_models,
            ollama_installed,
            start_ollama,
            install_ollama,
            cloud_key_status,
            update_cloud_key,
            test_translation,
            pull_model,
            cancel_download,
            delete_model,
            start_translation,
            translation_status,
            session_control,
            start_stream,
            start_pushfps_stream,
            stop_stream,
            stream_status,
            apply_overlay_style,
            set_live_preview,
            list_profiles,
            save_profile,
            delete_profile,
            history,
            clear_data,
            system_metrics,
            test_overlay,
            studio::studio_preview,
            rename_preset,
            global_overlay,
            save_global_overlay,
            open_test_screen,
            crate::diagnostics::diagnostics,
            crate::overlay::caption_rendered,
            crate::overlay::caption_snapshot,
            crate::overlay::obs_browser_source_url,
            list_presets,
            save_preset,
            delete_preset
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("LinguaPlay startup failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod session_region_tests {
    use super::*;

    #[test]
    fn one_shot_translation_scans_the_entire_selected_source() {
        assert_eq!(
            session_capture_region(Region::default(), true),
            Region {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            }
        );
    }

    #[test]
    fn continuous_translation_keeps_its_configured_subtitle_region() {
        let selected = Region {
            x: 0.12,
            y: 0.7,
            width: 0.76,
            height: 0.25,
        };
        assert_eq!(session_capture_region(selected, false), selected);
    }
}
