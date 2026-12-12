mod dialogue;
mod schedule;
mod visual;

use crate::{
    config::{Overlay, Region, Settings, Source},
    db::{Database, History},
    display::{
        geometry::{self, Anchor, Detection},
        style::DetectedStyle,
    },
    native::{
        capture::{self, CaptureFeed, CaptureSession, Placement, Sample},
        ocr::{OcrBackend, WindowsOcr, recognize_geometry, refine_frame},
    },
    ollama::{Ollama, Translation},
    overlay,
    subtitle::Stabilizer,
};
use schedule::{Cue, Delivery, Scheduler};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter};
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Controls {
    pub paused: bool,
    pub hidden: bool,
    pub original: bool,
    pub manual: u64,
}
pub struct Running {
    pub cancel: CancellationToken,
    pub controls: watch::Sender<Controls>,
    pub appearance: watch::Sender<Overlay>,
    pub task: JoinHandle<()>,
}
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Metrics {
    capture_ms: Option<f64>,
    ocr_ms: Option<f64>,
    inference_ms: Option<f64>,
    average_ms: Option<f64>,
    total_ms: Option<f64>,
    translation_ms: Option<f64>,
    translated: u64,
    cache_hits: u64,
    elapsed_seconds: f64,
    effect_ms: Option<f64>,
}
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Live {
    stage: String,
    game: String,
    raw: String,
    clean: String,
    translated: String,
    error: String,
    cached: bool,
    overlay_notice: String,
    metrics: Metrics,
}
impl Live {
    fn emit(&self, app: &AppHandle) {
        let _ = app.emit_to("main", "live", self);
    }
    fn stage(&mut self, app: &AppHandle, stage: &str) {
        self.stage = stage.into();
        self.emit(app);
    }
}

pub struct Runtime {
    pub app: AppHandle,
    pub db: Arc<Database>,
    pub translator: Translator,
    pub settings: Settings,
    pub cancel: CancellationToken,
    pub controls: watch::Receiver<Controls>,
    pub appearance: watch::Receiver<Overlay>,
    pub preview: Arc<AtomicBool>,
    pub model_digest: String,
    pub single: bool,
    pub local_overlay: bool,
    pub capture_feed: Option<CaptureFeed>,
}

#[derive(Clone)]
pub enum Translator {
    Local(Ollama),
    Online(crate::cloud::Cloud),
}

impl Translator {
    pub async fn translate(
        &self,
        settings: &Settings,
        source: &str,
        context: &[String],
    ) -> Result<Translation, String> {
        match self {
            Self::Local(ollama) => ollama.translate(settings, source, context).await,
            Self::Online(cloud) => cloud.translate(settings, source, context).await,
        }
    }
}
struct Analysis {
    sample: Arc<Sample>,
    fingerprint: [u8; 32],
    raw: Option<Detection>,
    ocr_ms: Option<f64>,
}

type EarlyGeometry = (Arc<Sample>, Detection);

async fn next_geometry(
    job: &mut Option<oneshot::Receiver<EarlyGeometry>>,
) -> Option<EarlyGeometry> {
    match job {
        Some(job) => job.await.ok(),
        None => std::future::pending().await,
    }
}

fn analyze(
    sample: Arc<Sample>,
    settings: &Settings,
    ocr: &dyn OcrBackend,
    previous: Option<[u8; 32]>,
    force: bool,
    early: Option<oneshot::Sender<EarlyGeometry>>,
) -> Result<Analysis, String> {
    let sample = if sample.image.dimensions() == (0, 0) {
        Arc::new(crop_rgba_sample_for_ocr(&sample, settings.region)?)
    } else {
        sample
    };
    let mut hash = Sha256::new();
    hash.update(sample.image.width().to_le_bytes());
    hash.update(sample.image.height().to_le_bytes());
    hash.update(sample.image.as_raw());
    let fingerprint = hash.finalize().into();
    let (raw, ocr_ms) = if force || previous != Some(fingerprint) {
        let start = Instant::now();
        let mut detection = recognize_geometry(ocr, &sample.image, settings)?;
        if let Some(early) = early.filter(|_| !detection.lines.is_empty()) {
            let _ = early.send((sample.clone(), detection.clone()));
        }
        refine_frame(&sample.image, settings, &mut detection);
        (
            Some(detection),
            Some(start.elapsed().as_secs_f64() * 1000.0),
        )
    } else {
        (None, None)
    };
    Ok(Analysis {
        sample,
        fingerprint,
        raw,
        ocr_ms,
    })
}

