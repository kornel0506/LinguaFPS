use super::Shown;
use crate::{
    config::{Overlay, Region, Source},
    display::{
        VisualData, effects,
        geometry::{self, Anchor, Detection},
        settings::{Inpaint, Mode, Position, Removal, StyleMode},
        style::{self, DetectedStyle, StyleMatch},
        tracking::{self, Tracker},
    },
    native::capture::{self, Bounds, PatchRequest, PatchSample, Placement, Sample},
    overlay::{self, Caption},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::AppHandle;
use tokio::task::JoinHandle;

pub(super) struct EffectResult {
    revision: u64,
    result: Result<Option<effects::Patch>, String>,
    ms: f64,
    source_frame: Option<Instant>,
}

pub struct Visual {
    revision: u64,
    detection: Option<Arc<Detection>>,
    anchor: Option<Anchor>,
    crop: Option<Region>,
    crop_pixels: (u32, u32),
    source_size: (u32, u32),
    tracker: Tracker,
    blur_layout: Vec<Region>,
    objectives: Vec<Region>,
    objectives_seen: Option<Instant>,
    early_cover_until: Option<Instant>,
    speakers: crate::subtitle::SpeakerNames,
    effect_failures: u8,
    reconstruction_failure_since: Option<Instant>,
    pub dirty: bool,
    pub bounds: Option<Bounds>,
    patch: Option<effects::Patch>,
    covers: Arc<Vec<effects::Cover>>,
    style_match: StyleMatch,
    style_sample: Option<Arc<Sample>>,
    black_cover: BlackCover,
    effect: Option<JoinHandle<EffectResult>>,
    style_job: Option<JoinHandle<(String, Option<DetectedStyle>)>>,
    last_frame: Option<Instant>,
    latest_capture_time: i64,
    next_effect: Instant,
    next_style: Instant,
    bypass_until: Option<Instant>,
    pub effect_ms: Option<f64>,
    pub notice: String,
}

impl Visual {
    pub fn new() -> Self {
        Self {
            revision: 0,
            detection: None,
            anchor: None,
            crop: None,
            crop_pixels: (1, 1),
            source_size: (1, 1),
            tracker: Tracker::default(),
            blur_layout: Vec::new(),
            objectives: Vec::new(),
            objectives_seen: None,
            early_cover_until: None,
            speakers: Default::default(),
            effect_failures: 0,
            reconstruction_failure_since: None,
            dirty: true,
            bounds: None,
            patch: None,
            covers: Arc::default(),
            style_match: StyleMatch::default(),
            style_sample: None,
            black_cover: BlackCover::default(),
            effect: None,
            style_job: None,
            last_frame: None,
            latest_capture_time: 0,
            next_effect: Instant::now(),
            next_style: Instant::now(),
            bypass_until: None,
            effect_ms: None,
            notice: String::new(),
        }
    }

    pub fn observe(
        &mut self,
        detection: Detection,
        sample: &Arc<Sample>,
        style: &Overlay,
        search: tracking::Search,
        fresh_ocr: bool,
    ) -> Option<(String, bool)> {
        let observation = self.tracker.observe(
            detection,
            sample.area,
            sample.image.height(),
            search,
            style.presentation.stabilization,
            sample.captured,
        );
        self.update_objectives(self.tracker.objectives().to_vec(), sample);
        let Some(mut observation) = observation else {
            self.style_sample = None;
            self.early_cover_until = None;
            return None;
        };
        let crop_changed = self.crop != Some(sample.area)
            || self.crop_pixels != sample.image.dimensions()
            || self.source_size != sample.source_size;
        let changed = self
            .detection
            .as_ref()
            .is_none_or(|old| old.bounds != observation.detection.bounds);
        // A nearby geometry correction should not replace a decoded background
        // with a solid color while the next image is being generated.
        if crop_changed || observation.relocated {
            self.revision += 1;
            self.patch = None;
            self.last_frame = None;
            self.next_effect = Instant::now();
            self.black_cover = BlackCover::default();
            self.covers = Arc::default();
            self.blur_layout.clear();
            self.style_job = None;
            if crop_changed {
                self.style_match = StyleMatch::default();
            }
        }
        self.dirty |= changed || crop_changed || observation.relocated;
        self.anchor = Some(observation.anchor);
        self.crop = Some(sample.area);
        self.crop_pixels = sample.image.dimensions();
        self.source_size = sample.source_size;
        let cfg = &style.presentation;
        if style.effect() == Mode::Reconstruct
            && effects::cover_regions(&observation.detection, cfg).any(|(rect, whole_line)| {
                let vicinity = geometry::map(
                    effects::padded(
                        rect,
                        self.crop_pixels.0,
                        self.crop_pixels.1,
                        if whole_line { cfg.dilation + 1 } else { 2 },
                    ),
                    sample.area,
                );
                !self
                    .covers
                    .iter()
                    .any(|cover| contains(cover.rect, vicinity))
            })
        {
            self.covers = Arc::new(effects::replacement_covers(
                &sample.image,
                sample.area,
                &observation.detection,
                cfg,
            ));
            self.revision += 1;
            self.patch = None;
            self.bypass_until = None;
            self.dirty = true;
        }
        if style.effect() == Mode::Solid {
            if let Some(bounds) = observation.detection.bounds {
                let bounds = effects::padded(
                    bounds,
                    self.crop_pixels.0,
                    self.crop_pixels.1,
                    style.presentation.mask_padding,
                );
                let bounds = geometry::map(bounds, sample.area);
                self.dirty |= self
                    .black_cover
                    .update(bounds, self.source_size, sample.captured);
            }
        }
        observation.detection.text = observation
            .detection
            .text
            .lines()
            .map(|line| self.speakers.restore(line))
            .collect::<Vec<_>>()
            .join("\n");
        let text = crate::subtitle::clean(&observation.detection.text);
        if !observation.style_eligible
            || crop_changed
            || self
                .detection
                .as_ref()
                .is_none_or(|old| old.text != observation.detection.text)
        {
            self.style_sample = None;
        }
        if fresh_ocr
            && observation.style_eligible
            && matches!(cfg.style_mode, StyleMode::Automatic | StyleMode::Hybrid)
        {
            self.style_sample = Some(sample.clone());
        }
        self.detection = Some(Arc::new(observation.detection));
        Some((text, observation.relocated))
    }

    pub fn prepare_cover(
        &mut self,
        detection: Detection,
        sample: &Arc<Sample>,
        style: &Overlay,
        search: tracking::Search,
    ) -> bool {
        // Geometry may arrive before text refinement. Test it against the same lane without advancing tracking.
        let mut trial = self.tracker.clone();
        let observation = trial.observe(
            detection,
            sample.area,
            sample.image.height(),
            search,
            style.presentation.stabilization,
            sample.captured,
        );
        self.update_objectives(trial.objectives().to_vec(), sample);
        let Some(observation) = observation else {
            return false;
        };
        let mode = style.effect();
        if (mode != Mode::Reconstruct && !observation.cover_eligible)
            || (mode == Mode::Blur && crate::subtitle::short_caption(&observation.detection.text))
        {
            return false;
        }
        if self.crop.is_some()
            && (self.crop != Some(sample.area) || self.source_size != sample.source_size)
        {
            return false;
        }
        self.crop = Some(sample.area);
        self.crop_pixels = sample.image.dimensions();
        self.source_size = sample.source_size;
        self.early_cover_until = Some(Instant::now() + Duration::from_millis(380));
        if mode == Mode::Solid {
            let Some(bounds) = observation.detection.bounds else {
                return false;
            };
            let rect = geometry::map(
                effects::padded(
                    bounds,
                    self.crop_pixels.0,
                    self.crop_pixels.1,
                    style.presentation.mask_padding,
                ),
                sample.area,
            );
            self.dirty |= self
                .black_cover
                .update(rect, self.source_size, sample.captured);
            return true;
        }
        if mode == Mode::Blur {
            return self.queue_blur(sample.clone(), Arc::new(observation.detection), style);
        }
        self.covers = Arc::new(effects::replacement_covers(
            &sample.image,
            sample.area,
            &observation.detection,
            &style.presentation,
        ));
        let covered = !self.covers.is_empty();
        self.dirty |= covered;
        covered
    }

    pub fn wants_early_cover(&self, style: &Overlay) -> bool {
        match style.effect() {
            Mode::Solid => true,
            Mode::Blur => self.effect.is_none(),
            Mode::Reconstruct => self.anchor.is_none(),
            _ => false,
        }
    }

    pub fn text(&self) -> Option<String> {
        self.tracker.has_observation().then_some(())?;
        self.detection
            .as_ref()
            .map(|observation| crate::subtitle::clean(&observation.text))
    }

    fn update_objectives(&mut self, mut rects: Vec<Region>, sample: &Sample) {
        if !rects.is_empty() {
            self.objectives_seen = Some(sample.captured);
            for rect in &mut rects {
                let tight = effects::padded(*rect, sample.source_size.0, sample.source_size.1, 3);
                *rect = self
                    .objectives
                    .iter()
                    .copied()
                    .find(|old| contains(*old, tight))
                    .unwrap_or_else(|| {
                        effects::padded(*rect, sample.source_size.0, sample.source_size.1, 6)
                    });
            }
        } else if self.objectives_seen.is_some_and(|seen| {
            sample.captured.saturating_duration_since(seen) < Duration::from_millis(280)
        }) {
            return;
        }
        if rects != self.objectives {
            self.objectives = rects;
            self.dirty = true;
        }
    }

    pub fn anchor(&self) -> Option<Anchor> {
        self.anchor.clone()
    }

    pub fn display_anchor(&self, style: &Overlay) -> Option<Anchor> {
        self.anchor.as_ref().map(|anchor| {
            if style.presentation.stable_layout {
                self.tracker.layout_anchor(
                    anchor,
                    style.effect() == Mode::Blur && style.position() == Position::Original,
                )
            } else {
                anchor.clone()
            }
        })
    }

    pub fn detected_style(&self) -> Option<DetectedStyle> {
        self.style_match.confirmed().cloned()
    }

    pub fn clear(&mut self, reset_lane: bool) {
        self.revision += 1;
        self.anchor = None;
        self.detection = None;
        self.blur_layout.clear();
        self.early_cover_until = None;
        self.style_sample = None;
        self.style_job = None;
        if reset_lane {
            self.tracker = Tracker::default();
            self.objectives.clear();
            self.objectives_seen = None;
            self.speakers = Default::default();
            self.black_cover = BlackCover::default();
            self.style_match = StyleMatch::default();
        } else {
            self.tracker.clear_visible();
            self.black_cover.smaller_since = None;
        }
        self.patch = None;
        self.covers = Arc::default();
        self.last_frame = None;
        self.dirty = true;
    }

    pub fn hide(&mut self, app: &AppHandle) {
        if self.bounds.take().is_some() {
            overlay::hide(app);
        }
    }

    pub fn reconfigure(&mut self, previous: &Overlay, next: &Overlay) {
        self.revision += 1;
        self.early_cover_until = None;
        let old = &previous.presentation;
        let new = &next.presentation;
        let reusable_cover = previous.effect() == Mode::Reconstruct
            && next.effect() == Mode::Reconstruct
            && old.uses_line_cover() == new.uses_line_cover()
            && old.algorithm == new.algorithm
            && old.mask_padding == new.mask_padding
            && old.dilation == new.dilation;
        if !reusable_cover {
            self.patch = None;
            self.covers = Arc::default();
        }
        self.next_effect = Instant::now();
        self.next_style = Instant::now();
        self.bypass_until = None;
        self.effect_failures = 0;
        self.reconstruction_failure_since = None;
        if previous.effect() != next.effect() || old.mask_padding != new.mask_padding {
            self.black_cover = BlackCover::default();
        }
        self.last_frame = None;
        self.dirty = true;
    }

    pub fn expire_missing(&mut self) -> bool {
        if self.tracker.expired(Instant::now()) {
            self.clear(false);
            true
        } else {
            false
        }
    }

    pub fn patch_request(&self, style: &Overlay) -> Option<PatchRequest> {
        if style.effect() != Mode::Reconstruct
            || self
                .bypass_until
                .is_some_and(|until| Instant::now() < until)
        {
            return None;
        }
        let cfg = &style.presentation;
        let interval = match cfg.reconstruction_fps {
            None => Duration::ZERO,
            Some(0) => Duration::from_millis(cfg.refresh_ms),
            Some(fps) => Duration::from_secs_f64(1.0 / f64::from(fps)),
        };
        Some(PatchRequest {
            area: effects::reconstruction_area(self.crop?, self.crop_pixels, cfg, &self.covers)?,
            source_size: self.source_size,
            interval,
            revision: self.revision,
        })
    }

    pub fn effect_idle(&self) -> bool {
        self.effect.is_none()
    }

    pub fn reconstruct(&mut self, frame: Arc<PatchSample>, style: &Overlay) {
        let cfg = style.presentation.clone();
        let covers = self.covers.clone();
        let revision = self.revision;
        self.effect = Some(tokio::task::spawn_blocking(move || {
            let start = Instant::now();
            let result =
                effects::reconstruction_patch(&frame.frame.image, frame.frame.area, &cfg, &covers)
                    .map(Some);
            EffectResult {
                revision,
                result,
                ms: start.elapsed().as_secs_f64() * 1000.0,
                source_frame: Some(frame.frame.captured),
            }
        }));
    }

    pub async fn next_effect(&mut self) -> Result<EffectResult, tokio::task::JoinError> {
        match &mut self.effect {
            Some(effect) => effect.await,
            None => std::future::pending().await,
        }
    }

    pub fn finish_effect(
        &mut self,
        result: Result<EffectResult, tokio::task::JoinError>,
        style: &Overlay,
    ) -> bool {
        self.effect = None;
        let Ok(effect) = result else {
            return false;
        };
        if effect.revision != self.revision {
            return false;
        }
        self.effect_ms = Some(effect.ms);
        let (max_ms, max_age) = match (effect.source_frame, style.presentation.algorithm) {
            (Some(_), Inpaint::Neural) => (240.0, 260),
            (Some(_), Inpaint::Diffusion) => (120.0, 175),
            _ => (65.0, 100),
        };
        let max_age = Duration::from_millis(max_age);
        match effect.result {
            Ok(Some(patch)) if effect.ms < max_ms || !style.presentation.fallback => {
                if effect.source_frame.is_some_and(|frame| {
                    frame.elapsed() > max_age && style.presentation.reconstruction_fps != Some(0)
                }) {
                    return false;
                }
                self.effect_failures = 0;
                self.reconstruction_failure_since = None;
                self.notice = patch.notice.into();
                if self.patch.as_ref() == Some(&patch) {
                    return false;
                }
                self.patch = Some(patch);
                self.dirty = true;
                true
            }
            _ => {
                self.effect_failures = self.effect_failures.saturating_add(1);
                if effect.source_frame.is_some() {
                    let since = *self
                        .reconstruction_failure_since
                        .get_or_insert_with(Instant::now);
                    if since.elapsed() < Duration::from_millis(200) {
                        return false;
                    }
                }
                if self.effect_failures < 3 || !style.presentation.fallback {
                    return false;
                }
                self.patch = None;
                self.notice="Using a compatible background while the selected effect is unavailable or too slow.".into();
                self.bypass_until = Some(Instant::now() + Duration::from_millis(500));
                self.effect_failures = 0;
                self.reconstruction_failure_since = None;
                self.dirty = true;
                true
            }
        }
    }

    fn queue_blur(
        &mut self,
        frame: Arc<Sample>,
        detection: Arc<Detection>,
        style: &Overlay,
    ) -> bool {
        let now = Instant::now();
        let detection = Arc::new(self.stabilize_blur_layout((*detection).clone()));
        let needs_pixels = self
            .patch
            .as_ref()
            .zip(detection.bounds)
            .is_none_or(|(patch, bounds)| !contains(patch.rect, geometry::map(bounds, frame.area)));
        if self.effect.is_some()
            || self.last_frame == Some(frame.captured)
            || !needs_pixels && now < self.next_effect
            || self.bypass_until.is_some_and(|until| now < until)
        {
            return false;
        }
        let mut cfg = style.presentation.clone();
        if needs_pixels {
            cfg.quality = 1;
        }
        let revision = self.revision;
        self.last_frame = Some(frame.captured);
        self.next_effect = now + Duration::from_millis(cfg.refresh_ms);
        self.effect = Some(tokio::task::spawn_blocking(move || {
            let start = Instant::now();
            let result = effects::patch(&frame.image, frame.area, &detection, Mode::Blur, &cfg);
            EffectResult {
                revision,
                result,
                ms: start.elapsed().as_secs_f64() * 1000.0,
                source_frame: None,
            }
        }));
        true
    }

    fn stabilize_blur_layout(&mut self, mut detection: Detection) -> Detection {
        let current: Vec<_> = detection.lines.iter().map(|line| line.rect).collect();
        let stable = stabilize_blur_rows(&current, &self.blur_layout);
        for (line, rect) in detection.lines.iter_mut().zip(stable.iter().copied()) {
            line.rect = rect;
        }
        detection.bounds = stable.iter().copied().reduce(geometry::union);
        self.blur_layout = stable;
        detection
    }

    pub async fn tick(
        &mut self,
        sample: Option<Arc<Sample>>,
        style: &Overlay,
        compatible: bool,
        stabilizer: &crate::subtitle::Stabilizer,
    ) {
        let now = Instant::now();
        if let Some(sample) = sample.as_ref() {
            self.latest_capture_time = crate::stream::unix_ms()
                .saturating_sub(sample.captured.elapsed().as_millis() as i64);
        }
        if self.style_job.as_ref().is_some_and(|job| job.is_finished())
            && let Some(Ok((text, Some(detected)))) = take_finished(&mut self.style_job).await
        {
            self.style_match.observe(text, detected);
        }
        let (Some(sample), Some(detected), Some(anchor)) =
            (sample, self.detection.clone(), self.anchor.clone())
        else {
            return;
        };
        if self.crop != Some(sample.area) {
            return;
        }
        let cfg = &style.presentation;
        if compatible
            && self.tracker.has_observation()
            && style.effect() == Mode::Blur
            && (!crate::subtitle::short_caption(&detected.text)
                || stabilizer.confirms(&detected.text))
        {
            self.queue_blur(sample, detected.clone(), style);
        }
        let font = cfg.style_mode == StyleMode::Automatic
            || cfg.matching.family
            || cfg.matching.weight
            || cfg.matching.italic
            || cfg.matching.spacing;
        if matches!(cfg.style_mode, StyleMode::Automatic | StyleMode::Hybrid)
            && self.style_job.is_none()
            && now >= self.next_style
            && self.style_sample.is_some()
            && stabilizer.confirms(&detected.text)
            && self.style_match.accepts(&detected.text, font)
            && let Some(frame) = self.style_sample.take()
        {
            self.next_style = now + Duration::from_millis(cfg.style_ms);
            self.style_job = Some(tokio::task::spawn_blocking(move || {
                let estimate = style::detect(&frame.image, &detected, &anchor, font);
                (detected.text.clone(), estimate)
            }));
        }
    }

    pub fn render(
        &mut self,
        app: &AppHandle,
        source: &Source,
        shown: Option<&Shown>,
        settings: &Overlay,
        original: bool,
        pending: bool,
        local_overlay: bool,
    ) -> Result<(), String> {
        let mode = settings.effect();
        let compatible = clean_source(app, source);
        let shown = shown.filter(|caption| !caption.expired());
        let early = self
            .early_cover_until
            .is_some_and(|until| Instant::now() < until);
        let source_visible = self.tracker.cover_visible(Instant::now()) || early;
        let cover_only = shown.is_none()
            && (pending || source_visible)
            && compatible
            && match mode {
                Mode::Reconstruct => !self.covers.is_empty() || self.patch.is_some(),
                Mode::Solid => self.black_cover.rect.is_some() && source_visible,
                Mode::Blur => self.patch.is_some() && source_visible,
                _ => false,
            };
        if shown.is_none() && !cover_only && !overlay::share_enabled(app) {
            self.hide(app);
            return Ok(());
        }
        let mut style = settings.clone();
        let mut safe_area = None;
        if !compatible {
            if !style.presentation.fallback {
                self.hide(app);
                return Ok(());
            }
            safe_area = self.crop.and_then(safe_band);
            if safe_area.is_none() {
                self.notice =
                    "Overlay hidden because Windows could not exclude it from this capture area."
                        .into();
                self.hide(app);
                return Ok(());
            }
            style.position = Some(Position::Floating);
            style.removal = Some(Removal::Off);
            self.notice="Overlay moved outside the capture area because Windows could not exclude it from capture.".into();
        }
        let placement = capture::floating_placement(
            source,
            style.position() != Position::Floating || style.presentation.follow_window,
        )?;
        let Placement::Visible(bounds) = placement else {
            self.hide(app);
            return Ok(());
        };
        if shown.is_none() && !cover_only {
            if self.bounds != Some(bounds) || self.dirty {
                overlay::present(app, bounds, None);
                self.bounds = Some(bounds);
                self.dirty = false;
            }
            return Ok(());
        }
        if self.bounds == Some(bounds) && !self.dirty {
            return Ok(());
        }
        if original && style.position() == Position::Floating {
            style.position = Some(Position::Floating);
            style.removal = Some(style.removal());
            style.mode = "both".into();
        }
        if let Some(shown) = shown {
            style.duration_ms = shown.duration;
        }
        let patch = if compatible && mode == Mode::Solid {
            self.black_cover
                .rect
                .map(effects::Patch::cover)
                .or_else(|| self.padded_patch(settings.presentation.mask_padding))
        } else if compatible && matches!(mode, Mode::Reconstruct | Mode::Blur) {
            self.patch.clone()
        } else {
            None
        };
        let effective_mode = if safe_area.is_some() {
            Some(Mode::Floating)
        } else {
            None
        };
        let caption = Caption {
            captured_at: shown.map_or_else(
                || {
                    if self.latest_capture_time > 0 {
                        self.latest_capture_time
                    } else {
                        crate::stream::unix_ms()
                    }
                },
                |shown| shown.captured_at,
            ),
            cue_id: shown.map_or(0, |shown| shown.id),
            display_until: shown.map_or(0, |shown| shown.display_until),
            source: shown.map_or_else(String::new, |shown| shown.source.clone()),
            text: shown.map_or_else(String::new, |shown| shown.translation.clone()),
            style,
            region: self.crop.unwrap_or_default(),
            visual: Some(VisualData {
                anchor: shown.and_then(|shown| shown.anchor.clone()),
                patch,
                covers: if compatible && mode == Mode::Reconstruct {
                    self.covers.as_ref().clone()
                } else {
                    Vec::new()
                },
                protected: self.objectives.clone(),
                detected: shown.and_then(|shown| shown.detected.clone()),
                // Scale the detected source font against the capture's pixel
                // width. Native overlay bounds can round differently as the
                // target window is moved or resized, which made font size drift.
                viewport_pixels: f64::from(self.source_size.0.max(1)),
                safe_area,
                effective_mode,
            }),
        };
        if !local_overlay {
            // Still publish the caption to StreamOutput for PushFPS composition,
            // but leave the desktop overlay HWND hidden to avoid drawing it twice.
            overlay::update(app, caption);
            self.bounds = Some(bounds);
        } else if self.bounds == Some(bounds) {
            overlay::update(app, caption);
        } else {
            overlay::present(app, bounds, Some(caption));
            self.bounds = Some(bounds);
        }
        self.dirty = false;
        Ok(())
    }

    fn padded_patch(&self, pad: u32) -> Option<effects::Patch> {
        let crop = self.crop?;
        let raw = self.detection.as_ref()?.bounds?;
        let (width, height) = self.crop_pixels;
        let rect = geometry::map(effects::padded(raw, width, height, pad), crop);
        Some(effects::Patch::cover(rect))
    }
}

#[derive(Default)]
struct BlackCover {
    rect: Option<Region>,
    smaller_since: Option<Instant>,
}

impl BlackCover {
    fn update(&mut self, needed: Region, pixels: (u32, u32), now: Instant) -> bool {
        let target = cover_bounds(needed, pixels);
        let previous = self.rect;
        self.rect = Some(match previous {
            None => target,
            Some(current) if !contains(current, needed) => {
                self.smaller_since = None;
                geometry::union(current, target)
            }
            Some(current)
                if target.width * target.height < current.width * current.height * 0.76 =>
            {
                let since = *self.smaller_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= Duration::from_millis(1700) {
                    self.smaller_since = None;
                    target
                } else {
                    current
                }
            }
            Some(current) => {
                self.smaller_since = None;
                current
            }
        });
        self.rect != previous
    }
}

fn cover_bounds(bounds: Region, size: (u32, u32)) -> Region {
    let snap = |start: f64, length: f64, dimension: u32, grid: f64, reserve: f64| {
        let step = grid / f64::from(dimension);
        let reserve = reserve / f64::from(dimension);
        let left = (((start - reserve) / step).floor() * step).max(0.0);
        let right = (((start + length + reserve) / step).ceil() * step).min(1.0);
        (left, right - left)
    };
    let (x, width) = snap(bounds.x, bounds.width, size.0, 16.0, 12.0);
    let (y, height) = snap(bounds.y, bounds.height, size.1, 4.0, 4.0);
    Region {
        x,
        y,
        width,
        height,
    }
}

fn contains(outer: Region, inner: Region) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && outer.x + outer.width >= inner.x + inner.width
        && outer.y + outer.height >= inner.y + inner.height
}

