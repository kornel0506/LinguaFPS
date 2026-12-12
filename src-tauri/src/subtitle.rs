use std::time::{Duration, Instant};

pub fn clean(text: &str) -> String {
    text.lines()
        .map(|line| {
            line.split_whitespace()
                .map(|word| {
                    word.chars()
                        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}' | '\u{feff}'))
                        .collect::<String>()
                })
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|line| line.chars().any(char::is_alphanumeric))
        .take(10)
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(1600)
        .collect()
}
fn fingerprint(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
pub fn similar(a: &str, b: &str, threshold: f64) -> bool {
    let (a, b) = (fingerprint(a), fingerprint(b));
    a == b
        || (a.chars().count().min(b.chars().count()) >= 16
            && strsim::normalized_levenshtein(&a, &b) >= threshold)
}

pub fn same_caption(a: &str, b: &str) -> bool {
    fn fold_mixed_characters(text: &str) -> String {
        text.split(|c: char| !c.is_alphanumeric())
            .flat_map(|word| {
                let mixed = word.chars().filter(|c| c.is_alphabetic()).take(2).count() == 2
                    && word.chars().any(|c| matches!(c, '0' | '1'));
                word.chars()
                    .flat_map(char::to_lowercase)
                    .map(move |c| match (mixed, c) {
                        (true, '0') => 'o',
                        (true, '1') => 'l',
                        _ => c,
                    })
            })
            .collect()
    }
    fingerprint(a) == fingerprint(b)
        || (a.bytes().chain(b.bytes()).any(|c| matches!(c, b'0' | b'1'))
            && fold_mixed_characters(a) == fold_mixed_characters(b))
}

pub fn speaker_label(line: &str) -> Option<(&str, &str)> {
    let (name, body) = line.split_once([':', '：'])?;
    let name = name.trim();
    (name.chars().count() <= 32
        && name.split_whitespace().count() <= 4
        && name.starts_with(char::is_uppercase)
        && name.split_whitespace().skip(1).all(|word| {
            word.starts_with(|ch: char| ch.is_uppercase() || ch.is_ascii_digit() || ch == '#')
        })
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '\'' | '’' | '.' | '#')))
    .then_some((name, body.trim_start()))
}

#[derive(Default)]
pub struct SpeakerNames(Vec<String>);

impl SpeakerNames {
    pub fn restore(&mut self, line: &str) -> String {
        let Some((prefix, body)) = line.split_once([':', '：']) else {
            return line.into();
        };
        let prefix = prefix.trim();
        if prefix.chars().count() > 32 || prefix.is_empty() {
            return line.into();
        }
        let key = name_fingerprint(prefix);
        if let Some(name) = self.0.iter().find(|name| name_fingerprint(name) == key) {
            return format!("{name}: {}", body.trim_start());
        }
        if let Some((name, _)) = speaker_label(line) {
            if self.0.len() >= 32 {
                self.0.remove(0);
            }
            self.0.push(name.into());
        }
        line.into()
    }
}

fn name_fingerprint(name: &str) -> String {
    let has_lowercase = name.chars().any(char::is_lowercase);
    name.chars()
        .enumerate()
        .flat_map(|(index, ch)| {
            match ch {
                '|' => 'l',
                'I' if index > 0 && has_lowercase => 'l',
                '0' if has_lowercase => 'o',
                '1' if has_lowercase => 'l',
                _ => ch,
            }
            .to_lowercase()
        })
        .collect()
}

pub struct Utterance<'a> {
    pub speaker: Option<&'a str>,
    pub body: String,
}

impl Utterance<'_> {
    pub fn text(&self) -> String {
        match self.speaker {
            Some(name) => format!("{name}: {}", self.body),
            None => self.body.clone(),
        }
    }
}

pub fn utterances(text: &str) -> Vec<Utterance<'_>> {
    let mut parts: Vec<Utterance<'_>> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if let Some((name, body)) = speaker_label(line) {
            parts.push(Utterance {
                speaker: Some(name),
                body: body.into(),
            });
        } else if let Some(part) = parts.last_mut() {
            if !part.body.is_empty() {
                part.body.push('\n');
            }
            part.body.push_str(line);
        } else {
            parts.push(Utterance {
                speaker: None,
                body: line.into(),
            });
        }
    }
    parts.retain(|part| !part.body.is_empty());
    parts
}

