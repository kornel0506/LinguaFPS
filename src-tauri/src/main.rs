#![cfg_attr(
    not(any(debug_assertions, feature = "desktop-smoke")),
    windows_subsystem = "windows"
)]
mod cloud;
mod commands;
mod config;
mod db;
mod diagnostics;
mod display;
mod native;
mod ollama;
mod overlay;
mod pipeline;
mod preprocess;
#[cfg(windows)]
mod pushfps;
#[cfg(windows)]
mod pushfps_compositor;
mod shortcuts;
mod stream;
mod subtitle;
mod updates;
#[cfg(windows)]
mod translation_worker;

fn main() {
    #[cfg(windows)]
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--translation-worker") {
        std::process::exit(translation_worker::run());
    }
    commands::run();
}