fn crop_rgba_sample_for_ocr(sample: &Sample, requested: Region) -> Result<Sample, String> {
    let left = sample.area.x.max(requested.x);
    let top = sample.area.y.max(requested.y);
    let right = (sample.area.x + sample.area.width).min(requested.x + requested.width);
    let bottom = (sample.area.y + sample.area.height).min(requested.y + requested.height);
    if right <= left || bottom <= top || sample.area.width <= 0.0 || sample.area.height <= 0.0 {
        return Err("The video crop does not include the configured subtitle OCR area.".into());
    }
    let (source_width, source_height) = sample.dimensions();
    let x0 = (((left - sample.area.x) / sample.area.width * f64::from(source_width)).floor()
        as u32)
        .min(source_width.saturating_sub(1));
    let y0 = (((top - sample.area.y) / sample.area.height * f64::from(source_height)).floor()
        as u32)
        .min(source_height.saturating_sub(1));
    let x1 = (((right - sample.area.x) / sample.area.width * f64::from(source_width)).ceil()
        as u32)
        .clamp(x0 + 1, source_width);
    let y1 = (((bottom - sample.area.y) / sample.area.height * f64::from(source_height)).ceil()
        as u32)
        .clamp(y0 + 1, source_height);
    let expected = source_width as usize * source_height as usize * 4;
    if sample.rgba.len() < expected {
        return Err("The captured RGBA frame is incomplete for subtitle OCR.".into());
    }
    let width = x1 - x0;
    let height = y1 - y0;
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for y in y0..y1 {
        let row_start = (y as usize * source_width as usize + x0 as usize) * 4;
        for pixel in sample.rgba[row_start..row_start + width as usize * 4].chunks_exact(4) {
            rgb.extend_from_slice(&pixel[..3]);
            rgba.extend_from_slice(pixel);
        }
    }
    let area = Region {
        x: sample.area.x + x0 as f64 / f64::from(source_width) * sample.area.width,
        y: sample.area.y + y0 as f64 / f64::from(source_height) * sample.area.height,
        width: f64::from(width) / f64::from(source_width) * sample.area.width,
        height: f64::from(height) / f64::from(source_height) * sample.area.height,
    };
    Ok(Sample {
        area,
        image: image::RgbImage::from_raw(width, height, rgb)
            .ok_or("Could not build the cropped RGB image for subtitle OCR.")?,
        rgba: Arc::new(rgba),
        copy_ms: sample.copy_ms,
        capture_fps: sample.capture_fps,
        captured: sample.captured,
        source_size: sample.source_size,
    })
}

struct Completed {
    result: Result<Translation, String>,
    cached: bool,
    latency_ms: f64,
    source: String,
    captured: Instant,
    anchor: Option<Anchor>,
    parts: Vec<(String, String)>,
}

struct Ready {
    translation: Completed,
    received: Instant,
}

const LAST_CUE_GRACE: Duration = Duration::from_secs(6);

impl Ready {
    fn show_late(&self, latest: bool) -> bool {
        latest
            && !crate::subtitle::short_caption(&self.translation.source)
            && self.received.elapsed() <= Duration::from_millis(1850)
            && self.translation.captured.elapsed() <= LAST_CUE_GRACE
    }
}

fn is_latest_dialogue(source: &str, confirmed: &str, observed: Option<&str>) -> bool {
    crate::subtitle::screen_contains(confirmed, source)
        && observed.is_none_or(|text| crate::subtitle::screen_contains(text, source))
}
pub(crate) fn cache_key(settings: &Settings, digest: &str, source: &str, context: &[String]) -> String {
    let payload = serde_json::json!([
        11,
        settings.endpoint,
        settings.model,
        digest,
        settings.source_language,
        settings.target_language,
        settings.prompt,
        settings.glossary,
        settings.context_note,
        settings.temperature,
        source,
        context
    ]);
    format!("{:x}", Sha256::digest(payload.to_string().as_bytes()))
}
pub(crate) fn cache_scope(settings: &Settings, digest: &str, context: &[String]) -> String {
    let payload = serde_json::json!([
        12,
        settings.endpoint,
        settings.model,
        digest,
        settings.source_language,
        settings.target_language,
        settings.prompt,
        settings.glossary,
        settings.context_note,
        settings.temperature,
        context
    ]);
    format!("{:x}", Sha256::digest(payload.to_string().as_bytes()))
}
fn translate(
    runtime: &Runtime,
    cue: Cue,
    context: Vec<String>,
    remembered: Vec<(String, String)>,
) -> Pending<Completed> {
    let Cue {
        text: source,
        captured,
        anchor,
    } = cue;
    let settings = runtime.settings.clone();
    let translator = runtime.translator.clone();
    let db = runtime.db.clone();
    let digest = runtime.model_digest.clone();
    Box::pin(async move {
        let timer = Instant::now();
        let mut cached = true;
        let mut parts = Vec::new();
        let mut inference_ms = None;
        let mut failure = None;
        let lines: Vec<_> = crate::subtitle::utterances(&source)
            .into_iter()
            .map(|utterance| utterance.text())
            .collect();
        for (index, line) in lines.iter().enumerate() {
            let surroundings = if lines.len() > 1 {
                dialogue::with_other_speakers(&context, &lines, index, settings.context_lines)
            } else {
                context.clone()
            };
            let key = cache_key(&settings, &digest, line, &surroundings);
            let scope = cache_scope(&settings, &digest, &surroundings);
            let previous = remembered.iter().rev().find_map(|(raw, translated)| {
                crate::subtitle::same_caption(raw, line).then(|| translated.clone())
            });
            let stored = previous.or_else(|| {
                settings
                    .cache_enabled
                    .then(|| db.cached(&key))
                    .and_then(|found| {
                        found
                            .inspect_err(|error| log::warn!("Cache read: {error}"))
                            .ok()
                            .flatten()
                    })
                    .or_else(|| {
                        settings
                            .cache_enabled
                            .then(|| db.fuzzy_cached(&scope, line))
                            .and_then(|found| {
                                found
                                    .inspect_err(|error| log::warn!("Fuzzy cache read: {error}"))
                                    .ok()
                                    .flatten()
                            })
                    })
            });
            if let Some(text) = stored {
                if settings.cache_enabled {
                    if let Err(error) = db.cache(&key, &text) {
                        log::warn!("Cache write: {error}");
                    }
                }
                parts.push((line.clone(), text));
                continue;
            }
            cached = false;
            match translator.translate(&settings, line, &surroundings).await {
                Ok(translated) => {
                    if settings.cache_enabled {
                        if let Err(error) = db.cache(&key, &translated.text) {
                            log::warn!("Cache write: {error}");
                        }
                        if let Err(error) = db.remember_translation(&scope, line, &translated.text)
                        {
                            log::warn!("Translation memory write: {error}");
                        }
                    }
                    if let Some(ms) = translated.inference_ms {
                        inference_ms = Some(inference_ms.unwrap_or(0.0) + ms);
                    }
                    parts.push((line.clone(), translated.text));
                }
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        let result = if parts.is_empty() {
            Err(failure
                .unwrap_or_else(|| "No readable subtitle was available to translate.".into()))
        } else {
            Ok(Translation {
                text: parts
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                inference_ms,
                usage: None,
            })
        };
        Completed {
            result,
            cached,
            source: if parts.is_empty() {
                source
            } else {
                parts
                    .iter()
                    .map(|(line, _)| line.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            },
            captured,
            anchor,
            latency_ms: timer.elapsed().as_secs_f64() * 1000.0,
            parts,
        }
    })
}

type Pending<T> = std::pin::Pin<Box<dyn Future<Output = T> + Send>>;

async fn next_analysis(
    job: &mut Option<JoinHandle<Result<Analysis, String>>>,
) -> Result<Analysis, String> {
    match job {
        Some(job) => job.await.map_err(|error| error.to_string())?,
        None => std::future::pending().await,
    }
}

pub async fn run(mut runtime: Runtime, source: Source, game: String) {
    let app = runtime.app.clone();
    let mut live = Live {
        game,
        ..Default::default()
    };
    live.stage(&app, "starting");
    let start = Instant::now();
    let stamp = now();
    if !runtime.single
        && let Translator::Local(ollama) = &runtime.translator
        && !matches!(
            runtime.settings.keep_alive.as_str(),
            "0" | "0s" | "0m" | "0h"
        )
    {
        let ollama = ollama.clone();
        let settings = runtime.settings.clone();
        let stop = runtime.cancel.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = stop.cancelled() => {}
                result = ollama.preload(&settings) => {
                    if let Err(error) = result {
                        log::debug!("Translator preload unavailable: {error}");
                    }
                }
            }
        });
    }
    let result = process(&mut runtime, &source, &mut live, start).await;
    runtime.cancel.cancel();
    let _ = overlay::prepare_capture(&app, false).await;
    let _ = app.emit_to("main", "preview", Option::<String>::None);
    if let Err(error) = result {
        log::warn!("Translation session ended: {error}");
        live.error = error;
    }
    live.metrics.elapsed_seconds = start.elapsed().as_secs_f64();
    if let Err(e) = runtime.db.session(stamp, &live.metrics) {
        log::warn!("Session statistics: {e}");
    }
    live.stage(&app, "stopped");
}

