use super::{App, session_control, start_session};
use crate::{
    config::{Region, Settings, Source},
    native::capture::{self, Placement},
    overlay,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("LINGUAPLAY_SMOKE_DIR").map(PathBuf::from)
}

pub async fn run(app: AppHandle) {
    let result = run_fixture(&app).await;
    let _ = session_control(app.clone(), "stop".into()).await;
    match result {
        Ok(()) => app.exit(0),
        Err(error) => {
            eprintln!("Desktop smoke failed: {error}");
            app.exit(1);
        }
    }
}

async fn run_fixture(app: &AppHandle) -> Result<(), String> {
    if std::env::var_os("LINGUAPLAY_SMOKE_PUSHFPS").is_some() {
        return pushfps_pipeline(app).await;
    }
    if std::env::var_os("LINGUAPLAY_SMOKE_STREAM").is_some() {
        return stream_capture_performance(app).await;
    }
    if std::env::var_os("LINGUAPLAY_SMOKE_UPDATES").is_some() {
        return upgrade_preferences(app).await;
    }
    if std::env::var_os("LINGUAPLAY_SMOKE_BORDER").is_some() {
        return window_border(app).await;
    }
    if std::env::var_os("LINGUAPLAY_SMOKE_ALIGN").is_some() {
        return keeps_translation_on_source(app).await;
    }
    if std::env::var_os("LINGUAPLAY_SMOKE_SHARING").is_some() {
        return shared_overlay(app).await;
    }
    if std::env::var_os("LINGUAPLAY_SMOKE_CLOUD").is_some() {
        return cloud_preferences(app).await;
    }
    if let Ok(endpoint) = std::env::var("LINGUAPLAY_SMOKE_HOME") {
        return home_preferences(app, endpoint).await;
    }
    let all = std::env::var_os("LINGUAPLAY_SMOKE_MODES").is_some();
    let gaussian_blur = std::env::var_os("LINGUAPLAY_SMOKE_BLUR").is_some();
    let robbery = std::env::var("LINGUAPLAY_SMOKE_ROBBERY").ok();
    let match_style = std::env::var_os("LINGUAPLAY_SMOKE_MATCH_STYLE").is_some();
    let duplicates = std::env::var_os("LINGUAPLAY_SMOKE_DUPLICATES").is_some();
    let phone = std::env::var_os("LINGUAPLAY_SMOKE_PHONE").is_some();
    let crowd = std::env::var_os("LINGUAPLAY_SMOKE_CROWD").is_some();
    let entry = std::env::var_os("LINGUAPLAY_SMOKE_ENTRY").is_some();
    let hold = std::env::var_os("LINGUAPLAY_SMOKE_HOLD").is_some();
    let objective = std::env::var_os("LINGUAPLAY_SMOKE_OBJECTIVE").is_some();
    let reading = std::env::var_os("LINGUAPLAY_SMOKE_READING").is_some();
    let neural = std::env::var_os("LINGUAPLAY_SMOKE_AI").is_some();
    let words = std::env::var_os("LINGUAPLAY_SMOKE_WORDS").is_some();
    let stable = std::env::var_os("LINGUAPLAY_SMOKE_STABLE").is_some() || words;
    let measure = neural || std::env::var_os("LINGUAPLAY_SMOKE_FPS").is_some();
    let (url, base) = if robbery.is_some() {
        (
            "index.html?view=test&motion=1&robbery=1",
            Region {
                x: 0.05,
                y: 0.47,
                width: 0.90,
                height: 0.51,
            },
        )
    } else if match_style {
        (
            "index.html?view=test&motion=1&objective=1&hud=1",
            Region::default(),
        )
    } else if objective {
        (
            "index.html?view=test&motion=1&objective=1",
            Region::default(),
        )
    } else if hold {
        ("index.html?view=test&motion=1&hold=1", Region::default())
    } else if stable {
        (
            "index.html?view=test&motion=1&entry=1&fast=1",
            Region::default(),
        )
    } else if entry || reading {
        ("index.html?view=test&motion=1&entry=1", Region::default())
    } else if crowd {
        ("index.html?view=test&motion=1&crowd=1", Region::default())
    } else if duplicates || phone {
        ("index.html?view=test&motion=1", Region::default())
    } else if measure {
        ("index.html?view=test&fast=1", Region::default())
    } else if all {
        (
            "index.html?view=test&cycle=750&motion=1&hud=1",
            Region {
                x: 0.04,
                y: 0.10,
                width: 0.92,
                height: 0.88,
            },
        )
    } else {
        ("index.html?view=test&cycle=750&motion=1", Region::default())
    };
    let fixture = WebviewWindowBuilder::new(app, "test-screen", WebviewUrl::App(url.into()))
        .title("LinguaPlay Subtitle Test")
        .inner_size(880.0, 540.0)
        .center()
        .build()
        .map_err(|error| error.to_string())?;

    let monitor = std::env::var("LINGUAPLAY_SMOKE_SOURCE").as_deref() == Ok("monitor");
    let (source, region) = fixture_source(&fixture, base, monitor)?;

    fixture.set_focus().map_err(|error| error.to_string())?;
    if match_style {
        set_style_fixture(
            &fixture,
            "Mara: We should leave before the guards catch us.",
        )?;
    }
    let mut settings = Settings {
        source: Some(source),
        model: if objective || reading {
            "qwen3.5:9b"
        } else {
            "qwen3:4b"
        }
        .into(),
        region,
        interval_ms: 80,
        overlay: crate::config::Overlay {
            mode: "reconstruct".into(),
            duration_ms: if hold {
                1500
            } else if measure {
                60000
            } else {
                crate::config::Overlay::default().duration_ms
            },
            ..Default::default()
        },
        ..Settings::default()
    };
    if let Some(mode) = robbery.as_deref() {
        settings.overlay.mode = match mode {
            "black" => "solid",
            "blur" => "blur",
            _ => return Err("Unknown robbery test mode.".into()),
        }
        .into();
    } else if match_style {
        settings.overlay.presentation.style_mode = crate::display::settings::StyleMode::Automatic;
        settings.overlay.presentation.style_ms = 300;
    } else if gaussian_blur {
        settings.overlay.mode = "blur".into();
        settings.overlay.presentation.caption_background = Some(true);
    } else if neural {
        settings.overlay.presentation.algorithm = crate::display::settings::Inpaint::Neural;
    } else if stable {
        settings.overlay.presentation.algorithm = crate::display::settings::Inpaint::Diffusion;
        settings.overlay.presentation.full_line_mask = !words;
        settings.overlay.presentation.quality = 3;
    }
    start_session(app.clone(), settings, "Desktop smoke".into(), false, true, None).await?;
    if let Some(mode) = robbery.as_deref() {
        return robbery_objective(app, &fixture, mode).await;
    }
    if match_style {
        return verifies_game_style(app, &fixture).await;
    }
    if gaussian_blur {
        let started = Instant::now();
        while !overlay::verified_mode(app, "blur") {
            if started.elapsed() > Duration::from_secs(22) {
                return Err("The Gaussian blur did not paint its image patch.".into());
            }
            tokio::time::sleep(Duration::from_millis(70)).await;
        }
        println!("The native overlay painted Gaussian blur even with translation shading enabled.");
        return Ok(());
    }
    if stable {
        covers_new_caption(app, &fixture).await?;
        return holds_cover_through_moving_background(app, &fixture, words).await;
    }
    if objective {
        return preserves_mission_prompt(app, &fixture).await;
    }
    if reading {
        return holds_a_short_cue_for_reading(app, &fixture).await;
    }
    if hold {
        return holds_until_source_disappears(app, &fixture).await;
    }
    if entry {
        return covers_new_caption(app, &fixture).await;
    }
    if duplicates {
        return deduplicates_unstable_ocr(app, &fixture).await;
    }
    if phone {
        return rejects_phone_panel(app, &fixture).await;
    }
    if crowd {
        return crowded_dialogue(app, &fixture).await;
    }
    if neural {
        return measure_ai(app).await;
    }
    if measure {
        return measure_reconstruction(app).await;
    }
    if all {
        all_modes(app).await?;
        moving_labels(app, &fixture).await?;
        subtitle_dropout(app, &fixture).await?;
        focus_switch(app, &fixture).await?;
        recover_moved_dialogue(app, &fixture).await?;
        let rows = app.state::<App>().db.history("", "Desktop smoke", 100)?;
        if rows.iter().any(|row| {
            let text = row.source.to_ascii_lowercase();
            text.contains("silver sword")
                || text.contains("inventory relic")
                || text.contains("forgotten kingdom")
        }) {
            return Err("A game item label was recorded as dialogue.".into());
        }
        println!("Foreground item labels never entered the translation history.");
        return Ok(());
    }
    fixture.eval("const auto = document.querySelector('.test-controls input'); if (auto.checked) auto.click();")
        .map_err(|error|error.to_string())?;
    let timer = Instant::now();
    let mut advance_at = timer + Duration::from_secs(2);
    loop {
        tokio::time::sleep(Duration::from_millis(150)).await;
        if Instant::now() >= advance_at {
            fixture
                .eval("document.querySelector('.test-controls button').click();")
                .map_err(|error| error.to_string())?;
            advance_at += Duration::from_millis(750);
        }
        let count = overlay::rendered_count(app);
        let rows = app.state::<App>().db.history("", "Desktop smoke", 10)?;
        let (pairs, changes) = overlay::stable_layout_pairs(app);
        if changes > 0 {
            return Err(
                "The visible text position changed between captions in the same lane.".into(),
            );
        }
        if count >= 3
            && pairs >= 2
            && rows
                .iter()
                .map(|row| &row.source)
                .collect::<std::collections::HashSet<_>>()
                .len()
                >= 3
        {
            println!(
                "Desktop smoke passed: {} overlaid captions, {} translations, {:?}, {} capture.",
                count,
                rows.len(),
                timer.elapsed(),
                if monitor { "monitor" } else { "window" }
            );
            println!("Visible alignment stayed fixed across {pairs} caption transitions.");
            return recover_moved_dialogue(app, &fixture).await;
        }
        if timer.elapsed() >= Duration::from_secs(30) {
            return Err(format!(
                "{} rendered captions, {} history rows.",
                count,
                rows.len()
            ));
        }
    }
}