fn has_part(parts: &[Utterance<'_>], target: &Utterance<'_>) -> bool {
    parts.iter().any(|part| {
        part.speaker
            .zip(target.speaker)
            .is_some_and(|(name, other)| same_caption(name, other))
            && same_caption(&part.body, &target.body)
    })
}

pub fn same_screen(a: &str, b: &str) -> bool {
    if same_caption(a, b) {
        return true;
    }
    if !a.contains('\n') || !b.contains('\n') {
        return false;
    }
    let (a, b) = (utterances(a), utterances(b));
    a.len() > 1
        && a.len() == b.len()
        && a.iter().all(|part| has_part(&b, part))
        && b.iter().all(|part| has_part(&a, part))
}

// A translated speaker can stay visible when another speaker joins the same frame.
pub fn screen_contains(current: &str, translated: &str) -> bool {
    if same_screen(current, translated) {
        return true;
    }
    if !current.contains('\n') || translated.is_empty() {
        return false;
    }
    let (current, translated) = (utterances(current), utterances(translated));
    current.len() > translated.len()
        && !translated.is_empty()
        && translated.iter().all(|part| has_part(&current, part))
}

pub fn shares_utterance(a: &str, b: &str) -> bool {
    same_screen(a, b) || {
        let (a, b) = (utterances(a), utterances(b));
        a.iter().any(|part| has_part(&b, part))
    }
}

pub fn reading_time(text: &str, maximum: u64) -> Duration {
    let characters = text.chars().filter(|ch| !ch.is_whitespace()).count() as u64;
    Duration::from_millis((580 + characters * 53).clamp(1300, 4800).min(maximum))
}

pub fn short_caption(text: &str) -> bool {
    let mut rows = text.lines().filter(|row| !row.trim().is_empty());
    let Some(row) = rows.next() else {
        return false;
    };
    if rows.next().is_some() {
        return false;
    }
    let body = speaker_label(row).map_or(row, |(_, body)| body);
    let length = body
        .chars()
        .filter(|ch| ch.is_alphanumeric())
        .take(4)
        .count();
    (1..=3).contains(&length)
        && body
            .chars()
            .any(|ch| ch.is_uppercase() || ch.is_lowercase() || ch.is_ascii_digit())
}

#[derive(Default)]
pub struct Stabilizer {
    visible: String,
    candidate: String,
    count: u8,
    fast_candidate: bool,
    needs_new_frame: bool,
    candidate_since: Option<Instant>,
    missing_since: Option<Instant>,
    previous: Option<(String, Instant)>,
}
impl Stabilizer {
    pub fn confirms(&self, source: &str) -> bool {
        screen_contains(&self.visible, source)
    }

    pub fn missing(&mut self, now: Instant) {
        self.missing_since.get_or_insert(now);
        self.clear_candidate();
    }

    pub fn observe(
        &mut self,
        sample: String,
        required: u8,
        similarity: f64,
        now: Instant,
    ) -> Option<String> {
        let resumed_after_silence = self.missing_since.take().is_some_and(|start| {
            now.saturating_duration_since(start) >= Duration::from_millis(600)
        });
        if resumed_after_silence {
            self.visible.clear();
            self.previous = None;
        }
        if same_screen(&sample, &self.visible) {
            self.clear_candidate();
            return None;
        }
        let short = short_caption(&sample);
        let brief = short
            && sample
                .trim_end()
                .ends_with(['.', '!', '?', '…', '。', '！', '？']);
        let partial = partial_caption(&sample, &self.visible);
        let (new, old) = (utterances(&sample), utterances(&self.visible));
        let overlap =
            (new.len() > 1 || old.len() > 1) && new.iter().any(|part| has_part(&old, part));
        let gained = new.len() > old.len() && overlap;
        let lost = new.len() < old.len() && overlap;
        let extending = new.len() == 1
            && old.len() == 1
            && new[0].speaker == old[0].speaker
            && !old[0]
                .body
                .ends_with(['.', '!', '?', '…', '。', '！', '？']);
        let extending = extending && {
            let (a, b) = (fingerprint(&new[0].body), fingerprint(&old[0].body));
            b.len() >= 10 && a.len() >= b.len() + 8 && a.starts_with(&b)
        };
        let near = !resumed_after_silence
            && (partial
                || overlap
                || extending
                || nearby_caption(&sample, &self.visible, similarity));
        if near
            && self.previous.as_ref().is_some_and(|(previous, changed)| {
                now.saturating_duration_since(*changed) < Duration::from_millis(750)
                    && same_screen(previous, &sample)
            })
        {
            self.clear_candidate();
            return None;
        }
        // A timer replay of the same OCR reading is not evidence that a tiny fragment was on screen.
        self.needs_new_frame = near || short;
        let fast_after_silence = resumed_after_silence
            && !short
            && sample.split_whitespace().count() >= 5
            && sample
                .split_whitespace()
                .filter(|word| word.chars().filter(|ch| ch.is_alphabetic()).count() >= 3)
                .count()
                >= 3;
        if self.count > 0 && same_screen(&sample, &self.candidate) {
            self.count = self.count.saturating_add(1);
        } else {
            self.candidate = sample;
            self.count = 1;
            self.candidate_since = Some(now);
            self.fast_candidate = resumed_after_silence;
        }
        let required = if fast_after_silence {
            required.min(1)
        } else if self.fast_candidate {
            required.min(2)
        } else if gained {
            required.max(2)
        } else if near {
            required.max(3)
        } else {
            required
        }
        .max(if brief {
            2
        } else if short {
            3
        } else {
            1
        });
        let minimum = Duration::from_millis(if gained {
            120
        } else if lost {
            620
        } else if extending {
            245
        } else if partial {
            420
        } else if near {
            155
        } else {
            0
        })
        .max(Duration::from_millis(if brief {
            65
        } else if short {
            140
        } else {
            0
        }));
        if self.count < required
            || self
                .candidate_since
                .is_some_and(|first| now.saturating_duration_since(first) < minimum)
        {
            return None;
        }
        let old = std::mem::replace(&mut self.visible, std::mem::take(&mut self.candidate));
        self.previous = Some((old, now));
        self.clear_candidate();
        Some(self.visible.clone())
    }

    fn clear_candidate(&mut self) {
        self.candidate.clear();
        self.candidate_since = None;
        self.count = 0;
        self.fast_candidate = false;
        self.needs_new_frame = false;
    }
    pub fn waiting(&self) -> bool {
        self.count > 0 && !self.needs_new_frame
    }
}

fn nearby_caption(next: &str, previous: &str, threshold: f64) -> bool {
    let new = fingerprint(next);
    let old = fingerprint(previous);
    let short_len = new.chars().count().min(old.chars().count());
    (short_len >= 5 && strsim::levenshtein(&new, &old) == 1)
        || (short_len >= 12 && strsim::normalized_levenshtein(&new, &old) >= threshold.min(0.87))
}

fn partial_caption(next: &str, previous: &str) -> bool {
    let new: Vec<_> = next.lines().collect();
    let old: Vec<_> = previous.lines().collect();
    !new.is_empty() && !old.is_empty() && new.len() != old.len() && {
        let (short, long) = if new.len() < old.len() {
            (&new, &old)
        } else {
            (&old, &new)
        };
        long.windows(short.len())
            .any(|lines| lines.iter().zip(short).all(|(a, b)| same_caption(a, b)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restored_names_keep_the_first_legible_spelling() {
        let mut names = SpeakerNames::default();
        assert_eq!(names.restore("Cal: Wait."), "Cal: Wait.");
        assert_eq!(names.restore("Ca|: Stay here."), "Cal: Stay here.");
        assert_eq!(names.restore("CaI: Look."), "Cal: Look.");
        assert_eq!(names.restore("Cam: Look."), "Cam: Look.");
        assert!(screen_contains(
            "Cal: Wait.\nMerrin: I am here.",
            "Cal: Wait!"
        ));
        assert!(!screen_contains(
            "Cal: Wait!",
            "Cal: Wait.\nMerrin: I am here."
        ));
    }
    #[test]
    fn stabilizes_noise_clears_and_can_redisplay() {
        let mut s = Stabilizer::default();
        let t = Instant::now();
        let text = "Mara: We have to go now!";
        assert_eq!(s.observe(text.into(), 2, 0.9, t), None);
        assert_eq!(
            s.observe("Mara: We have to go n0w!".into(), 2, 0.9, t),
            Some(text.into())
        );
        assert_eq!(s.observe(text.into(), 2, 0.9, t), None);
        s.missing(t);
        assert_eq!(
            s.observe(text.into(), 1, 0.9, t + Duration::from_millis(450)),
            None
        );
        s.missing(t + Duration::from_secs(1));
        assert_eq!(
            s.observe(text.into(), 1, 0.9, t + Duration::from_secs(2)),
            Some(text.into())
        );
    }
    #[test]
    fn preserves_multiline_dialogue() {
        assert_eq!(
            clean("  Mara:   Állj! \r\n —  Ki vagy?\n ..."),
            "Mara: Állj!\n— Ki vagy?"
        );
        assert!(!similar("Wait", "What", 0.7));
    }

    #[test]
    fn a_tiny_fragment_after_blank_needs_separate_frames() {
        let mut state = Stabilizer::default();
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        assert!(
            state
                .observe("Keep moving.".into(), 1, 0.9, start)
                .is_some()
        );
        state.missing(time(80));
        assert!(state.observe("zxq".into(), 1, 0.9, time(160)).is_none());
        assert!(!state.waiting());
        assert!(state.observe("zxq".into(), 1, 0.9, time(240)).is_none());
        state.missing(time(320));
        assert!(state.observe("zxq".into(), 1, 0.9, time(480)).is_none());
        state.missing(time(560));
        assert!(state.observe("No!".into(), 1, 0.9, time(640)).is_none());
        assert_eq!(
            state.observe("No!".into(), 1, 0.9, time(720)),
            Some("No!".into())
        );
        assert!(
            state
                .observe("Mara: yes".into(), 1, 0.9, time(800))
                .is_none()
        );
        assert!(
            state
                .observe("Mara: yes".into(), 1, 0.9, time(880))
                .is_none()
        );
        assert_eq!(
            state.observe("Mara: yes".into(), 1, 0.9, time(960)),
            Some("Mara: yes".into())
        );
        assert!(!short_caption("停止"));
        assert!(short_caption("X y Z"));
    }

    #[test]
    fn complete_dialogue_after_a_long_blank_is_accepted_on_first_sample() {
        let mut state = Stabilizer::default();
        let start = Instant::now();
        let time = |ms| start + Duration::from_millis(ms);
        assert_eq!(
            state.observe("We should cross the bridge now.".into(), 1, 0.9, start),
            Some("We should cross the bridge now.".into())
        );
        state.missing(time(100));
        assert_eq!(
            state.observe("We should cross the bridge soon.".into(), 4, 0.9, time(750)),
            Some("We should cross the bridge soon.".into())
        );
    }

    #[test]
    fn single_frame_character_errors_and_partial_rows_do_not_replace_a_caption() {
        let mut state = Stabilizer::default();
        let t = Instant::now();
        assert!(
            state
                .observe("Stay here\nI will look around.".into(), 1, 0.9, t)
                .is_some()
        );
        assert!(
            state
                .observe("Stay here".into(), 1, 0.9, t + Duration::from_millis(80))
                .is_none()
        );
        assert!(!state.waiting());
        assert!(
            state
                .observe("Stay here".into(), 1, 0.9, t + Duration::from_millis(160))
                .is_none()
        );
        assert!(
            state
                .observe("Stay here!".into(), 1, 0.9, t + Duration::from_millis(240))
                .is_none()
        );
        assert!(
            state
                .observe("Stay here!".into(), 1, 0.9, t + Duration::from_millis(520))
                .is_some()
        );
        assert!(
            state
                .observe("Stav here".into(), 1, 0.9, t + Duration::from_millis(600))
                .is_none()
        );
        assert!(!state.waiting());
        assert!(
            state
                .observe(
                    "Come with me".into(),
                    1,
                    0.9,
                    t + Duration::from_millis(680)
                )
                .is_some()
        );
    }

    #[test]
    fn a_real_small_change_is_allowed_without_bouncing_to_the_previous_reading() {
        let mut state = Stabilizer::default();
        let t = Instant::now();
        assert!(state.observe("I can do that".into(), 1, 0.90, t).is_some());
        for ms in [80, 160] {
            assert!(
                state
                    .observe(
                        "I can't do that".into(),
                        1,
                        0.90,
                        t + Duration::from_millis(ms)
                    )
                    .is_none()
            );
        }
        assert!(
            state
                .observe(
                    "I can't do that".into(),
                    1,
                    0.90,
                    t + Duration::from_millis(240)
                )
                .is_some()
        );
        for ms in [320, 400, 480] {
            assert!(
                state
                    .observe(
                        "I can do that".into(),
                        1,
                        0.90,
                        t + Duration::from_millis(ms)
                    )
                    .is_none()
            );
        }
        assert!(!same_caption("Gate 1", "Gate 2"));
    }

    #[test]
    fn keeps_two_speakers_when_ocr_reorders_them_or_loses_a_row_briefly() {
        let start = Instant::now();
        let two = "Cal: Wait by the ship.\nMerrin: I will be there soon.";
        let reversed = "Merrin: I will be there soon.\nCal: Wait by the ship.";
        assert!(same_screen(two, reversed));
        assert!(!same_screen(
            two,
            "Cal: Wait by the ship.\nMerrin: Leave without me."
        ));
        let mut guard = Stabilizer::default();
        assert_eq!(
            guard.observe(two.into(), 1, 0.9, start).as_deref(),
            Some(two)
        );
        for (ms, sample) in [
            (80, reversed),
            (160, "Cal: Wait by the ship."),
            (300, "Cal: Wait by the ship."),
            (520, "Cal: Wait by the ship."),
            (580, two),
        ] {
            assert!(
                guard
                    .observe(sample.into(), 1, 0.9, start + Duration::from_millis(ms))
                    .is_none()
            );
        }
        assert!(reading_time(two, 5200) > reading_time("Cal: Wait!", 5200));
        assert_eq!(reading_time(two, 400), Duration::from_millis(400));
    }
}