async fn process(
    runtime: &mut Runtime,
    source: &Source,
    live: &mut Live,
    start: Instant,
) -> Result<(), String> {
    let app = runtime.app.clone();
    let (mut capture, ocr, capture_owner) = if let Some(feed) = runtime.capture_feed.take() {
        let settings = runtime.settings.clone();
        let ocr = tokio::task::spawn_blocking(move || {
            WindowsOcr::open(&settings.ocr_language, &settings.source_language)
                .map(|ocr| Arc::new(ocr) as Arc<dyn OcrBackend>)
        })
        .await
        .map_err(|e| e.to_string())??;
        (feed, ocr, None)
    } else {
        let settings = runtime.settings.clone();
        let current = source.clone();
        let (capture, ocr) = tokio::task::spawn_blocking(move || {
            let ocr: Arc<dyn OcrBackend> = Arc::new(WindowsOcr::open(
                &settings.ocr_language,
                &settings.source_language,
            )?);
            let capture = CaptureSession::open(&current, settings.region, settings.interval_ms)?;
            Ok::<_, String>((capture, ocr))
        })
        .await
        .map_err(|e| e.to_string())??;
        capture.fade_capture_border(source);
        (capture.feed(), ocr, Some(capture))
    };

    let result = loop_frames(runtime, source, live, start, &mut capture, ocr, &app).await;
    if let Some(capture_owner) = capture_owner {
        tokio::task::spawn_blocking(move || drop(capture_owner))
            .await
            .map_err(|e| e.to_string())?;
    }
    result
}

struct Shown {
    id: u64,
    captured_at: i64,
    display_until: i64,
    duration: u64,
    anchor: Option<Anchor>,
    detected: Option<DetectedStyle>,
    source: String,
    translation: String,
    expires: Option<Instant>,
    read_until: Instant,
    shown_at: Instant,
}

impl Shown {
    fn keep_visible(&mut self) -> bool {
        self.display_until = 0;
        self.expires.take().is_some()
    }
    fn retire(&mut self, millis: u64, fade: Duration) -> bool {
        let deadline = (Instant::now() + Duration::from_millis(millis)).max(self.read_until + fade);
        if self.expires.is_none_or(|expires| deadline < expires) {
            self.expires = Some(deadline);
            self.display_until = now()
                + deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as i64;
            self.captured_at = now();
            return true;
        }
        false
    }

    fn expired(&self) -> bool {
        self.expires
            .is_some_and(|deadline| Instant::now() >= deadline)
    }
}

static NEXT_CUE: AtomicU64 = AtomicU64::new(1);