async fn pushfps_pipeline(app: &AppHandle) -> Result<(), String> {
    // Test the production WGC, OCR, Ollama and PushFPS entry point together.
    let fixture = WebviewWindowBuilder::new(
        app,
        "test-screen",
        WebviewUrl::App("index.html?view=test&motion=1&fast=1&cycle=6000".into()),
    )
    .title("LinguaPlay PushFPS Test")
    .inner_size(1280.0, 720.0)
    .center()
    .build()
    .map_err(|error| error.to_string())?;
    let (source, region) = fixture_source(&fixture, Region::default(), false)?;
    fixture.set_focus().map_err(|error| error.to_string())?;
    let model = std::env::var("LINGUAPLAY_SMOKE_MODEL").unwrap_or_else(|_| "qwen3:4b".into());
    let mut settings = Settings {
        source: Some(source.clone()),
        region,
        model,
        endpoint: std::env::var("LINGUAPLAY_SMOKE_OLLAMA")
            .unwrap_or_else(|_| Settings::default().endpoint),
        interval_ms: 80,
        ..Settings::default()
    };
    settings.stream.source = Some(source);
    settings.stream.width = 2560;
    settings.stream.height = 1440;
    settings.stream.fps = 60;
    settings.stream.removal = "blur".into();
    settings.stream.minimize_on_start = false;
    super::start_pushfps_stream(app.clone(), app.state::<App>(), settings).await?;
    let output = app.state::<crate::stream::StreamOutput>();
    let start = Instant::now();
    let mut saw_caption = false;
    while start.elapsed() < Duration::from_secs(22) {
        let report_at = Instant::now() + Duration::from_secs(1);
        while !saw_caption && Instant::now() < report_at {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Some(packet) = output.latest_direct_packet()? {
                saw_caption = packet.metadata.overlay.caption.as_ref().is_some_and(|caption| {
                    !caption.text.trim().is_empty()
                        && (caption.display_until <= 0
                            || caption.display_until >= packet.metadata.timestamp)
                });
            }
        }
        tokio::time::sleep_until(report_at.into()).await;
        let status = output.status();
        println!(
            "PushFPS smoke: capture={:.1} published={:.1} compositeMs={:.2} captureToOutputMs={:.2} captionSeen={}",
            status.capture_fps, status.fps, status.composite_ms, status.capture_to_output_ms, saw_caption
        );
    }
    super::stop_stream(app.clone()).await?;
    if saw_caption {
        Ok(())
    } else {
        Err("No translated caption reached the PushFPS compositor during the smoke test.".into())
    }
}