fn stabilize_blur_rows(current: &[Region], previous: &[Region]) -> Vec<Region> {
    if current.len() != previous.len() {
        return current.to_vec();
    }
    current
        .iter()
        .zip(previous)
        .map(|(new, old)| {
            let center_shift = ((new.x + new.width / 2.0) - (old.x + old.width / 2.0)).abs();
            let vertical_shift = ((new.y + new.height / 2.0) - (old.y + old.height / 2.0)).abs();
            if center_shift > 0.055 || vertical_shift > 0.045 {
                return *new;
            }
            // Grow immediately so new glyphs never escape the blur; let a
            // shrinking OCR box settle over several samples to avoid pulsing.
            let blend = |a: f64, b: f64| a + (b - a) * 0.32;
            let left = blend(old.x, new.x).min(new.x);
            let top = blend(old.y, new.y).min(new.y);
            let right = blend(old.x + old.width, new.x + new.width).max(new.x + new.width);
            let bottom = blend(old.y + old.height, new.y + new.height).max(new.y + new.height);
            Region {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            }
        })
        .collect()
}

async fn take_finished<T>(
    job: &mut Option<JoinHandle<T>>,
) -> Option<Result<T, tokio::task::JoinError>> {
    Some(job.take()?.await)
}

pub fn clean_source(app: &AppHandle, source: &Source) -> bool {
    matches!(source, Source::Window(_) | Source::CaptureCard(_)) || overlay::monitor_is_clean(app)
}