async fn loop_frames(
    runtime: &mut Runtime,
    source: &Source,
    live: &mut Live,
    start: Instant,
    capture: &mut CaptureFeed,
    ocr: Arc<dyn OcrBackend>,
    app: &AppHandle,
) -> Result<(), String> {
    let new_scheduler = if matches!(&runtime.translator, Translator::Online(_)) {
        Scheduler::for_online
    } else {
        Scheduler::default
    };
    let mut scheduler: Scheduler<Completed> = new_scheduler();
    let mut stabilizer = Stabilizer::default();
    let mut analysis = None;
    let mut early_geometry = None;
    let mut early_cover_until: Option<Instant> = None;
    let mut previous = None;
    let mut last_detection = None;
    let mut last_sample = None;
    let mut last_ocr_sample: Option<Instant> = None;
    let mut last_accepted = Instant::now();
    let mut preview_job: Option<JoinHandle<()>> = None;
    let mut next_preview = Instant::now();
    let mut controls = *runtime.controls.borrow();
    let mut force = runtime.single;
    let mut discard_analysis = false;
    let monitor_source = matches!(source, Source::Monitor(_));
    let mut foreground = if monitor_source {
        capture::monitor_focus(source, runtime.settings.region)?
    } else {
        None
    };
    let mut target_window = None;
    let mut source_available = !monitor_source || foreground.is_some();
    let mut context = dialogue::Dialogue::default();
    let mut shown: Option<Shown> = None;
    let mut ready: Option<Ready> = None;
    let mut remembered: VecDeque<(Instant, (String, String))> = VecDeque::new();
    let mut appearance = runtime.appearance.borrow().clone();
    let mut visual = visual::Visual::new();
    let compatible = visual::clean_source(app, source);
    let mut published = Instant::now();
    let first_frame_deadline = Instant::now() + Duration::from_secs(5);
    let mut heartbeat = tokio::time::interval(Duration::from_millis(70));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut confirmation = None;
    live.stage(app, "watching");

    loop {
        let render_active = !controls.hidden && !controls.paused && source_available;
        let replacement_active = render_active && compatible;
        let looking_for_caption = replacement_active
            && !runtime.single
            && !force
            && visual.wants_early_cover(&appearance);
        let quick_search = !controls.paused
            && source_available
            && !runtime.single
            && runtime.settings.interval_ms <= 140;
        capture.search_quickly(quick_search);
        let ocr_interval = if quick_search {
            Duration::from_millis(if runtime.settings.interval_ms <= 80 {
                16
            } else {
                32
            })
        } else {
            Duration::from_millis(runtime.settings.interval_ms.max(16))
        };
        let patch_request = replacement_active
            .then(|| visual.patch_request(&appearance))
            .flatten();
        capture.request_patch(patch_request);
        let effect_idle = visual.effect_idle();
        scheduler.start_next(Instant::now(), |cue| {
            let preceding = context.previous(cue.captured, runtime.settings.context_lines);
            remembered.retain(|(stamp, _)| stamp.elapsed() < Duration::from_secs(10));
            translate(
                runtime,
                cue,
                preceding,
                remembered.iter().map(|(_, pair)| pair.clone()).collect(),
            )
        });
        let cue = tokio::select! {
            biased;
            _ = runtime.cancel.cancelled() => return Ok(()),
            _ = runtime.appearance.changed() => {
                let next=runtime.appearance.borrow_and_update().clone();
                visual.reconfigure(&appearance,&next);
                appearance=next;
                None
            }
            _ = runtime.controls.changed() => {
                let next = *runtime.controls.borrow_and_update();
                if next.paused != controls.paused {
                    scheduler = new_scheduler();
                    stabilizer = Stabilizer::default();
                    confirmation = None;
                    early_geometry = None;
                    early_cover_until = None;
                    discard_analysis = analysis.is_some();
                    previous = None;
                    last_detection=None;
                    live.raw.clear();
                    live.clean.clear();
                    live.translated.clear();
                    shown = None;
                    ready = None;
                    remembered.clear();
                    visual.clear(false);
                    visual.hide(app);
                    if !next.paused { capture.frames.mark_changed(); }
                    live.stage(app, if next.paused { "paused" } else { "watching" });
                } else if next.original != controls.original || next.hidden != controls.hidden {
                    visual.dirty=true;
                    if next.hidden {visual.hide(app);}
                }
                if controls.manual != next.manual && !next.paused {
                    force = true;
                    confirmation = None;
                    early_geometry = None;
                    early_cover_until = None;
                    stabilizer = Stabilizer::default();
                    ready = None;
                    remembered.clear();
                    visual.clear(true);
                    capture.frames.mark_changed();
                }
                controls = next;
                None
            }
            geometry = next_geometry(&mut early_geometry) => {
                early_geometry = None;
                if let Some((sample, mut detection)) = geometry.filter(|(sample, _)| looking_for_caption && !discard_analysis && sample.captured.elapsed() < Duration::from_millis(180)) {
                    let scope = foreground.map(|scope| scope.visible);
                    limit_to_window(&mut detection, sample.area, scope);
                    let search = subtitle_search(sample.area, scope, false);
                    if visual.prepare_cover(detection, &sample, &appearance, search) {
                        early_cover_until = Some(Instant::now() + Duration::from_millis(700));
                        visual.render(app,source,shown.as_ref(),&appearance,controls.original,true,runtime.local_overlay)?;
                    } else if visual.dirty {
                        visual.render(app,source,shown.as_ref(),&appearance,controls.original,cover_pending(early_cover_until),runtime.local_overlay)?;
                    }
                }
                None
            }
            result = next_analysis(&mut analysis) => {
                analysis = None;
                early_geometry = None;
                if std::mem::take(&mut discard_analysis) { continue; }
                let result = result?;
                previous = Some(result.fingerprint);
                live.metrics.capture_ms = Some(result.sample.copy_ms);
                if let Some(ocr_ms) = result.ocr_ms { live.metrics.ocr_ms = Some(ocr_ms); }
                let captured = result.sample.captured;
                last_sample = Some(captured);
                let fresh_ocr = result.raw.is_some();
                if let Some(raw) = result.raw {
                    live.raw.clone_from(&raw.text);
                    last_detection=Some(raw);
                }
                let accepted=last_detection.as_ref().and_then(|raw| {
                    let mut detection = raw.clone();
                    let scope=foreground.map(|scope|scope.visible);
                    limit_to_window(&mut detection,result.sample.area,scope);
                    let search=subtitle_search(result.sample.area,scope,force);
                    visual.observe(detection,&result.sample,&appearance,search,fresh_ocr)
                });
                if let Some((cleaned,relocated))=accepted {
                    last_accepted=Instant::now();
                    if relocated { stabilizer=Stabilizer::default(); ready=None; }
                    if !runtime.single && let Some(caption)=shown.as_mut().filter(|caption|crate::subtitle::screen_contains(&cleaned,&caption.source)) {
                        visual.dirty|=caption.keep_visible();
                        if relocated && crate::subtitle::same_screen(&cleaned,&caption.source) {
                            caption.anchor=visual.display_anchor(&appearance);
                            visual.dirty=true;
                        }
                    }
                    let pending_cover = !runtime.single && (scheduler.protect_pending(Instant::now()) || cover_pending(early_cover_until));
                    if render_active && visual.dirty && (shown.is_some() || pending_cover || appearance.effect().replacement()) {
                        visual.render(app,source,shown.as_ref(),&appearance,controls.original,pending_cover,runtime.local_overlay)?;
                    }
                    let stable = stabilizer.observe(cleaned.clone(), runtime.settings.stability_frames, runtime.settings.similarity,captured);
                    if stable.as_ref().is_some_and(|text| shown.as_ref().is_some_and(|current| crate::subtitle::same_screen(text, &current.source))) {
                        ready = None;
                    }
                    confirmation = stabilizer.waiting().then_some(Instant::now() + confirmation_delay(runtime));
                    if std::mem::take(&mut force) { Some((cleaned,captured)) } else { stable.map(|text|(text,captured)) }
                } else {
                    stabilizer.missing(captured);
                    confirmation=None;
                    None
                }
            }
            done = scheduler.finish() => {
                let delivery = scheduler.complete(Instant::now());
                match &done.result {
                    Ok(_) => {
                        for pair in &done.parts {
                            remembered.retain(|(_, (raw, _))| !crate::subtitle::same_caption(raw, &pair.0));
                            remembered.push_back((Instant::now(), pair.clone()));
                        }
                        while remembered.len() > 12 { remembered.pop_front(); }
                        let observed = visual.text();
                        let latest = is_latest_dialogue(&done.source, &live.clean, observed.as_deref())
                            && done.captured.elapsed() <= LAST_CUE_GRACE;
                        if delivery == Delivery::Obsolete && !latest {
                            if shown.is_none() { live.stage(app, "watching"); }
                        } else if !shown.as_ref().is_some_and(|caption|
                            crate::subtitle::same_screen(&caption.source,&done.source)) {
                            let was_on_screen = observed.is_some_and(|text| {
                                crate::subtitle::screen_contains(&text, &done.source)
                            });
                            if was_on_screen || latest || ready.is_none() {
                                ready = Some(Ready {
                                    translation: done,
                                    received: Instant::now(),
                                });
                            }
                        }
                    }
                    Err(error) => {
                        if runtime.single { return Err(error.clone()); }
                        if &live.error != error { log::warn!("Translation response unavailable: {error}"); }
                        live.error.clone_from(error);
                        live.stage(app, "retry");
                    }
                }
                None
            }
            effect = visual.next_effect() => {
                if visual.finish_effect(effect,&appearance) && render_active {
                    visual.render(app,source,shown.as_ref(),&appearance,controls.original,!runtime.single && (scheduler.protect_pending(Instant::now()) || cover_pending(early_cover_until)),runtime.local_overlay)?;
                }
                None
            }
            change = capture.patches.changed(), if patch_request.is_some() && effect_idle => {
                if change.is_ok() {
                    let sample=capture.patches.borrow_and_update().clone();
                    if let Some(frame)=sample.filter(|sample|Some(sample.request)==patch_request && sample.frame.captured.elapsed()<Duration::from_millis(100)) {
                        visual.reconstruct(frame,&appearance);
                    }
                }
                None
            }
            change = capture.frames.changed(), if analysis.is_none() => {
                change.map_err(|_| "Windows Graphics Capture stopped delivering frames.".to_string())?;
                let sample = capture.frames.borrow_and_update().clone().transpose()?;
                if let Some(sample) = sample.filter(|_| !controls.paused && source_available
                    && !(runtime.single && (scheduler.busy() || shown.is_some()))) {
                    if !force
                        && last_ocr_sample.is_some_and(|last| {
                            sample.captured.saturating_duration_since(last) < ocr_interval
                        })
                    {
                        continue;
                    }
                    last_ocr_sample = Some(sample.captured);
                    if Instant::now() >= next_preview && runtime.preview.load(Ordering::Relaxed)
                        && preview_job.as_ref().is_none_or(|job| job.is_finished()) {
                        let frame = sample.clone();
                        let app = app.clone();
                        let cancel = runtime.cancel.clone();
                        preview_job = Some(tokio::task::spawn_blocking(move || {
                            if let Ok(image) = capture::preview(&frame.image, 850) {
                                if !cancel.is_cancelled() { let _ = app.emit_to("main", "preview", image); }
                            }
                        }));
                        next_preview = Instant::now() + Duration::from_millis(300);
                    }
                    let settings = runtime.settings.clone();
                    let ocr = ocr.clone();
                    let force_ocr = force || previous.is_none();
                    let early = looking_for_caption.then(|| {
                        let (sender, receiver) = oneshot::channel();
                        early_geometry = Some(receiver);
                        sender
                    });
                    analysis = Some(tokio::task::spawn_blocking(move || analyze(sample, &settings, ocr.as_ref(), previous, force_ocr, early)));
                }
                None
            }
            _ = wait_confirmation(confirmation), if analysis.is_none() => {
                let stable = visual.text().and_then(|text|stabilizer.observe(text, runtime.settings.stability_frames, runtime.settings.similarity,Instant::now()));
                confirmation = stabilizer.waiting().then_some(Instant::now() + confirmation_delay(runtime));
                stable.zip(last_sample)
            }
            _ = heartbeat.tick() => {
                live.metrics.elapsed_seconds = start.elapsed().as_secs_f64();
                if runtime.single && last_sample.is_none() && Instant::now() >= first_frame_deadline {
                    return Err("No frame arrived from the selected source.".into());
                }
                if runtime.single && force && Instant::now() >= first_frame_deadline {
                    return Err("No subtitle text was recognized in the selected region.".into());
                }
                let next_focus=if monitor_source {capture::monitor_focus(source,runtime.settings.region)?} else {None};
                let next_window=next_focus.map(|scope|scope.hwnd);
                let available=if monitor_source {
                    next_window.is_some() && target_window.is_none_or(|locked|next_window==Some(locked))
                } else { matches!(capture::placement(source,false)?,Placement::Visible(_)) };
                let switched=monitor_source&&foreground.map(|scope|scope.hwnd)!=next_window;
                foreground=next_focus;
                if source_available && (!available || switched) {
                    scheduler = new_scheduler();
                    stabilizer = Stabilizer::default();
                    confirmation = None;
                    early_geometry = None;
                    early_cover_until = None;
                    discard_analysis = analysis.is_some();
                    previous = None;
                    last_detection=None;
                    shown = None;
                    ready = None;
                    remembered.clear();
                    visual.clear(monitor_source && target_window.is_none());
                    context=dialogue::Dialogue::default();
                    live.clean.clear();
                    live.translated.clear();
                    live.stage(app, if controls.paused { "paused" } else { "watching" });
                }
                if available && (!source_available || switched) {capture.frames.mark_changed();}
                if monitor_source && !available {
                    live.overlay_notice="Monitor capture is waiting for the game window. Restart translation to select a different window.".into();
                }
                source_available = available;
                if shown.as_ref().is_some_and(Shown::expired) {
                    if runtime.single { return Ok(()); }
                    shown = None;
                    if visual.anchor().is_none() { stabilizer = Stabilizer::default(); }
                    if live.stage == "displaying" { live.stage(app, if scheduler.busy() { "translating" } else { "watching" }); }
                }
                if visual.expire_missing() && !runtime.single {
                    if let Some(caption) = &mut shown {
                        let fade = caption_fade(&appearance);
                        // The visual tracker can restart early while the caption survives a brief OCR gap.
                        visual.dirty |= caption.retire(480, fade);
                    }
                    confirmation=None;
                    stabilizer.missing(Instant::now());
                    scheduler.observe(None,Instant::now());
                    if shown.is_none() && live.stage=="displaying" { live.stage(app,"watching"); }
                }
                if !controls.hidden && !controls.paused && source_available {
                    let latest=capture.frames.borrow().clone().transpose()?;
                    visual.tick(latest,&appearance,compatible,&stabilizer).await;
                    visual.render(app,source,shown.as_ref(),&appearance,controls.original,!runtime.single && (scheduler.protect_pending(Instant::now()) || cover_pending(early_cover_until)),runtime.local_overlay)?;
                    live.metrics.effect_ms=visual.effect_ms;
                    live.overlay_notice.clone_from(&visual.notice);
                    if live.overlay_notice.is_empty() && capture.border_retained() {
                        live.overlay_notice = "Windows is keeping the capture border visible. Check the screen capture border permission in Windows privacy settings.".into();
                    }
                    if live.overlay_notice.is_empty() && shown.is_none() && !scheduler.busy()
                        && last_sample.is_some() && last_accepted.elapsed() >= Duration::from_millis(900) {
                        live.overlay_notice=if live.raw.trim().is_empty() {
                            "OCR is waiting for readable text in the selected subtitle area."
                        } else {
                            "OCR found text and is waiting to confirm the dialogue position."
                        }.into();
                    }
                } else { visual.hide(app); }
                if published.elapsed() >= Duration::from_secs(1) { live.emit(app); published = Instant::now(); }
                None
            }
        };

        if ready.is_some()
            && shown.as_ref().is_none_or(|caption| {
                let now = Instant::now();
                now >= caption.read_until
                    || !runtime.single
                        && now.saturating_duration_since(caption.shown_at)
                            >= Duration::from_millis(1150)
                        && ready.as_ref().is_some_and(|next| {
                            stabilizer.confirms(&next.translation.source)
                                && visual.text().is_some_and(|actual| {
                                    crate::subtitle::screen_contains(
                                        &actual,
                                        &next.translation.source,
                                    ) && !crate::subtitle::screen_contains(&actual, &caption.source)
                                })
                        })
            })
        {
            if let Some(candidate) = ready.take() {
                let observed = visual.text();
                let still_present = observed.as_ref().is_some_and(|current| {
                    crate::subtitle::screen_contains(&current, &candidate.translation.source)
                });
                if runtime.single
                    || still_present
                    || candidate.show_late(is_latest_dialogue(
                        &candidate.translation.source,
                        &live.clean,
                        observed.as_deref(),
                    ))
                {
                    let mut done = candidate.translation;
                    let translated = done
                        .result
                        .as_mut()
                        .expect("Only valid translations enter the display queue");
                    if done.parts.len() > 1 {
                        if let Some(previous) = &shown {
                            let order = crate::subtitle::utterances(&previous.source);
                            done.parts.sort_by_key(|(raw, _)| {
                                let speaker =
                                    crate::subtitle::speaker_label(raw).map(|(name, _)| name);
                                order
                                    .iter()
                                    .position(|line| speaker == line.speaker)
                                    .unwrap_or(order.len())
                            });
                            done.source = done
                                .parts
                                .iter()
                                .map(|(raw, _)| raw.as_str())
                                .collect::<Vec<_>>()
                                .join("\n");
                            translated.text = done
                                .parts
                                .iter()
                                .map(|(_, text)| text.as_str())
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                    }
                    let current = Instant::now();
                    let reading =
                        crate::subtitle::reading_time(&translated.text, appearance.duration_ms);
                    let duration = appearance.duration_ms;
                    let visibility = if runtime.single {
                        Some(Duration::from_millis(duration))
                    } else if !still_present {
                        Some(reading + caption_fade(&appearance))
                    } else {
                        None
                    };
                    let expires = visibility.map(|time| current + time);
                    let captured_at = now().saturating_sub(
                        current.saturating_duration_since(done.captured).as_millis() as i64,
                    );
                    let display_until =
                        visibility.map_or(0, |time| now() + time.as_millis() as i64);
                    let anchor = if visual
                        .text()
                        .is_some_and(|current| crate::subtitle::same_screen(&current, &done.source))
                    {
                        visual.display_anchor(&appearance).or(done.anchor)
                    } else {
                        done.anchor
                    };
                    if let Some(previous) = shown.as_mut().filter(|previous| {
                        crate::subtitle::same_screen(&previous.translation, &translated.text)
                    }) {
                        previous.source = done.source;
                        previous.captured_at = captured_at;
                        previous.anchor = anchor;
                        previous.display_until = display_until;
                        previous.expires = expires;
                        previous.read_until = current + reading;
                        visual.dirty = true;
                    } else {
                        shown = Some(Shown {
                            id: NEXT_CUE.fetch_add(1, Ordering::Relaxed),
                            captured_at,
                            display_until,
                            duration,
                            anchor,
                            detected: visual.detected_style(),
                            source: done.source.clone(),
                            translation: translated.text.clone(),
                            expires,
                            read_until: current + reading,
                            shown_at: current,
                        });
                        visual.dirty = true;
                        if !controls.hidden && source_available {
                            visual.render(
                                app,
                                source,
                                shown.as_ref(),
                                &appearance,
                                controls.original,
                                false,
                                runtime.local_overlay,
                            )?;
                        }
                        let elapsed = done.captured.elapsed().as_secs_f64() * 1000.0;
                        live.translated.clone_from(&translated.text);
                        live.error.clear();
                        live.cached = done.cached;
                        live.metrics.translation_ms = Some(done.latency_ms);
                        live.metrics.inference_ms = translated.inference_ms;
                        live.metrics.total_ms = Some(elapsed);
                        let count = live.metrics.translated;
                        live.metrics.average_ms = Some(
                            (live.metrics.average_ms.unwrap_or(0.0) * count as f64 + elapsed)
                                / (count + 1) as f64,
                        );
                        live.metrics.translated += 1;
                        live.metrics.cache_hits += u64::from(done.cached);
                        live.stage(app, "displaying");
                        if runtime.settings.record_history {
                            let item = History {
                                timestamp: now(),
                                game: live.game.clone(),
                                source: done.source,
                                translated: translated.text.clone(),
                                latency_ms: elapsed,
                                cached: done.cached,
                            };
                            if let Err(e) = runtime.db.add_history(&item) {
                                log::warn!("History write: {e}");
                            }
                            let _ = app.emit_to("main", "translation-recorded", item);
                        }
                    }
                } else if candidate.received.elapsed() < Duration::from_millis(350) {
                    // Let transient OCR loss recover without showing a caption over new dialogue.
                    ready = Some(candidate);
                }
            }
        }

        if let Some((text, captured)) = cue {
            if runtime.single && text.is_empty() {
                return Err("No subtitle text was recognized in the selected region.".into());
            }
            live.clean.clone_from(&text);
            let has_text = !text.is_empty();
            if has_text {
                if target_window.is_none() {
                    target_window = foreground.map(|scope| scope.hwnd);
                }
                context.observe(captured, &text, runtime.settings.context_lines);
                if !runtime.single
                    && let Some(caption) = &mut shown
                {
                    if crate::subtitle::same_screen(&caption.source, &text) {
                        ready = None;
                        continue;
                    }
                    if !crate::subtitle::screen_contains(&text, &caption.source) {
                        visual.dirty |= caption.retire(400, caption_fade(&appearance));
                    }
                }
            }
            let queued = scheduler.observe(
                has_text.then_some(Cue {
                    text,
                    captured,
                    anchor: visual.display_anchor(&appearance),
                }),
                Instant::now(),
            );
            if queued {
                if render_active
                    && !runtime.single
                    && shown.is_none()
                    && (visual.bounds.is_none() || scheduler.protect_pending(Instant::now()))
                {
                    visual.render(app, source, None, &appearance, controls.original, true,runtime.local_overlay)?;
                }
                live.stage(app, "translating");
            } else if shown.is_none() && !scheduler.busy() {
                live.stage(app, "watching");
            }
        }
    }
}

fn cover_pending(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|deadline| Instant::now() < deadline)
}