async fn stream_capture_performance(app: &AppHandle) -> Result<(), String> {
    let source = if let Ok(title) = std::env::var("LINGUAPLAY_SMOKE_WINDOW_TITLE") {
        capture::targets()?
            .into_iter()
            .find(|target| target.name == title)
            .map(|target| target.source)
            .ok_or_else(|| format!("Capture fixture window '{title}' was not found."))?
    } else {
        let fixture = WebviewWindowBuilder::new(
            app,
            "test-screen",
            WebviewUrl::App("index.html?view=test&fast=1".into()),
        )
        .title("LinguaPlay Subtitle Test")
        .inner_size(1280.0, 720.0)
        .center()
        .build()
        .map_err(|error| error.to_string())?;
        fixture.set_focus().map_err(|error| error.to_string())?;
        let monitor = std::env::var("LINGUAPLAY_SMOKE_SOURCE").as_deref() == Ok("monitor");
        fixture_source(&fixture, Region::default(), monitor)?.0
    };
    let output = app.state::<crate::stream::StreamOutput>().inner().clone();
    output.begin(crate::stream::StreamSettings {
        enabled: true,
        source: Some(source.clone()),
        capture_region: Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
        width: 1280,
        height: 720,
        fps: 30,
        delay_ms: 0,
        quality: 72,
        removal: "keep".into(),
        audio_delay_ms: 0,
        minimize_on_start: false,
    })?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let task = crate::stream::start_capture(
        output.clone(),
        source,
        Region {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
        30,
        cancel.clone(),
    )?;
    let start = Instant::now();
    let mut last = -1;
    let mut unique_frames = 0u32;
    while start.elapsed() < Duration::from_secs(8) {
        if let Some(packet) = output.frame_packet(last)? {
            last = packet.metadata.timestamp;
            unique_frames += 1;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    cancel.cancel();
    let _ = task.handle.await;
    let status = output.status();
    println!(
        "WGC Stream: {} unique frames in {:.2}s ({:.1} delivered FPS); capture {:.1} FPS; processing {:.2} ms (readback {:.2}, resize {:.2}, RGBA {:.2}); average payload {} KB.",
        unique_frames,
        start.elapsed().as_secs_f64(),
        status.fps,
        status.capture_fps,
        status.processing_ms,
        status.capture_copy_ms,
        status.resize_ms,
        status.pack_ms,
        status.frame_bytes / 1024,
    );
    output.stop();
    if unique_frames < 180 || status.fps < 25.0 {
        return Err("The real Windows Graphics Capture stream did not sustain 25 unique FPS in the 30 FPS test.".into());
    }
    Ok(())
}

async fn upgrade_preferences(app: &AppHandle) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or("No settings window.")?;
    main.show().map_err(|error| error.to_string())?;
    main.eval(
        r#"
        (() => {
          let opened = false;
          const timer = setInterval(() => {
            if (!opened) {
              const settings = [...document.querySelectorAll('.navigation button')]
                .find(button => button.textContent.trim() === 'Settings');
              if (!settings) return;
              opened = true;
              settings.click();
            }
            const card = document.querySelector('.update-card');
            const toggle = card?.querySelector('input[type=checkbox]');
            const check = card?.querySelector('button');
            if (!toggle?.checked || !check?.disabled || !card.textContent.includes('v__LINGUAPLAY_VERSION__')
                || !card.textContent.includes('Updates are not configured for this build.')) return;
            clearInterval(timer);
            toggle.click();
          }, 70);
        })()
    "#
        .replace("__LINGUAPLAY_VERSION__", &app.package_info().version.to_string()),
    )
    .map_err(|error| error.to_string())?;
    let started = Instant::now();
    loop {
        let saved = app.state::<App>().db.settings()?;
        if !saved.auto_check_updates {
            println!(
                "The Settings page showed the installed version and saved the automatic update preference."
            );
            return Ok(());
        }
        if started.elapsed() > Duration::from_secs(8) {
            return Err("The app update controls did not load or autosave.".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn robbery_objective(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
    mode: &str,
) -> Result<(), String> {
    tokio::time::sleep(Duration::from_millis(1000)).await;
    if overlay::first_cover_paint(app).is_some() || overlay::rendered_count(app) != 0 {
        return Err("The objective alone activated the overlay.".into());
    }
    let start = Instant::now();
    fixture
        .eval(
            r#"document.querySelector('.test-line').textContent =
        "Jason: This is a robbery,\ndo everything we say and nobody'll get hurt!";"#,
        )
        .map_err(|error| error.to_string())?;
    let cover = loop {
        if let Some(paint) = overlay::first_cover_paint(app) {
            break paint;
        }
        if start.elapsed() > Duration::from_millis(1450) {
            return Err(format!(
                "{mode} did not cover the dialogue promptly before translation."
            ));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    loop {
        if overlay::source_is_rendered(app, "this is a robbery")
            && overlay::source_is_rendered(app, "get hurt")
            && overlay::objective_is_protected(app)
            && overlay::current_painted_span(app)
                .is_some_and(|[top, bottom]| (0.54..0.68).contains(&top) && bottom < 0.86)
        {
            break;
        }
        if start.elapsed() > Duration::from_secs(12) {
            return Err(format!(
                "{mode} did not place both translated rows above the untouched mission prompt."
            ));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let shown = start.elapsed();
    fixture
        .eval("document.querySelector('.test-line').textContent = '';")
        .map_err(|error| error.to_string())?;
    tokio::time::sleep(Duration::from_millis(1450)).await;
    fixture
        .eval(
            r#"(() => {
                const line = document.querySelector('.test-line');
                line.textContent = 'zxq';
                setTimeout(() => { line.textContent = ''; }, 95);
            })();"#,
        )
        .map_err(|error| error.to_string())?;
    tokio::time::sleep(Duration::from_millis(1250)).await;
    let rows = app.state::<App>().db.history("", "Desktop smoke", 20)?;
    if rows
        .iter()
        .any(|row| row.source.to_ascii_lowercase().contains("diner"))
        || overlay::source_is_rendered(app, "rob the diner")
    {
        return Err("The mission prompt was translated after dialogue disappeared.".into());
    }
    if rows
        .iter()
        .any(|row| row.source.eq_ignore_ascii_case("zxq"))
        || overlay::source_is_rendered(app, "zxq")
    {
        return Err("A brief OCR fragment was displayed after dialogue disappeared.".into());
    }
    println!(
        "{mode}: cover painted after {} ms and both dialogue rows translated after {} ms. The mission prompt was preserved throughout and the brief fragment was skipped.",
        cover.saturating_duration_since(start).as_millis(),
        shown.as_millis()
    );
    Ok(())
}

async fn preserves_mission_prompt(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !(overlay::source_is_rendered(app, "the guards catch us")
        && overlay::objective_is_protected(app))
    {
        if Instant::now() >= deadline {
            return Err("The dialogue did not render with its mission prompt protected.".into());
        }
        tokio::time::sleep(Duration::from_millis(35)).await;
    }
    let changed = Instant::now();
    fixture
        .eval("document.querySelector('.test-line').textContent = 'Merrin: I got your back, bro.';")
        .map_err(|error| error.to_string())?;
    while !(overlay::source_is_rendered(app, "i got your back")
        && overlay::objective_is_protected(app))
    {
        if changed.elapsed() > Duration::from_millis(3900) {
            return Err(
                "The newer cue did not render after the previous caption's reading time.".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let latency = changed.elapsed().as_millis();
    fixture
        .eval("document.querySelector('.test-line').textContent = '';")
        .map_err(|error| error.to_string())?;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let rows = app.state::<App>().db.history("", "Desktop smoke", 20)?;
    if overlay::source_is_rendered(app, "delights")
        || rows.len() != 2
        || rows
            .iter()
            .any(|row| row.source.to_lowercase().contains("delight"))
    {
        return Err("The mission prompt was submitted as dialogue.".into());
    }
    println!(
        "Mission HUD preserved, Qwen 3.5 dialogue change rendered in {latency} ms. {}",
        rows[0].translated
    );
    Ok(())
}

async fn keeps_translation_on_source(app: &AppHandle) -> Result<(), String> {
    use crate::{
        config::Overlay,
        display::{
            VisualData,
            effects::Patch,
            geometry::Anchor,
            settings::{Position, Removal},
        },
    };
    let fixture = WebviewWindowBuilder::new(
        app,
        "test-screen",
        WebviewUrl::App("index.html?view=test&motion=1".into()),
    )
    .title("LinguaPlay Subtitle Test")
    .inner_size(800.0, 480.0)
    .center()
    .build()
    .map_err(|error| error.to_string())?;
    let (source, region) = fixture_source(&fixture, Region::default(), false)?;
    let Placement::Visible(bounds) = capture::placement(&source, false)? else {
        return Err("The alignment fixture is hidden.".into());
    };
    let source_line = Region {
        x: 0.3,
        y: 0.76,
        width: 0.4,
        height: 0.04,
    };
    let objective = Region {
        x: 0.42,
        y: 0.86,
        width: 0.16,
        height: 0.05,
    };
    let mut cue_id = 0;
    for (removal, position) in [
        (Removal::Off, Position::Original),
        (Removal::Black, Position::Original),
        (Removal::Blur, Position::Original),
        (Removal::Reconstruct, Position::Original),
        (Removal::Black, Position::Above),
    ] {
        let mut style = Overlay {
            position: Some(position),
            removal: Some(removal),
            size: 33,
            ..Default::default()
        };
        style.presentation.caption_background = Some(true);
        for nearby in [false, true, false] {
            cue_id += 1;
            let source_line = Region {
                y: source_line.y + if nearby { 0.006 } else { 0.0 },
                ..source_line
            };
            let caption = overlay::Caption {
                captured_at: crate::stream::unix_ms(),
                source: "Cal: We need to go right now.".into(),
                text: if removal == Removal::Blur {
                    "Cal: Most indulnunk kell."
                } else {
                    "Cal: Most azonnal indulnunk kell.\nA híd már nem bírja sokáig."
                }
                .into(),
                style: style.clone(),
                region,
                visual: Some(VisualData {
                    anchor: Some(Anchor {
                        bounds: source_line,
                        lines: vec![source_line],
                        speaker: None,
                        alignment: "center",
                        vertical: "bottom",
                    }),
                    protected: if nearby { vec![objective] } else { Vec::new() },
                    patch: (removal == Removal::Black).then(|| Patch::cover(source_line)),
                    viewport_pixels: f64::from(bounds.width),
                    ..Default::default()
                }),
                cue_id,
                display_until: 0,
            };
            let count = overlay::rendered_count(app);
            overlay::present(app, bounds, Some(caption));
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if overlay::rendered_count(app) > count
                    && let Some([top, bottom]) = overlay::current_painted_span(app)
                {
                    let aligned = if position == Position::Above {
                        bottom < source_line.y
                    } else if removal == Removal::Blur {
                        (0.008..=0.045).contains(&(source_line.y - top))
                    } else {
                        (top - source_line.y).abs() <= 0.005
                    };
                    if !aligned
                        || (nearby
                            && (bottom > objective.y || !overlay::objective_is_protected(app)))
                    {
                        return Err(format!(
                            "{removal:?}/{position:?} drew {top:.3}–{bottom:.3} with objective={nearby}."
                        ));
                    }
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "The alignment fixture timed out in {removal:?}/{position:?}."
                    ));
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
    println!(
        "Four removal settings kept the translation anchored as the objective changed. Gaussian blur aligned the painted glyphs to both source heights."
    );
    Ok(())
}

fn set_style_fixture(fixture: &tauri::WebviewWindow, text: &str) -> Result<(), String> {
    let text = serde_json::to_string(text).map_err(|error| error.to_string())?;
    fixture
        .eval(format!(
            r#"
        (() => {{
          const line = document.querySelector('.test-line');
          line.textContent = {text};
          line.style.color = '#f8f8f8';
          line.style.fontFamily = 'Arial';
          const hud = document.querySelectorAll('.test-line')[1];
          hud.style.color = '#f3af12';
          hud.style.fontFamily = 'Georgia';
          document.querySelector('.test-item-upper').style.color = '#25d3ff';
        }})();
    "#
        ))
        .map_err(|error| error.to_string())
}

async fn verifies_game_style(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
) -> Result<(), String> {
    for line in [
        "Did you hear those footsteps outside?",
        "We can take the road by the river.",
        "I will wait for you beside the station.",
        "Leave the lights on until I come back.",
        "We need to find another way across.",
    ] {
        tokio::time::sleep(Duration::from_millis(1750)).await;
        set_style_fixture(fixture, line)?;
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if let Some(style) = overlay::painted_style(app) {
            let rgb =
                u32::from_str_radix(style.color.trim_start_matches('#'), 16).unwrap_or_default();
            if [0, 8, 16]
                .into_iter()
                .any(|shift| (rgb >> shift) & 255 < 220)
                || !(17.0..=42.0).contains(&style.size)
            {
                return Err(format!(
                    "The displayed style learned the HUD instead of the dialogue: {style:?}"
                ));
            }
            println!(
                "Game style locked to the white dialogue with colored HUD distractors: {} at {:.1}px.",
                style.color, style.size
            );
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(90)).await;
    }
    Err("Game style did not confirm from independent dialogue samples.".into())
}

async fn holds_a_short_cue_for_reading(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
) -> Result<(), String> {
    tokio::time::sleep(Duration::from_secs(2)).await;
    fixture.eval(
        "const short = document.querySelector('.test-line'); short.textContent = 'Merrin: We should leave before the guards catch up.'; setTimeout(() => {short.textContent = '';}, 235);",
    ).map_err(|error| error.to_string())?;
    let start = Instant::now();
    let source = "the guards catch up";
    while !overlay::source_is_rendered(app, source) {
        if start.elapsed() > Duration::from_millis(6400) {
            return Err(
                "The short cue did not render within the last-dialogue grace period.".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let shown = Instant::now();
    while shown.elapsed() < Duration::from_millis(1650) {
        if !overlay::source_is_rendered(app, source) {
            return Err("The short source cue lost its overlay before its reading time.".into());
        }
        tokio::time::sleep(Duration::from_millis(35)).await;
    }
    println!(
        "A 235 ms source cue rendered after {:.0} ms and remained readable for at least 1650 ms.",
        shown.duration_since(start).as_secs_f64() * 1000.0
    );
    Ok(())
}

fn fixture_source(
    fixture: &tauri::WebviewWindow,
    base: Region,
    monitor: bool,
) -> Result<(Source, Region), String> {
    if monitor {
        let position = fixture
            .inner_position()
            .map_err(|error| error.to_string())?;
        let size = fixture.inner_size().map_err(|error| error.to_string())?;
        let (source, bounds) = capture::targets()?
            .into_iter()
            .filter_map(|target| {
                if !matches!(target.source, Source::Monitor(_)) {
                    return None;
                }
                let Placement::Visible(bounds) = capture::placement(&target.source, false).ok()?
                else {
                    return None;
                };
                let x = position.x + size.width as i32 / 2;
                let y = position.y + size.height as i32 / 2;
                (x >= bounds.x
                    && y >= bounds.y
                    && x < bounds.x + bounds.width
                    && y < bounds.y + bounds.height)
                    .then_some((target.source, bounds))
            })
            .next()
            .ok_or("Fixture is not on a capturable monitor.")?;
        Ok((
            source,
            Region {
                x: ((position.x - bounds.x) as f64 + base.x * size.width as f64)
                    / bounds.width as f64,
                y: ((position.y - bounds.y) as f64 + base.y * size.height as f64)
                    / bounds.height as f64,
                width: base.width * size.width as f64 / bounds.width as f64,
                height: base.height * size.height as f64 / bounds.height as f64,
            },
        ))
    } else {
        let id = fixture.hwnd().map_err(|error| error.to_string())?.0 as usize;
        Ok((Source::Window(format!("{}:{id}", std::process::id())), base))
    }
}

async fn shared_overlay(app: &AppHandle) -> Result<(), String> {
    let fixture = WebviewWindowBuilder::new(
        app,
        "test-screen",
        WebviewUrl::App("index.html?view=test&motion=1".into()),
    )
    .title("LinguaPlay Subtitle Test")
    .inner_size(800.0, 480.0)
    .center()
    .build()
    .map_err(|error| error.to_string())?;
    let (window, region) = fixture_source(&fixture, Region::default(), false)?;
    let (display, display_region) = fixture_source(&fixture, Region::default(), true)?;
    let Placement::Visible(bounds) = capture::placement(&window, false)? else {
        return Err("The sharing fixture is hidden.".into());
    };
    let main = app
        .get_webview_window("main")
        .ok_or("No settings window.")?;
    let Source::Window(id) = &window else {
        unreachable!()
    };
    let value =
        serde_json::to_string(&format!("window:{id}")).map_err(|error| error.to_string())?;
    main.show().map_err(|error| error.to_string())?;
    main.eval(format!(r#"
        (() => {{
          const watch = setInterval(() => {{
            const source = document.querySelector('.home-source select');
            if (![...source?.options ?? []].some(option => option.value === {value})) return;
            if (source.value !== {value}) {{
              source.value = {value};
              source.dispatchEvent(new Event('change', {{bubbles:true}}));
              return;
            }}
            const toggle = [...document.querySelectorAll('.check')].find(label =>
              label.textContent.trim() === 'Show subtitles in OBS and Discord')?.querySelector('input');
            if (!toggle || toggle.disabled) return;
            clearInterval(watch);
            if (!toggle.checked) toggle.click();
          }}, 50);
        }})()
    "#)).map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let settings = app.state::<App>().db.settings()?;
        if settings.share_overlay && settings.source.as_ref() == Some(&window) {
            break;
        }
        if Instant::now() >= deadline {
            return Err("Home did not save the sharing switch.".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    main.hide().map_err(|error| error.to_string())?;
    fixture.set_focus().map_err(|error| error.to_string())?;

    let caption = overlay::Caption {
        captured_at: crate::stream::unix_ms(),
        source: "The bridge is clear.".into(),
        text: "Szabad az út a hídon.".into(),
        style: crate::config::Overlay {
            background: "#ff00ff".into(),
            opacity: 1.0,
            ..Default::default()
        },
        region,
        visual: None,
        cue_id: 1,
        display_until: 0,
    };
    for shared in [true, false] {
        overlay::prepare_capture(app, shared).await?;
        let count = overlay::rendered_count(app);
        let mut caption = caption.clone();
        caption.cue_id = if shared { 1 } else { 2 };
        overlay::present(app, bounds, Some(caption));
        let deadline = Instant::now() + Duration::from_secs(3);
        while overlay::rendered_count(app) <= count {
            if Instant::now() >= deadline {
                return Err("The sharing fixture did not paint its overlay.".into());
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        if captured_caption(display.clone(), display_region).await? != shared {
            return Err(format!(
                "Unexpected subtitle visibility in display capture with sharing={shared}."
            ));
        }
        if shared && captured_caption(window.clone(), region).await? {
            return Err("The game-window capture included the shareable subtitle overlay.".into());
        }
    }
    println!(
        "Home persisted sharing. The display captured the subtitle only with sharing on, and the game-window capture remained clean."
    );
    Ok(())
}

async fn captured_caption(source: Source, region: Region) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || {
        let capture = capture::CaptureSession::open_preview(&source, region, 80)?;
        let mut frames = capture.frames.clone();
        tauri::async_runtime::block_on(async {
            for _ in 0..3 {
                tokio::time::timeout(Duration::from_secs(3), frames.changed())
                    .await
                    .map_err(|_| "No capture frame arrived for the sharing test.".to_string())?
                    .map_err(|error| error.to_string())?;
                if let Some(sample) = frames.borrow_and_update().as_ref() {
                    let sample = sample.as_ref().map_err(|error| error.to_string())?;
                    if sample
                        .image
                        .pixels()
                        .filter(|pixel| {
                            let [r, g, b] = pixel.0;
                            r >= 240 && g <= 16 && b >= 240
                        })
                        .take(80)
                        .count()
                        == 80
                    {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn window_border(app: &AppHandle) -> Result<(), String> {
    let fixture = WebviewWindowBuilder::new(
        app,
        "test-screen",
        WebviewUrl::App("index.html?view=test&motion=1".into()),
    )
    .title("LinguaPlay Subtitle Test")
    .inner_size(800.0, 480.0)
    .center()
    .build()
    .map_err(|error| error.to_string())?;
    fixture.set_focus().map_err(|error| error.to_string())?;
    let monitor = std::env::var("LINGUAPLAY_SMOKE_SOURCE").as_deref() == Ok("monitor");
    let (source, region) = fixture_source(&fixture, Region::default(), monitor)?;
    let capture_source = source.clone();
    let capture = tokio::task::spawn_blocking(move || {
        capture::CaptureSession::open(&capture_source, region, 80)
    })
    .await
    .map_err(|error| error.to_string())??;
    let mut frames = capture.frames.clone();
    let before = capture.border_required();
    if before != Some(true) {
        return Err("Capture did not start with its system border enabled.".into());
    }
    capture.fade_capture_border(&source);
    let started = Instant::now();
    tokio::time::sleep(Duration::from_millis(2300)).await;
    if capture.border_required() == Some(false) {
        return Err("The border disappeared before its initial hold time.".into());
    }
    let stop = started + Duration::from_secs(8);
    while Instant::now() < stop && capture.border_required() == Some(true) {
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
    let after = capture.border_required();
    if after != Some(false) {
        return Err(format!(
            "Windows retained the border after the timer (property: {after:?})."
        ));
    }
    let preview = tokio::task::spawn_blocking(move || {
        capture::CaptureSession::open_preview(&source, region, 80)
    })
    .await
    .map_err(|error| error.to_string())??;
    if preview.border_required() != Some(false) {
        return Err("Preview capture requested a second border.".into());
    }
    frames.borrow_and_update();
    tokio::time::timeout(Duration::from_secs(3), frames.changed())
        .await
        .map_err(|_| "Capture did not continue after the border timer.".to_string())?
        .map_err(|error| error.to_string())?;
    if !matches!(frames.borrow().as_ref(), Some(Ok(_))) {
        return Err("No captured frame was available after the border timer.".into());
    }
    println!(
        "{} border request before: {before:?}, after: {after:?}. Capture continued through a simultaneous borderless preview.",
        if monitor { "Monitor" } else { "Window" }
    );
    tokio::task::spawn_blocking(move || drop((preview, capture)))
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

async fn cloud_preferences(app: &AppHandle) -> Result<(), String> {
    let main = app
        .get_webview_window("main")
        .ok_or("No settings window.")?;
    main.show().map_err(|error| error.to_string())?;
    main.eval(r#"
        (() => {
          let step = 0;
          const set = (input, value) => {
            input.value = value;
            input.dispatchEvent(new Event('change', {bubbles:true}));
          };
          const timer = setInterval(() => {
            const provider = [...document.querySelectorAll('.home-fields select')]
              .find(select => select.querySelector('option[value=openai]'));
            const model = document.querySelector('.home-fields .cloud-model-field select');
            if (step === 0 && provider) {
              set(provider, 'openai'); step++;
            } else if (step === 1 && model?.value === 'gpt-6-luna') {
              set(model, 'gpt-6.1-terra'); step++;
            } else if (step === 2 && model?.value === 'gpt-6.1-terra') {
              set(provider, 'gemini'); step++;
            } else if (step === 3 && model?.value === 'gemini-3.1-flash-lite') {
              set(model, 'gemini-3.5-flash-lite'); step++;
            } else if (step === 4 && model?.value === 'gemini-3.5-flash-lite') {
              set(provider, 'openai'); step++;
            } else if (step === 5 && model?.value === 'gpt-6.1-terra') {
              [...document.querySelectorAll('.navigation button')]
                .find(button => button.textContent.trim() === 'AI Models')?.click();
              step++;
            } else if (step === 6) {
              const key = document.querySelector('.cloud-key input[type=password]');
              const rows = [...document.querySelectorAll('.cloud-catalog .item-row')];
              if (!key || rows.length !== 3 || !rows[0].textContent.includes('Estimated per 1,000 lines')) return;
              const olderModel = rows.find(row => row.querySelector('strong')?.textContent === 'gpt-5.4-mini');
              if (!olderModel) return;
              clearInterval(timer);
              olderModel.querySelector('button')?.click();
              Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(key, 'fake-ui-test-key');
              key.dispatchEvent(new Event('input', {bubbles:true}));
              setTimeout(() => document.querySelector('.cloud-key button[type=submit]')?.click(), 60);
            }
          }, 80);
        })();
    "#).map_err(|error| error.to_string())?;
    let state = app.state::<App>();
    let started = Instant::now();
    loop {
        let settings = state.db.settings()?;
        if settings.cloud.provider == crate::cloud::Provider::Openai
            && settings.cloud.model == "gpt-5.4-mini"
            && settings
                .cloud
                .saved_models
                .get(&crate::cloud::Provider::Gemini)
                .is_some_and(|model| model == "gemini-3.5-flash-lite")
            && crate::cloud::key_present(&state.db, &settings.cloud)?
        {
            if crate::cloud::Cloud::open(state.cloud_client.clone(), &state.db, &settings.cloud)
                .is_err()
            {
                return Err(
                    "The saved API key could not be opened by the online translator.".into(),
                );
            }
            if serde_json::to_string(&settings)
                .map_err(|error| error.to_string())?
                .contains("fake-ui-test-key")
            {
                return Err("The stored settings exposed the test API key.".into());
            }
            break;
        }
        if started.elapsed() > Duration::from_secs(12) {
            return Err(
                "Online provider setup or key storage did not work from the desktop UI.".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!(
        "Both cloud model menus remembered their selections. Pricing appeared and the model and test key saved from AI Models."
    );
    Ok(())
}

async fn home_preferences(app: &AppHandle, endpoint: String) -> Result<(), String> {
    let state = app.state::<App>();
    let initial = Settings {
        endpoint,
        ..Settings::default()
    };
    state.db.write_preferences(&initial, false)?;
    let main = app
        .get_webview_window("main")
        .ok_or("No settings window.")?;
    main.show().map_err(|error| error.to_string())?;
    main.eval("location.reload();")
        .map_err(|error| error.to_string())?;
    tokio::time::sleep(Duration::from_millis(2200)).await;
    main.eval(r#"
        (() => {
          const deadline = performance.now() + 17500;
          let launched = false;
          const watch = setInterval(() => {
            if (performance.now() > deadline) { clearInterval(watch); return; }
            if (document.querySelector('h1')?.textContent !== 'Home') return;
            const buttons = [...document.querySelectorAll('button')];
            if (buttons.some(button => button.textContent === 'Save settings')) return;
            const launch = buttons.find(button => button.textContent === 'Start Ollama' && !button.disabled);
            if (!launched && launch) { launched = true; launch.click(); }
            if (!launched) return;
            const [source, model] = document.querySelectorAll('.home-fields select');
            if (!source?.options[1] || model?.disabled || ![...model.options].some(option => option.value === 'qwen3.5:9b')) return;
            clearInterval(watch);
            source.value = source.options[1].value;
            source.dispatchEvent(new Event('change', {bubbles:true}));
            model.value = 'qwen3.5:9b';
            model.dispatchEvent(new Event('change', {bubbles:true}));
          }, 50);
        })()
    "#).map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let stored = state.db.settings()?;
        if stored.model == "qwen3.5:9b" && stored.source.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(
                "Home did not start offline Ollama and autosave the selected model and source."
                    .into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
    }
    main.eval(r#"
        (async () => {
          const settle = () => new Promise(resolve => setTimeout(resolve, 50));
          const setInput = (selector, value) => {
            const input = document.querySelector(selector);
            Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input, value);
            input.dispatchEvent(new Event('input', {bubbles:true}));
            input.dispatchEvent(new Event('change', {bubbles:true}));
          };
          const [position, removal] = document.querySelectorAll('.home-caption-fields select');
          position.value = 'below';
          position.dispatchEvent(new Event('change', {bubbles:true}));
          await settle();
          removal.value = 'reconstruct';
          removal.dispatchEvent(new Event('change', {bubbles:true}));
          await settle();
          setInput('.home-caption-fields input[type=range]', '40');
          await settle();
          setInput('.home-caption-fields input[type=color]', '#80c8ff');
          await settle();
          document.querySelector('.home-caption-fields input[type=checkbox]').click();
          await settle();
          setInput('.home-fields input', 'Magyar');
          document.querySelector('.close-button').click();
        })()
    "#).map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(4);
    while main.is_visible().map_err(|error| error.to_string())? {
        if Instant::now() >= deadline {
            return Err("The application did not close to the tray after saving.".into());
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
    }
    let stored = state.db.settings()?;
    if stored.target_language != "Magyar" {
        return Err("Closing the app interrupted the pending settings change.".into());
    }
    if stored.overlay.size != 40
        || stored.overlay.color != "#80c8ff"
        || stored.overlay.presentation.caption_background != Some(true)
        || stored.overlay.presentation.algorithm != crate::display::settings::Inpaint::Diffusion
        || stored.overlay.position() != crate::display::settings::Position::Below
        || stored.overlay.removal() != crate::display::settings::Removal::Reconstruct
        || !stored.overlay.presentation.full_line_mask
    {
        return Err("Home did not autosave the quick subtitle settings.".into());
    }
    println!(
        "Home started Ollama and autosaved subtitle size, color, dark background and glyph removal."
    );
    Ok(())
}

async fn holds_until_source_disappears(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
) -> Result<(), String> {
    let started = Instant::now();
    while !overlay::source_is_rendered(app, "cal: we have to go now") {
        if started.elapsed() > Duration::from_secs(10) {
            return Err("The source caption did not translate.".into());
        }
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    let displayed = Instant::now();
    fixture
        .eval("document.querySelector('.test-line').textContent = 'CaI: We have to go n0w.';")
        .map_err(|e| e.to_string())?;
    while displayed.elapsed() < Duration::from_secs(4) {
        if !overlay::source_is_rendered(app, "cal: we have to go now") {
            return Err(
                "The caption disappeared or was replaced while its original remained visible."
                    .into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    let history = app.state::<App>().db.history("", "Desktop smoke", 8)?;
    if history.len() != 1 || !history[0].translated.starts_with("Cal:") {
        return Err("OCR noise changed the name or duplicated the translation.".into());
    }
    fixture
        .eval("document.querySelector('.test-line').textContent = '';")
        .map_err(|e| e.to_string())?;
    let blank = Instant::now();
    while overlay::source_is_rendered(app, "cal: we have to go now") {
        if blank.elapsed() > Duration::from_secs(2) {
            return Err("The overlay stayed visible after the original disappeared.".into());
        }
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    println!(
        "Caption stayed visible for four seconds with a 1500 ms timer configured, with one translation, then cleared after {:.0} ms.",
        blank.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

async fn covers_new_caption(app: &AppHandle, fixture: &tauri::WebviewWindow) -> Result<(), String> {
    tokio::time::sleep(Duration::from_millis(550)).await;
    if overlay::first_cover_paint(app).is_some() {
        return Err("The overlay covered the blank scene.".into());
    }
    let start = Instant::now();
    fixture
        .eval("document.querySelector('.test-line').textContent = 'Mara: We have to go now.';")
        .map_err(|error| error.to_string())?;
    while !overlay::source_is_rendered(app, "we have to go now") {
        if start.elapsed() > Duration::from_secs(9) {
            return Err("The new subtitle never translated.".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cover =
        overlay::first_cover_paint(app).ok_or("No cover painted before the translation.")?;
    if cover < start {
        return Err("A cover painted before the new subtitle appeared.".into());
    }
    if start.elapsed() < Duration::from_secs(3) && overlay::interruptions(app) != 0 {
        return Err("The cover disappeared between detection and translation.".into());
    }
    println!(
        "New subtitle covered after {:.0} ms, translation visible after {:.0} ms.",
        cover.duration_since(start).as_secs_f64() * 1000.0,
        start.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

async fn holds_cover_through_moving_background(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
    words: bool,
) -> Result<(), String> {
    let initial = overlay::painted_reconstruction(app);
    let interruptions = overlay::interruptions(app);
    fixture
        .eval(
            r#"
        (() => {
          const line = document.querySelector('.test-line');
          let phase = 0;
          setInterval(() => {
            phase++;
            line.style.transform = 'translateX(' + (phase % 5 - 2) + 'px)';
            line.style.color = phase % 3 === 0 ? '#c8d4df' : '#fff';
          }, 53);
          setTimeout(() => {
            line.style.visibility = 'hidden';
            setTimeout(() => line.style.visibility = 'visible', 100);
          }, 650);
        })();
    "#,
        )
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    let mut widest_cover = 0;
    while started.elapsed() < Duration::from_secs(3) {
        let count = overlay::cover_count(app);
        if count == 0 || overlay::interruptions(app) != interruptions {
            return Err("The cover dropped during a frame change or a brief OCR gap.".into());
        }
        widest_cover = widest_cover.max(count);
        tokio::time::sleep(Duration::from_millis(19)).await;
    }
    let patches = overlay::painted_reconstruction(app).saturating_sub(initial);
    if patches < 3 || (words && widest_cover < 2) || (!words && widest_cover != 1) {
        return Err(format!(
            "Expected the chosen cover and continuous diffusion updates, found {widest_cover} regions and {patches} updates."
        ));
    }
    println!(
        "Stable cover across movement, contrast changes and an OCR gap with {patches} diffusion updates and up to {widest_cover} cover regions."
    );
    Ok(())
}

async fn crowded_dialogue(app: &AppHandle, fixture: &tauri::WebviewWindow) -> Result<(), String> {
    let write = |text: &str| {
        fixture
            .eval(format!(
                "document.querySelector('.test-line').textContent={};",
                serde_json::json!(text)
            ))
            .map_err(|error| error.to_string())
    };
    let initial = Instant::now();
    while !(overlay::source_is_rendered(app, "we have to go now")
        && overlay::source_is_rendered(app, "wait by the ship"))
    {
        if initial.elapsed() > Duration::from_secs(12) {
            return Err("The initial two speakers did not render together.".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let history = || app.state::<App>().db.history("", "Desktop smoke", 10);
    let original = history()?
        .into_iter()
        .next()
        .ok_or("No history for the initial two speakers.")?;
    let cal_line = |text: &str| {
        text.lines()
            .find(|line| line.starts_with("Cal:"))
            .unwrap_or("")
            .to_owned()
    };
    let first_translation = cal_line(&original.translated);
    if first_translation.is_empty() || !original.translated.contains("Merrin:") {
        return Err("The translations did not preserve both source speaker names.".into());
    }
    write("Merrin: I will wait by the ship.\nCal: We have to go now.")?;
    tokio::time::sleep(Duration::from_millis(190)).await;
    write("Cal: We have to go now.")?;
    tokio::time::sleep(Duration::from_millis(340)).await;
    if history()?.len() != 1 || !overlay::source_is_rendered(app, "wait by the ship") {
        return Err("Reordered speakers or a dropped row replaced the current cue.".into());
    }
    write("Cal: We have to go now.\nMerrin: The engine is ready.")?;
    let next = Instant::now();
    while !overlay::source_is_rendered(app, "the engine is ready") {
        if next.elapsed() > Duration::from_secs(10) {
            return Err("The changed speaker did not update.".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let current = history()?
        .into_iter()
        .next()
        .ok_or("No history for the updated cue.")?;
    if cal_line(&current.translated) != first_translation {
        return Err("The unchanged speaker's translation changed with the other line.".into());
    }
    write("Merrin: We should find another way.")?;
    tokio::time::sleep(Duration::from_millis(170)).await;
    write("Cal: The door is open.")?;
    tokio::time::sleep(Duration::from_millis(430)).await;
    if !overlay::source_is_rendered(app, "the engine is ready") {
        return Err(
            "Rapid cues displaced the current translation during its reading interval.".into(),
        );
    }
    println!(
        "Two speakers stayed readable through reordering, OCR loss and rapid cues. The unchanged speaker retained the same translation."
    );
    Ok(())
}

async fn rejects_phone_panel(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
) -> Result<(), String> {
    let initial = Instant::now();
    while !overlay::source_is_rendered(app, "we have to go now") {
        if initial.elapsed() > Duration::from_secs(12) {
            return Err("The subtitle before the phone call did not render.".into());
        }
        tokio::time::sleep(Duration::from_millis(65)).await;
    }
    fixture.eval(r#"(() => {
        document.querySelector('.test-line').textContent = '';
        const panel = document.createElement('div');
        Object.assign(panel.style, {position:'fixed', right:'1%', bottom:'5%', maxWidth:'24%',
            color:'white', background:'#161724', borderRadius:'8px', zIndex:10, font:'bold 20px Segoe UI', textAlign:'right'});
        panel.textContent = 'Call me back now!';
        document.body.append(panel);
        setTimeout(() => panel.textContent = 'Do you hear me?', 550);
        setTimeout(() => document.querySelector('.test-line').textContent = 'head straight for the gate', 1450);
    })()"#).map_err(|error| error.to_string())?;
    let started = Instant::now();
    while !overlay::source_is_rendered(app, "head straight for the gate") {
        if started.elapsed() >= Duration::from_secs(9) {
            return Err(
                "The central dialogue did not resume while the call panel was open.".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(65)).await;
    }
    let rows = app.state::<App>().db.history("", "Desktop smoke", 12)?;
    if rows.len() != 2
        || rows.iter().any(|row| {
            let source = row.source.to_ascii_lowercase();
            source.contains("call me") || source.contains("hear me")
        })
    {
        return Err(format!(
            "Expected only the two central captions, found {} records.",
            rows.len()
        ));
    }
    println!(
        "Ignored the lower-right phone panel and resumed unpunctuated central dialogue while the panel stayed open."
    );
    Ok(())
}

async fn deduplicates_unstable_ocr(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
) -> Result<(), String> {
    let initial = "Mara: We have to go now.\nThe bridge won’t hold much longer.";
    let set_text = |text: &str| {
        fixture
            .eval(format!(
                "document.querySelector('.test-line').textContent={};",
                serde_json::json!(text)
            ))
            .map_err(|error| error.to_string())
    };
    let start = Instant::now();
    while !overlay::source_is_rendered(app, "we have to go now") {
        if start.elapsed() > Duration::from_secs(10) {
            return Err("The initial subtitle did not render.".into());
        }
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    let before = overlay::interruptions(app);
    for (text, hold) in [
        (
            "Mara: We have to go n0w!\nThe bridge won't hold much longer.",
            265,
        ),
        (initial, 165),
        ("Mara: We have to go now.", 270),
        (initial, 165),
        ("", 635),
        (initial, 620),
    ] {
        set_text(text)?;
        tokio::time::sleep(Duration::from_millis(hold)).await;
    }
    let rows = app.state::<App>().db.history("", "Desktop smoke", 10)?;
    if rows.len() != 1 || overlay::interruptions(app) != before {
        return Err(format!(
            "OCR noise changed the output: {} translations, {} overlay interruptions.",
            rows.len(),
            overlay::interruptions(app) - before
        ));
    }
    recover_moved_dialogue(app, fixture).await?;
    let rows = app.state::<App>().db.history("", "Desktop smoke", 10)?;
    if rows.len() != 2 {
        return Err(format!(
            "Expected one translation per distinct subtitle, got {}.",
            rows.len()
        ));
    }
    println!(
        "One translation survived OCR spelling noise, a missing row and a brief gap without flicker."
    );
    Ok(())
}

async fn measure_ai(app: &AppHandle) -> Result<(), String> {
    let started = Instant::now();
    while overlay::painted_ai(app).0 == 0 {
        if started.elapsed() > Duration::from_secs(15) {
            return Err("The AI mode did not display a MI-GAN patch.".into());
        }
        tokio::time::sleep(Duration::from_millis(90)).await;
    }
    let begin = Instant::now();
    let initial = overlay::painted_ai(app).0;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (painted, provider) = overlay::painted_ai(app);
    if painted <= initial + 2 || overlay::layout_changes(app) != 0 {
        return Err(
            "AI reconstruction did not keep updating the moving background with stable text."
                .into(),
        );
    }
    println!(
        "AI background: {} with {:.1} updates/s in the Windows overlay.",
        provider.unwrap_or("unknown"),
        (painted - initial) as f64 / begin.elapsed().as_secs_f64()
    );
    Ok(())
}

async fn measure_reconstruction(app: &AppHandle) -> Result<(), String> {
    let mut samples = Vec::new();
    for fps in [Some(0), Some(30), Some(60), None] {
        let mut appearance = crate::config::Overlay {
            mode: "reconstruct".into(),
            duration_ms: 60000,
            ..Default::default()
        };
        appearance.presentation.reconstruction_fps = fps;
        {
            let state = app.state::<App>();
            let running = state.running.lock().await;
            running
                .as_ref()
                .ok_or("Translation stopped during the moving background test.")?
                .appearance
                .send_replace(appearance);
        }
        let before = overlay::painted_reconstruction(app);
        let timer = Instant::now();
        while overlay::painted_reconstruction(app) <= before {
            if timer.elapsed() > Duration::from_secs(8) {
                return Err(format!(
                    "No reconstructed PNG displayed at setting {fps:?}."
                ));
            }
            tokio::time::sleep(Duration::from_millis(70)).await;
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
        let start = Instant::now();
        let (sent, painted) = (
            overlay::refreshed_patches(app),
            overlay::painted_reconstruction(app),
        );
        tokio::time::sleep(Duration::from_secs(3)).await;
        let duration = start.elapsed().as_secs_f64();
        let sent = (overlay::refreshed_patches(app) - sent) as f64 / duration;
        let painted = (overlay::painted_reconstruction(app) - painted) as f64 / duration;
        println!("Reconstruction {fps:?}: {sent:.1} sent/s, {painted:.1} decoded/s.");
        samples.push((sent, painted));
    }
    if samples[1].1 < samples[0].1 * 1.5 || samples[2].1 < samples[0].1 * 2.0 || samples[3].1 < 18.0
    {
        return Err(format!(
            "Faster settings did not increase visible reconstruction throughput: {samples:?}"
        ));
    }
    if overlay::layout_changes(app) != 0 {
        return Err("Reconstruction changed the text layout while a cue was visible.".into());
    }
    Ok(())
}

async fn recover_moved_dialogue(
    app: &AppHandle,
    fixture: &tauri::WebviewWindow,
) -> Result<(), String> {
    fixture
        .eval(
            r#"(() => {
        const cycle = document.querySelector('.test-controls input');
        if (cycle.checked) cycle.click();
        const line = document.querySelector('.test-line');
        setTimeout(() => {
            line.style.top = '90%';
            line.style.fontSize = '17px';
            line.textContent = 'Mara: Our ship is ready.';
        }, 100);
    })()"#,
        )
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    while !overlay::source_is_rendered(app, "our ship is ready") {
        if started.elapsed() > Duration::from_secs(8) {
            return Err("The translated dialogue failed to reappear after its original location and font size changed.".into());
        }
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    println!(
        "Moved dialogue was recognized, translated and painted in the native overlay after {:.2?}.",
        started.elapsed()
    );
    Ok(())
}

async fn moving_labels(app: &AppHandle, fixture: &tauri::WebviewWindow) -> Result<(), String> {
    let previous = overlay::rendered_count(app);
    fixture.eval(r#"(() => {
        const cycle = document.querySelector('.test-controls input');
        if (cycle.checked) cycle.click();
        const next = document.querySelector('.test-controls button');
        next.click();
        setTimeout(() => { if (!document.querySelector('.test-line').textContent.trim()) next.click(); }, 50);
        document.querySelector('.test-item-near').hidden = false;
    })()"#).map_err(|error|error.to_string())?;
    let started = Instant::now();
    while overlay::rendered_count(app) <= previous {
        if started.elapsed() > Duration::from_secs(8) {
            return Err(
                "Failed to start a steady dialogue line with both item labels visible.".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    let refreshes = overlay::refreshed_patches(app);
    fixture.eval(r#"(() => {
        const line = document.querySelector('.test-line');
        let step = 0;
        const animation = setInterval(() => {
            line.style.transform = step++ % 2 === 0 ? 'translate(10px, -4px)' : 'translate(-6px, 4px)';
            line.style.fontSize = step % 2 ? '25px' : '23px';
        }, 130);
        setTimeout(() => { clearInterval(animation); line.removeAttribute('style'); }, 1250);
    })()"#).map_err(|error|error.to_string())?;
    tokio::time::sleep(Duration::from_millis(1380)).await;
    if overlay::layout_changes(app) != 0 || overlay::refreshed_patches(app) <= refreshes {
        return Err("The caption layout changed or its background stopped refreshing while OCR bounds moved.".into());
    }
    println!(
        "Caption placement and type stayed fixed while the source glyphs moved and the replacement refreshed."
    );
    Ok(())
}

async fn all_modes(app: &AppHandle) -> Result<(), String> {
    use crate::{
        config::Overlay,
        display::settings::{Mode, StyleMode},
    };
    for mode in Mode::ALL
        .into_iter()
        .filter(|mode| !matches!(mode, Mode::Adaptive | Mode::Pixelate))
    {
        let mut style = Overlay {
            mode: mode.key().into(),
            ..Overlay::default()
        };
        style.presentation.style_mode = StyleMode::Automatic;
        style.presentation.quality = 1;
        style.presentation.refresh_ms = 130;
        {
            let state = app.state::<App>();
            let running = state.running.lock().await;
            running
                .as_ref()
                .ok_or("Translation session ended before mode could be applied.")?
                .appearance
                .send_replace(style);
        }
        let timer = Instant::now();
        while !overlay::verified_mode(app, mode.key()) {
            if timer.elapsed() > Duration::from_secs(8) {
                return Err(format!("Mode {} did not display its effect.", mode.key()));
            }
            tokio::time::sleep(Duration::from_millis(70)).await;
        }
        println!(
            "Verified {} in the native overlay after {:.2?}",
            mode.key(),
            timer.elapsed()
        );
    }
    let timer = Instant::now();
    while overlay::refreshed_patches(app) == 0 {
        if timer.elapsed() > Duration::from_secs(8) {
            return Err(
                "No moving background patch refreshed under an unchanged translation.".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("Background refreshed while the translation remained unchanged.");
    if overlay::interruptions(app) != 0 {
        return Err("The native overlay hid during rapid dialogue or a background refresh.".into());
    }
    println!("Native overlay stayed visible through 750 ms subtitle changes and mode switches.");
    Ok(())
}

async fn subtitle_dropout(app: &AppHandle, fixture: &tauri::WebviewWindow) -> Result<(), String> {
    let before = overlay::interruptions(app);
    fixture.eval("const subtitleGap = document.querySelector('.test-line'); subtitleGap.style.visibility='hidden'; setTimeout(() => { subtitleGap.style.visibility='visible'; }, 210);")
        .map_err(|error|error.to_string())?;
    tokio::time::sleep(Duration::from_millis(430)).await;
    if overlay::interruptions(app) != before {
        return Err("A brief OCR dropout hid the native overlay.".into());
    }
    fixture
        .eval("document.querySelector('.test-line').style.visibility='hidden';")
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    while overlay::interruptions(app) == before {
        if started.elapsed() > Duration::from_secs(6) {
            return Err(
                "The translation remained visible after the original subtitle disappeared.".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    let captions = overlay::rendered_count(app);
    tokio::time::sleep(Duration::from_millis(1050)).await;
    if overlay::rendered_count(app) != captions {
        return Err("An item label appeared in the overlay while dialogue was absent.".into());
    }
    fixture
        .eval("document.querySelector('.test-line').style.visibility='visible'; document.querySelector('.test-controls input').click();")
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    while overlay::rendered_count(app) <= captions {
        if started.elapsed() > Duration::from_secs(8) {
            return Err("The overlay did not resume when subtitles reappeared.".into());
        }
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    println!("A brief subtitle dropout kept the overlay visible. Sustained silence hid it.");
    Ok(())
}

async fn focus_switch(app: &AppHandle, fixture: &tauri::WebviewWindow) -> Result<(), String> {
    let before = overlay::interruptions(app);
    let decoy = WebviewWindowBuilder::new(
        app,
        "smoke-decoy",
        WebviewUrl::App("index.html?view=test".into()),
    )
    .title("LinguaPlay Focus Check")
    .inner_size(880.0, 540.0)
    .center()
    .build()
    .map_err(|error| error.to_string())?;
    decoy.set_focus().map_err(|error| error.to_string())?;
    tokio::time::sleep(Duration::from_millis(550)).await;
    if overlay::interruptions(app) != before + 1 {
        return Err(
            "The overlay did not hide when the test switched to a different foreground window."
                .into(),
        );
    }
    let captions = overlay::rendered_count(app);
    tokio::time::sleep(Duration::from_millis(650)).await;
    if overlay::rendered_count(app) != captions {
        return Err("A new caption appeared on the unrelated foreground window.".into());
    }
    decoy.close().map_err(|error| error.to_string())?;
    fixture.set_focus().map_err(|error| error.to_string())?;
    let started = Instant::now();
    while overlay::rendered_count(app) <= captions {
        if started.elapsed() > Duration::from_secs(8) {
            return Err(
                "The overlay did not resume after returning to the subtitle window.".into(),
            );
        }
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    println!("Overlay hid on a foreground switch and resumed on the original window.");
    Ok(())
}