fn safe_band(region: Region) -> Option<Region> {
    let upper = region.y;
    let lower = 1.0 - region.y - region.height;
    let (y, height) = if upper >= lower {
        (0.0, upper)
    } else {
        (1.0 - lower, lower)
    };
    (height >= 0.085).then_some(Region {
        x: 0.0,
        y,
        width: 1.0,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_rows_expand_without_delay_then_shrink_smoothly() {
        let old = Region {
            x: 0.20,
            y: 0.80,
            width: 0.40,
            height: 0.05,
        };
        let expanded = Region { width: 0.50, ..old };
        let result = stabilize_blur_rows(&[expanded], &[old])[0];
        assert_eq!(result.x, old.x);
        assert_eq!(result.x + result.width, expanded.x + expanded.width);

        let smaller = Region {
            x: 0.25,
            y: 0.802,
            width: 0.36,
            height: 0.045,
        };
        let result = stabilize_blur_rows(&[smaller], &[expanded])[0];
        assert!(result.width > smaller.width);
        assert!(result.width < expanded.width);
        assert!(result.y > expanded.y && result.y < smaller.y);
    }

    #[test]
    fn hides_growing_text_immediately_but_keeps_the_cover_through_short_cues() {
        let time = Instant::now();
        let size = (1920, 1080);
        let mut cover = BlackCover::default();
        let narrow = Region {
            x: 0.4,
            y: 0.81,
            width: 0.2,
            height: 0.05,
        };
        let wide = Region {
            x: 0.26,
            width: 0.48,
            ..narrow
        };
        assert!(cover.update(narrow, size, time));
        assert!(!cover.update(Region { x: 0.402, ..narrow }, size, time));
        assert!(cover.update(wide, size, time));
        let extended = cover.rect.unwrap();
        assert!(contains(extended, wide));
        for milliseconds in [80, 300, 900, 1400] {
            assert!(!cover.update(narrow, size, time + Duration::from_millis(milliseconds)));
            assert_eq!(cover.rect, Some(extended));
        }
        assert!(cover.update(narrow, size, time + Duration::from_millis(1800)));
        assert!(contains(cover.rect.unwrap(), narrow));
        assert!(cover.rect.unwrap().width < extended.width);
    }
}