fn caption_fade(appearance: &Overlay) -> Duration {
    Duration::from_millis(u64::from(appearance.fade_ms).min(appearance.duration_ms / 3))
}

fn limit_to_window(detection: &mut Detection, area: Region, window: Option<Region>) {
    if let Some(window) = window {
        detection.lines.retain(|line| {
            let rect = geometry::map(line.rect, area);
            let width = (rect.x + rect.width).min(window.x + window.width) - rect.x.max(window.x);
            let height =
                (rect.y + rect.height).min(window.y + window.height) - rect.y.max(window.y);
            width > 0.0 && height > 0.0 && width * height >= rect.width * rect.height * 0.75
        });
    }
}

pub(crate) fn subtitle_search(
    crop: Region,
    focused_window: Option<Region>,
    force: bool,
) -> crate::display::tracking::Search {
    let (top, bottom, viewport_height) = if let Some(window) = focused_window {
        (
            crop.y.max(window.y),
            (crop.y + crop.height).min(window.y + window.height),
            window.height,
        )
    } else {
        (crop.y, crop.y + crop.height, 1.0)
    };
    let height = bottom - top;
    let min_y = if !force && height >= viewport_height * 0.55 {
        top + height * 0.62
    } else {
        0.0
    };
    let view = focused_window.unwrap_or(Region {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    });
    let center = view.x + view.width / 2.0;
    let broad =
        crop.width >= view.width * 0.60 && crop.x <= center && center <= crop.x + crop.width;
    crate::display::tracking::Search {
        min_y,
        viewport: (!force && broad).then_some(view),
        objective_view: Some(view),
    }
}

