use std::time::{Duration, Instant};

use reqwest::Url;
use serde::Serialize;
use tauri::{AppHandle, Manager, State, ipc::Channel};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

const FEED_SUFFIX: &str = "/releases/latest/download/latest.json";
const NOT_CONFIGURED: &str = "Updates are not configured for this build.";
const BUSY: &str = "An update operation is already running.";
const CHECK_AGAIN: &str = "Check for updates again.";

#[derive(Default)]
pub(crate) struct Updates(Mutex<Option<PendingUpdate>>);

struct PendingUpdate {
    release: Update,
    installer: Option<Vec<u8>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateStatus {
    version: String,
    configured: bool,
}

#[derive(Serialize)]
pub(crate) struct UpdateDetails {
    version: String,
    notes: String,
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct DownloadProgress {
    downloaded: u64,
    total: Option<u64>,
}

fn github_path(url: &Url) -> Option<&str> {
    (url.scheme() == "https"
        && url.host_str() == Some("github.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url.path())
}

fn release_repository(endpoint: &Url) -> Option<&str> {
    let repository = github_path(endpoint)?.strip_suffix(FEED_SUFFIX)?;
    let mut names = repository.strip_prefix('/')?.split('/');
    let valid = |part: &str| {
        !part.is_empty()
            && !matches!(part, "." | "..")
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    (valid(names.next()?) && valid(names.next()?) && names.next().is_none()).then_some(repository)
}

fn installer_belongs_to_release(repository: &str, version: &str, url: &Url) -> bool {
    let prefix = format!("{repository}/releases/download/v{version}/");
    github_path(url)
        .and_then(|path| path.strip_prefix(&prefix))
        .is_some_and(|name| !name.contains('/') && name.ends_with("-setup.exe"))
}

fn configured_repository(app: &AppHandle) -> Option<String> {
    let config = app.config().plugins.0.get("updater")?;
    config["pubkey"]
        .as_str()
        .filter(|key| !key.trim().is_empty())?;
    let endpoints = config["endpoints"].as_array()?;
    if endpoints.len() != 1 {
        return None;
    }
    let endpoint = Url::parse(endpoints.first()?.as_str()?).ok()?;
    Some(release_repository(&endpoint)?.into())
}

#[tauri::command]
pub(crate) fn update_status(app: AppHandle) -> UpdateStatus {
    UpdateStatus {
        version: app.package_info().version.to_string(),
        configured: configured_repository(&app).is_some(),
    }
}

#[tauri::command]
pub(crate) async fn check_update(
    app: AppHandle,
    state: State<'_, Updates>,
) -> Result<Option<UpdateDetails>, String> {
    let repository = configured_repository(&app).ok_or(NOT_CONFIGURED)?;
    let mut pending = state.0.try_lock().map_err(|_| BUSY)?;
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|error| {
            log::warn!("Could not initialize the updater: {error}");
            NOT_CONFIGURED
        })?;
    let Some(release) = updater.check().await.map_err(|error| {
        log::warn!("GitHub update check: {error}");
        "Could not check GitHub for updates."
    })?
    else {
        *pending = None;
        return Ok(None);
    };
    if !installer_belongs_to_release(&repository, &release.version, &release.download_url) {
        return Err("The update installer is outside the configured GitHub release.".into());
    }
    let details = UpdateDetails {
        version: release.version.clone(),
        notes: release
            .body
            .as_deref()
            .unwrap_or_default()
            .chars()
            .take(16_000)
            .collect(),
    };
    *pending = Some(PendingUpdate {
        release,
        installer: None,
    });
    Ok(Some(details))
}

#[tauri::command]
pub(crate) async fn download_update(
    state: State<'_, Updates>,
    version: String,
    progress: Channel<DownloadProgress>,
) -> Result<(), String> {
    let mut state = state.0.try_lock().map_err(|_| BUSY)?;
    let pending = state
        .as_mut()
        .filter(|pending| pending.release.version == version)
        .ok_or(CHECK_AGAIN)?;
    if pending.installer.is_some() {
        return Ok(());
    }
    let mut last_report = None;
    let mut downloaded = 0u64;
    let mut release = pending.release.clone();
    release.timeout = Some(Duration::from_secs(300));
    let installer = release
        .download(
            |length, total| {
                downloaded += length as u64;
                let now = Instant::now();
                if last_report
                    .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(150))
                    || total == Some(downloaded)
                {
                    let _ = progress.send(DownloadProgress { downloaded, total });
                    last_report = Some(now);
                }
            },
            || {},
        )
        .await
        .map_err(|error| {
            log::warn!("Update download or verification failed: {error}");
            "The update could not be downloaded or verified."
        })?;
    pending.installer = Some(installer);
    Ok(())
}

pub(crate) async fn install(
    app: &AppHandle,
    version: &str,
    prepare: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    let updates = app.state::<Updates>();
    let state = updates.0.try_lock().map_err(|_| BUSY)?;
    let pending = state
        .as_ref()
        .filter(|pending| pending.release.version == version)
        .ok_or(CHECK_AGAIN)?;
    let installer = pending.installer.as_deref().ok_or(CHECK_AGAIN)?;
    prepare.await;
    // On Windows the NSIS updater exits this process and restarts it after installation.
    pending.release.install(installer).map_err(|error| {
        log::warn!("Update installation failed: {error}");
        "The update installer could not be started."
    })?;
    #[cfg(not(windows))]
    app.restart();
    #[cfg(windows)]
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_matching_github_release_installer() {
        let feed =
            Url::parse("https://github.com/owner/game-tool/releases/latest/download/latest.json")
                .unwrap();
        let repo = release_repository(&feed).unwrap();
        for (url, expected) in [
            (
                "https://github.com/owner/game-tool/releases/download/v0.2.25/LinguaPlay_0.2.25_x64-setup.exe",
                true,
            ),
            (
                "http://github.com/owner/game-tool/releases/download/v0.2.25/LinguaPlay_0.2.25_x64-setup.exe",
                false,
            ),
            (
                "https://github.com/other/game-tool/releases/download/v0.2.25/LinguaPlay_0.2.25_x64-setup.exe",
                false,
            ),
            (
                "https://github.com/owner/game-tool/releases/download/v0.2.24/LinguaPlay_0.2.24_x64-setup.exe",
                false,
            ),
            (
                "https://github.com/owner/game-tool/releases/download/v0.2.25/LinguaPlay_0.2.25_x64-setup.exe?other=true",
                false,
            ),
        ] {
            assert_eq!(
                installer_belongs_to_release(repo, "0.2.25", &Url::parse(url).unwrap()),
                expected
            );
        }
    }

    #[test]
    #[ignore = "uses a disposable Tauri-signed manifest and installer"]
    fn verifies_a_signed_release_and_rejects_tampering() {
        let fixture = std::path::PathBuf::from(
            std::env::var_os("LINGUAPLAY_UPDATE_FIXTURE")
                .expect("set the signed fixture directory"),
        );
        let pubkey = std::fs::read_to_string(fixture.join("test.key.pub")).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixture.join("latest.json")).unwrap()).unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().plugins.0.insert("updater".into(), serde_json::json!({
            "pubkey": pubkey.trim(),
            "endpoints": ["https://github.com/example/linguaplay/releases/latest/download/latest.json"],
            "requireSignedVersion": true,
        }));
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .unwrap();
        let updater = app
            .updater_builder()
            .target("windows-x86_64")
            .build()
            .unwrap();
        let release = updater.restore_update(manifest.clone()).unwrap().unwrap();
        assert_eq!(release.body.as_deref(), Some("Local release validation"));
        let installer =
            std::fs::read(fixture.join(format!("LinguaPlay_{}_x64-setup.exe", release.version)))
                .unwrap();
        release.verify(&installer).unwrap();
        assert!(release.install(b"tampered").is_err());
        let mut wrong = manifest;
        wrong["version"] = serde_json::json!("99.0.0");
        let wrong_release = updater.restore_update(wrong).unwrap().unwrap();
        assert!(wrong_release.verify(&installer).is_err());
    }
}
