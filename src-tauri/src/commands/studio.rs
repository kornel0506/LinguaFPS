use super::App;
use crate::{
    config::{Region, Settings},
    display::{VisualData, effects, geometry, settings::Mode, style},
    native::{
        capture::{self, CaptureSession, Sample},
        ocr::{self, WindowsOcr},
    },
    overlay::Caption,
};
use image::{RgbImage, imageops};
use serde::Serialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::State;

const DEMO: &[u8] = include_bytes!("../../assets/overlay-demo.jpg");
const FULL: Region = Region {
    x: 0.0,
    y: 0.0,
    width: 1.0,
    height: 1.0,
};

#[derive(Default)]
pub struct Studio {
    demonstration: Option<Arc<Input>>,
    actual: Option<(crate::config::Source, Region, String, Arc<Input>)>,
    actual_style: style::StyleMatch,
}

struct Input {
    image: String,
    sample: Sample,
    width: u32,
    detection: geometry::Detection,
    detected: Option<style::DetectedStyle>,
    protected: Vec<Region>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioPreview {
    pub image: String,
    pub caption: Caption,
    pub effect_ms: Option<f64>,
    pub warning: Option<String>,
}

#[tauri::command]
pub async fn studio_preview(
    state: State<'_, App>,
    settings: Settings,
    demo: bool,
    refresh: bool,
) -> Result<StudioPreview, String> {
    preview(&state, settings, demo, refresh).await
}

pub async fn preview(
    state: &App,
    settings: Settings,
    demo: bool,
    refresh: bool,
) -> Result<StudioPreview, String> {
    settings.validate()?;
    let mut studio = state.studio.lock().await;
    let key = (!demo)
        .then(|| {
            settings.source.clone().map(|source| {
                (
                    source,
                    settings.region,
                    serde_json::json!([
                        settings.ocr_language,
                        settings.source_language,
                        settings.refine_english_ocr,
                        settings.preprocess
                    ])
                    .to_string(),
                )
            })
        })
        .flatten();
    if !demo && key.is_none() {
        return Err("Select a capture source first.".into());
    }
    let cached = if demo {
        studio.demonstration.clone()
    } else {
        studio
            .actual
            .as_ref()
            .filter(|(a, b, c, _)| {
                key.as_ref()
                    .is_some_and(|(s, r, l)| a == s && b == r && c == l)
            })
            .map(|(_, _, _, input)| input.clone())
    };
    let input = match cached.filter(|_| demo || !refresh) {
        Some(input) => input,
        None => {
            let _permit = state.capture_tool.lock().await;
            let source = settings.source.clone();
            let ocr_settings = if demo {
                Settings::default()
            } else {
                settings.clone()
            };
            let region = if demo {
                Region {
                    x: 0.05,
                    y: 0.72,
                    width: 0.9,
                    height: 0.26,
                }
            } else {
                settings.region
            };
            let input = tokio::task::spawn_blocking(move || {
                let image = if demo {
                    image::load_from_memory(DEMO)
                        .map_err(|error| error.to_string())?
                        .into_rgb8()
                } else {
                    capture(source.ok_or("Select a capture source first.")?)?
                };
                prepare(image, region, &ocr_settings, demo)
            })
            .await
            .map_err(|error| error.to_string())??;
            let input = Arc::new(input);
            if demo {
                studio.demonstration = Some(input.clone());
            } else if let Some((source, region, language)) = key {
                if studio.actual.as_ref().is_none_or(|(s, r, l, old)| {
                    *s != source
                        || *r != region
                        || *l != language
                        || old.sample.source_size != input.sample.source_size
                }) {
                    studio.actual_style = style::StyleMatch::default();
                }
                if let Some(estimate) = input.detected.clone() {
                    studio
                        .actual_style
                        .observe(input.detection.text.clone(), estimate);
                }
                studio.actual = Some((source, region, language, input.clone()));
            }
            input
        }
    };
    let detected = if demo {
        input.detected.clone()
    } else {
        studio.actual_style.confirmed().cloned()
    };
    drop(studio);
    tokio::task::spawn_blocking(move || render(&input, settings, demo, detected))
        .await
        .map_err(|error| error.to_string())?
}

fn capture(source: crate::config::Source) -> Result<RgbImage, String> {
    let session = CaptureSession::open_preview(&source, FULL, 80)?;
    let mut frames = session.frames.clone();
    let sample = tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(3), frames.wait_for(Option::is_some))
            .await
            .map_err(|_| "Capture did not provide a frame.".to_string())?
            .map_err(|_| "Capture closed.".to_string())?
            .clone()
            .ok_or("Capture did not provide a frame.".to_string())?
    })?;
    drop(session);
    Ok(sample.image.clone())
}