fn confirmation_delay(runtime: &Runtime) -> Duration {
    Duration::from_millis(runtime.settings.interval_ms.min(140))
}

async fn wait_confirmation(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_a_short_last_cue_to_finish_without_overwriting_new_dialogue() {
        let now = Instant::now();
        let line = "Merrin: We should leave before the guards catch up.";
        let mut pending = Ready {
            translation: Completed {
                source: line.into(),
                captured: now - Duration::from_millis(4300),
                result: Err(String::new()),
                anchor: None,
                parts: Vec::new(),
                cached: false,
                latency_ms: 4300.0,
            },
            received: now,
        };
        assert!(pending.show_late(is_latest_dialogue(line, line, None)));
        assert!(!pending.show_late(is_latest_dialogue(line, line, Some("Wait here."))));
        assert!(!pending.show_late(is_latest_dialogue(line, "Wait here.", None)));
        pending.translation.source = "zxq".into();
        assert!(!pending.show_late(is_latest_dialogue("zxq", "zxq", None)));
    }
    #[tokio::test]
    #[ignore = "requires a running local Ollama and LINGUAPLAY_TEST_MODEL"]
    async fn finishes_translations_while_subtitles_change_quickly() {
        let settings = Settings {
            model: std::env::var("LINGUAPLAY_TEST_MODEL").expect("set LINGUAPLAY_TEST_MODEL"),
            ..Settings::default()
        };
        let ollama = Ollama::new().unwrap();
        let warm = ollama
            .translate(&settings, "Wait here.", &[])
            .await
            .unwrap();
        assert!(!warm.text.is_empty());
        let lines = [
            "The gate is shut.",
            "Someone is coming.",
            "Run across the bridge.",
            "We can hide in the forest.",
            "Get inside before sunrise.",
        ];
        let mut scheduler: Scheduler<Result<Translation, String>> = Scheduler::default();
        let mut ticker = tokio::time::interval(Duration::from_millis(350));
        let mut index = 0;
        let mut shown = 0;
        let mut latest_shown = false;
        let mut source = String::new();
        let start = Instant::now();
        while !latest_shown && start.elapsed() < Duration::from_secs(12) {
            scheduler.start_next(Instant::now(), |cue| {
                source.clone_from(&cue.text);
                let ollama = ollama.clone();
                let settings = settings.clone();
                Box::pin(async move { ollama.translate(&settings, &cue.text, &[]).await })
            });
            tokio::select! {
                _ = ticker.tick() => {
                    if let Some(line) = lines.get(index) {
                        let captured = Instant::now();
                        scheduler.observe(Some(Cue { text: (*line).into(), captured, anchor:None }), captured);
                        index += 1;
                    }
                }
                translated = scheduler.finish() => {
                    if scheduler.complete(Instant::now()) != Delivery::Obsolete {
                        assert!(!translated.unwrap().text.is_empty());
                        shown += 1;
                        latest_shown = source == lines[lines.len() - 1];
                    }
                }
            }
        }
        eprintln!(
            "Ollama completed {shown} displayable translations of 5 cues at 350 ms intervals in {:.2?}",
            start.elapsed()
        );
        assert!(latest_shown, "The final subtitle must finish");
    }

    #[test]
    fn cache_key_isolates_models_and_dialogue_context() {
        let s = Settings::default();
        let empty = cache_key(&s, "abc", "Wait!", &[]);
        assert_ne!(empty, cache_key(&s, "def", "Wait!", &[]));
        assert_ne!(empty, cache_key(&s, "abc", "Wait!", &["Look!".into()]));
        assert_eq!(empty, cache_key(&s, "abc", "Wait!", &[]));
    }

    #[test]
    fn translation_memory_scope_tracks_model_and_dialogue_context() {
        let s = Settings::default();
        let empty = cache_scope(&s, "abc", &[]);
        assert_ne!(empty, cache_scope(&s, "def", &[]));
        assert_ne!(empty, cache_scope(&s, "abc", &["Look!".into()]));
        assert_eq!(empty, cache_scope(&s, "abc", &[]));
    }
}
