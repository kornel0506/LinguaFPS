use std::collections::{BTreeMap, HashSet};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

pub fn register(app: &AppHandle, bindings: &BTreeMap<String, String>) -> Vec<String> {
    let global = app.global_shortcut();
    if let Err(e) = global.unregister_all() {
        return vec![e.to_string()];
    }
    let mut errors = Vec::new();
    let mut used = HashSet::new();
    for (action, binding) in bindings {
        if binding.trim().is_empty() {
            continue;
        }
        if ![
            "toggle", "pause", "overlay", "original", "edit", "manual", "open", "cycle",
        ]
        .contains(&action.as_str())
        {
            continue;
        }
        let Ok(shortcut) = binding.parse::<Shortcut>() else {
            errors.push(format!("{binding}: invalid shortcut"));
            continue;
        };
        if !used.insert(shortcut.id()) {
            errors.push(format!("{binding}: assigned twice"));
            continue;
        }
        let action = action.clone();
        if let Err(error) = global.on_shortcut(shortcut, move |app, _, event| {
            if event.state() == ShortcutState::Pressed {
                let app = app.clone();
                let action = action.clone();
                tauri::async_runtime::spawn(async move {
                    crate::commands::dispatch(app, &action).await;
                });
            }
        }) {
            errors.push(format!("{binding}: {error}"));
        }
    }
    errors
}

pub fn tray(app: &AppHandle) -> tauri::Result<()> {
    use tauri::{
        menu::{Menu, MenuItem},
        tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    };
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "open", "Open LinguaPlay", true, None::<&str>)?,
            &MenuItem::with_id(
                app,
                "toggle",
                "Start / stop translation",
                true,
                None::<&str>,
            )?,
            &MenuItem::with_id(app, "pause", "Pause / resume", true, None::<&str>)?,
            &MenuItem::with_id(app, "overlay", "Show / hide overlay", true, None::<&str>)?,
            &MenuItem::with_id(app, "quit", "Quit LinguaPlay", true, None::<&str>)?,
        ],
    )?;
    let mut builder = TrayIconBuilder::with_id("linguaplay")
        .menu(&menu)
        .tooltip("LinguaPlay")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let app = app.clone();
            let id = event.id().as_ref().to_string();
            tauri::async_runtime::spawn(async move {
                crate::commands::dispatch(app, &id).await;
            });
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                open(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

pub fn open(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
