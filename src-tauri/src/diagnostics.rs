use crate::native::capture;
use serde::Serialize;
use tauri::{AppHandle, Manager};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    app_version: String,
    windows_version: Option<String>,
    capture_available: bool,
    ocr_languages: Vec<String>,
    target_count: usize,
    data_path: String,
    log_path: String,
}

#[tauri::command]
pub async fn diagnostics(app: AppHandle) -> Result<Report, String> {
    let data_path = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let log_path = app
        .path()
        .app_log_dir()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let app_version = app.package_info().version.to_string();
    tokio::task::spawn_blocking(move || {
        Ok(Report {
            app_version,
            windows_version: sysinfo::System::long_os_version(),
            capture_available:
                windows_capture::graphics_capture_api::GraphicsCaptureApi::is_supported()
                    .unwrap_or(false),
            ocr_languages: crate::native::ocr::languages()?,
            target_count: capture::targets()?.len(),
            data_path,
            log_path,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