fn prepare(
    image: RgbImage,
    region: Region,
    settings: &Settings,
    demo: bool,
) -> Result<Input, String> {
    let (width, height) = image.dimensions();
    let (x, y, right, bottom) = region.pixels(width, height);
    let crop = imageops::crop_imm(&image, x, y, right - x, bottom - y).to_image();
    let area = geometry::from_pixels(
        x.into(),
        y.into(),
        (right - x).into(),
        (bottom - y).into(),
        width,
        height,
    )
    .ok_or("Capture is empty.")?;
    let ocr = WindowsOcr::open(&settings.ocr_language, &settings.source_language)?;
    let mut detection = ocr::recognize_frame(&ocr, &crop, settings)?;
    let verified = ocr::corrected_text(&detection);
    if !verified.is_empty() {
        detection.text = verified;
    }
    let mut tracker = crate::display::tracking::Tracker::default();
    let eligible = if demo {
        true
    } else if let Some(result) = tracker.observe(
        detection,
        area,
        crop.height(),
        crate::pipeline::subtitle_search(area, None, false),
        settings.overlay.presentation.stabilization,
        Instant::now(),
    ) {
        detection = result.detection;
        result.style_eligible
    } else {
        detection = geometry::Detection::default();
        false
    };
    let anchor = geometry::anchor(&detection, area);
    let detected = anchor
        .as_ref()
        .filter(|_| eligible)
        .and_then(|anchor| style::detect(&crop, &detection, anchor, true));
    Ok(Input {
        image: capture::preview(&image, 1050)?,
        sample: Sample {
            area,
            rgba: Arc::new(
                crop.as_raw()
                    .chunks_exact(3)
                    .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
                    .collect(),
            ),
            image: crop,
            copy_ms: 0.0,
            capture_fps: 0.0,
            captured: Instant::now(),
            source_size: (width, height),
        },
        width,
        detection,
        detected,
        protected: tracker
            .objectives()
            .iter()
            .map(|rect| effects::padded(*rect, width, height, 6))
            .collect(),
    })
}

fn render(
    input: &Input,
    settings: Settings,
    demo: bool,
    detected: Option<style::DetectedStyle>,
) -> Result<StudioPreview, String> {
    let mode = settings.overlay.effect();
    let anchor = geometry::anchor(&input.detection, input.sample.area);
    let timer = Instant::now();
    let covers = if mode == Mode::Reconstruct {
        effects::replacement_covers(
            &input.sample.image,
            input.sample.area,
            &input.detection,
            &settings.overlay.presentation,
        )
    } else {
        Vec::new()
    };
    let result = effects::patch(
        &input.sample.image,
        input.sample.area,
        &input.detection,
        mode,
        &settings.overlay.presentation,
    );
    let mut warning = None;
    let patch = match result {
        Ok(patch) => patch,
        Err(error) => {
            warning = Some(error);
            if settings.overlay.presentation.fallback {
                effects::patch(
                    &input.sample.image,
                    input.sample.area,
                    &input.detection,
                    Mode::Solid,
                    &settings.overlay.presentation,
                )?
            } else {
                None
            }
        }
    };
    if anchor.is_none() {
        warning = Some("No subtitle was recognized in the selected region.".into());
    }
    let effect_ms = mode
        .replacement()
        .then_some(timer.elapsed().as_secs_f64() * 1000.0);
    let caption = Caption {
        captured_at: crate::stream::unix_ms(),
        cue_id: 0,
        display_until: 0,
        source: input.detection.text.clone(),
        text: if demo {
            "Mara: A híd már nem bírja sokáig.".into()
        } else {
            String::new()
        },
        style: settings.overlay,
        region: input.sample.area,
        visual: Some(VisualData {
            anchor,
            patch,
            covers,
            detected,
            protected: input.protected.clone(),
            viewport_pixels: input.width.into(),
            ..Default::default()
        }),
    };
    Ok(StudioPreview {
        image: input.image.clone(),
        caption,
        effect_ms,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "uses a Windows OCR language pack and installed system fonts"]
    fn benchmarks_display_options_from_real_pixels() {
        let frame = image::load_from_memory(DEMO).unwrap().into_rgb8();
        let area = Region {
            x: 0.05,
            y: 0.72,
            width: 0.9,
            height: 0.26,
        };
        let input = prepare(frame, area, &Settings::default(), true).unwrap();
        assert!(input.detection.text.to_lowercase().contains("bridge"));
        assert!(
            input
                .detected
                .as_ref()
                .is_some_and(|style| style.size > 10.0 && !style.family.is_empty())
        );
        for mode in Mode::ALL
            .into_iter()
            .filter(|mode| !matches!(mode, Mode::Adaptive | Mode::Pixelate))
        {
            let mut elapsed = Vec::new();
            for _ in 0..5 {
                let mut settings = Settings::default();
                settings.overlay.mode = mode.key().into();
                let frame = render(&input, settings, true, input.detected.clone()).unwrap();
                assert!(
                    frame.warning.is_none(),
                    "{}: {:?}",
                    mode.key(),
                    frame.warning
                );
                let visual = frame.caption.visual.unwrap();
                assert!(visual.anchor.is_some());
                assert_eq!(visual.patch.is_some(), mode.replacement());
                if mode.needs_pixels() {
                    assert!(visual.patch.unwrap().image.is_some());
                }
                elapsed.push(frame.effect_ms.unwrap_or(0.0));
            }
            assert!(elapsed.iter().all(|value| value.is_finite()));
            elapsed.sort_by(f64::total_cmp);
            eprintln!(
                "{}: {:.3} ms median effect CPU time",
                mode.key(),
                elapsed[2]
            );
        }
    }
}
