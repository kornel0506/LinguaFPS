use super::geometry::{self, Anchor, Detection, Line};
use crate::config::Region;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct Tracker {
    lane: Option<Anchor>,
    primary_lane: Option<Anchor>,
    dialogue_confirmed: bool,
    candidate: Option<LaneCandidate>,
    visible: bool,
    missing_since: Option<Instant>,
    objectives: Vec<Region>,
    objective_history: Vec<Objective>,
}

#[derive(Clone)]
struct Objective {
    text: String,
    rect: Region,
    seen: Instant,
}

pub struct Observation {
    pub detection: Detection,
    pub anchor: Anchor,
    pub relocated: bool,
    pub style_eligible: bool,
    pub cover_eligible: bool,
}

pub struct Search {
    pub min_y: f64,
    pub viewport: Option<Region>,
    pub objective_view: Option<Region>,
}

impl Search {
    fn primary(&self, anchor: &Anchor) -> bool {
        self.viewport.is_some_and(|view| {
            let center = (anchor.bounds.x + anchor.bounds.width / 2.0 - view.x) / view.width;
            (0.32..=0.68).contains(&center)
        })
    }
}

struct Block {
    observation: Observation,
    score: f64,
    dialogue: bool,
    preferred: bool,
    primary: bool,
    speaker_caption: bool,
    subtitle_lane: bool,
    world_text: bool,
}

#[derive(Clone)]
struct LaneCandidate {
    anchor: Anchor,
    first_text: String,
    since: Instant,
}

impl Tracker {
    pub fn layout_anchor(&self, current: &Anchor, align_to_rows: bool) -> Anchor {
        let Some(mut anchor) = self.lane.clone() else {
            return current.clone();
        };
        let Some(first) = current.lines.first() else {
            return anchor;
        };
        // Keep the horizontal alignment stable when a new cue wraps or unwraps.
        // Its vertical position comes from the rows that are actually visible.
        let tolerance = (first.height * 0.55).clamp(0.010, 0.019);
        if align_to_rows
            || anchor.lines.len() != current.lines.len()
            || (first.y - anchor.bounds.y).abs() > tolerance
        {
            anchor.bounds.y = first.y;
            anchor.bounds.height = current
                .lines
                .iter()
                .map(|line| line.y + line.height - first.y)
                .fold(first.height, f64::max);
            anchor.lines.clone_from(&current.lines);
            anchor.speaker = current.speaker;
        }
        anchor
    }

    pub fn objectives(&self) -> &[Region] {
        &self.objectives
    }

    pub fn has_observation(&self) -> bool {
        self.visible && self.missing_since.is_none()
    }

    pub fn cover_visible(&self, now: Instant) -> bool {
        self.visible
            && self.missing_since.is_none_or(|missed| {
                now.saturating_duration_since(missed) < Duration::from_millis(180)
            })
    }

    pub fn observe(
        &mut self,
        detection: Detection,
        crop: Region,
        pixel_height: u32,
        search: Search,
        smoothing: f64,
        now: Instant,
    ) -> Option<Observation> {
        self.objective_history
            .retain(|item| now.saturating_duration_since(item.seen) < Duration::from_secs(15));
        let (in_lane, alternative) = blocks(
            detection,
            crop,
            pixel_height,
            &search,
            self.lane.as_ref(),
            self.dialogue_confirmed
                .then(|| self.lane.as_ref())
                .flatten()
                .and_then(|anchor| anchor.lines.last().copied()),
            &mut self.objectives,
            &mut self.objective_history,
            now,
        );
        let mut relocated = false;
        let selected = if self.lane.is_none() {
            alternative
        } else {
            let returning_to_dialogue =
                self.lane.as_ref().is_some_and(|lane| !search.primary(lane))
                    && alternative.as_ref().is_some_and(|block| {
                        block.primary
                            && (block.dialogue
                                || has_conversational_words(&block.observation.detection.text))
                    });
            let can_try_alternative = returning_to_dialogue
                || in_lane
                    .as_ref()
                    .is_none_or(|block| !block.dialogue && !self.dialogue_confirmed);
            if can_try_alternative
                && alternative.as_ref().is_some_and(|block| {
                    self.confirm_alternative(block, in_lane.is_none() || returning_to_dialogue, now)
                })
            {
                relocated = true;
                alternative
            } else {
                if !can_try_alternative || alternative.is_none() {
                    self.candidate = None;
                }
                in_lane
            }
        };
        let Some(block) = selected else {
            if self.visible {
                self.missing_since.get_or_insert(now);
            }
            return None;
        };
        let mut observation = block.observation;
        relocated |= block.primary
            && block.dialogue
            && self.lane.as_ref().is_some_and(|lane| !search.primary(lane));
        if self.lane.is_none() || relocated {
            self.lane = Some(observation.anchor.clone());
            self.dialogue_confirmed = false;
            self.candidate = None;
        } else if let Some(lane) = &self.lane {
            stabilize(&mut observation.anchor, lane, smoothing);
        }
        observation.style_eligible = block.preferred
            && (block.primary || search.viewport.is_none() && search.objective_view.is_some())
            && (block.dialogue || self.dialogue_confirmed)
            && has_conversational_words(&observation.detection.text);
        observation.cover_eligible = block.dialogue || observation.style_eligible;
        self.dialogue_confirmed |= block.dialogue;
        if block.primary && (block.dialogue || self.primary_lane.is_none()) {
            self.primary_lane.clone_from(&self.lane);
        }
        self.visible = true;
        self.missing_since = None;
        observation.relocated = relocated;
        Some(observation)
    }

    fn confirm_alternative(&mut self, block: &Block, previous_missing: bool, now: Instant) -> bool {
        let anchor = &block.observation.anchor;
        if self
            .candidate
            .as_ref()
            .is_none_or(|candidate| lane_score(anchor, &candidate.anchor).is_none())
        {
            self.candidate = Some(LaneCandidate {
                anchor: anchor.clone(),
                first_text: block.observation.detection.text.clone(),
                since: now,
            });
            return false;
        }
        let candidate = self.candidate.as_ref().unwrap();
        let elapsed = now.saturating_duration_since(candidate.since);
        (block.primary
            && elapsed >= Duration::from_millis(95)
            && self
                .primary_lane
                .as_ref()
                .is_some_and(|lane| lane_score(anchor, lane).is_some()))
            || (block.dialogue && elapsed >= Duration::from_millis(145))
            || (previous_missing
                && block.preferred
                && elapsed >= Duration::from_millis(320)
                && has_conversational_words(&candidate.first_text)
                && has_conversational_words(&block.observation.detection.text)
                && materially_different(&candidate.first_text, &block.observation.detection.text))
    }

    pub fn expired(&self, now: Instant) -> bool {
        self.missing_since
            .is_some_and(|start| now.saturating_duration_since(start) >= Duration::from_millis(460))
    }

    pub fn clear_visible(&mut self) {
        self.visible = false;
        self.missing_since = None;
    }
}

fn blocks(
    detection: Detection,
    crop: Region,
    pixel_height: u32,
    search: &Search,
    lane: Option<&Anchor>,
    previous_dialogue: Option<Region>,
    objectives: &mut Vec<Region>,
    history: &mut Vec<Objective>,
    now: Instant,
) -> (Option<Block>, Option<Block>) {
    let mut lines: Vec<_> = detection
        .lines
        .into_iter()
        .filter(|line| {
            line.text.chars().any(char::is_alphabetic)
                && line.rect.height * pixel_height as f64 >= 4.0
                && !search.viewport.is_some_and(|view| {
                    let rect = geometry::map(line.rect, crop);
                    // Phone and notification panels have their own lane on the lower right.
                    let side_panel = rect.x >= view.x + 0.60 * view.width
                        && rect.x + rect.width / 2.0 >= view.x + 0.77 * view.width
                        && rect.y >= view.y + 0.66 * view.height;
                    side_panel
                })
        })
        .collect();
    lines.sort_by(|a, b| {
        a.rect
            .y
            .total_cmp(&b.rect.y)
            .then_with(|| a.rect.x.total_cmp(&b.rect.x))
    });
    // Exclude HUD lines before grouping them into utterances or making replacement masks.
    objectives.clear();
    if let Some(view) = search.objective_view {
        let mut dialogue_above: Option<(Region, Region)> = None;
        lines.retain(|line| {
            let rect = geometry::map(line.rect, crop);
            let has_speaker = crate::subtitle::speaker_label(&line.text).is_some();
            let fragment = line.text.split_whitespace().count() == 1
                && line
                    .text
                    .chars()
                    .all(|ch| ch.is_alphanumeric() || ch == '-');
            let remembered = history.iter_mut().find(|item| {
                if has_speaker {
                    return false;
                }
                let distance_y = (item.rect.y - rect.y).abs();
                let held = objective_cover(&item.text, item.rect, view);
                let same_text = (center_x(item.rect) - center_x(rect)).abs() <= 0.09 * view.width
                    && (crate::subtitle::same_caption(&item.text, &line.text)
                        || crate::subtitle::similar(&item.text, &line.text, 0.83));
                let same_fragment = fragment
                    && distance_y <= 0.012 * view.height
                    && (held.x..=held.x + held.width).contains(&center_x(rect));
                // The text of a new instruction can be completely different, while its UI lane stays fixed.
                let same_slot = distance_y <= 0.018 * view.height
                    && (center_x(item.rect) - center_x(rect)).abs() <= 0.11 * view.width
                    && (0.72..=1.38).contains(&(rect.height / item.rect.height));
                distance_y <= 0.026 * view.height && (same_text || same_fragment || same_slot)
            });
            if let Some(item) = remembered {
                if !fragment {
                    item.rect = rect;
                    item.text.clone_from(&line.text);
                }
                item.seen = now;
                objectives.push(geometry::union(
                    objective_cover(&item.text, item.rect, view),
                    rect,
                ));
                return false;
            }
            let previous = dialogue_above
                .map(|(_, mapped)| mapped)
                .or(previous_dialogue);
            let continues = dialogue_above.is_some_and(|(prior, _)| {
                adjacent(prior, line.rect, crop.height)
                    || wrapped_continuation(prior, line, crop.height)
            });
            if bottom_objective(&line.text, rect, view, previous, continues) {
                objectives.push(objective_cover(&line.text, rect, view));
                if history.len() == 16 {
                    history.remove(0);
                }
                history.push(Objective {
                    text: line.text.clone(),
                    rect,
                    seen: now,
                });
                return false;
            }
            if continues || sounds_like_dialogue(&line.text) {
                dialogue_above = Some((line.rect, rect));
            }
            true
        });
    }
    let mut groups: Vec<Vec<Line>> = Vec::new();
    for line in lines {
        let joined = groups.iter_mut().rev().find(|group| {
            group.len() < 4
                && (adjacent(group.last().unwrap().rect, line.rect, crop.height)
                    || wrapped_continuation(group.last().unwrap().rect, &line, crop.height)
                    || grouped_speakers(group, &line, crop, search))
        });
        if let Some(group) = joined {
            group.push(line);
        } else {
            groups.push(vec![line]);
        }
    }
    let mut local: Option<Block> = None;
    let mut alternative: Option<Block> = None;
    for mut block in groups.into_iter().filter_map(|lines| {
        let bounds = lines.iter().map(|line| line.rect).reduce(geometry::union)?;
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let words = lines
            .iter()
            .map(|line| line.words.len())
            .sum::<usize>()
            .min(8) as f64;
        let x = bounds.x + bounds.width / 2.0;
        let y = bounds.y + bounds.height / 2.0;
        let detection = Detection {
            text,
            lines,
            bounds: Some(bounds),
        };
        let anchor = geometry::anchor(&detection, crop)?;
        let preferred = anchor.bounds.y + anchor.bounds.height >= search.min_y;
        let primary = search.primary(&anchor);
        let dialogue = sounds_like_dialogue(&detection.text);
        let speaker_caption = detection
            .lines
            .iter()
            .any(|line| crate::subtitle::speaker_label(&line.text).is_some());
        // World-space signs and clothing can look like prose to OCR. Only accept
        // an unlabelled alternative inside the lower, centered subtitle lane.
        let subtitle_lane = search.viewport.is_none_or(|view| {
            let center = (anchor.bounds.x + anchor.bounds.width / 2.0 - view.x) / view.width;
            let bottom = (anchor.bounds.y + anchor.bounds.height - view.y) / view.height;
            (0.28..=0.72).contains(&center) && bottom >= 0.69
        });
        let world_text = !speaker_caption && looks_like_world_text(&detection.text);
        let score = -(x - 0.5).abs() * 4.0 - (y - 0.64).abs() * 1.8
            + words * 0.14
            + if dialogue { 1.4 } else { 0.0 };
        Some(Block {
            observation: Observation {
                detection,
                anchor,
                relocated: false,
                style_eligible: false,
                cover_eligible: false,
            },
            score,
            dialogue,
            preferred,
            primary,
            speaker_caption,
            subtitle_lane,
            world_text,
        })
    }) {
        if block.world_text {
            continue;
        }
        let slot = if let Some(spatial) =
            lane.and_then(|lane| lane_score(&block.observation.anchor, lane))
        {
            block.score += spatial;
            &mut local
        } else if (block.preferred || block.dialogue)
            && (block.speaker_caption
                || block.subtitle_lane
                    && (block.dialogue
                        || has_conversational_words(&block.observation.detection.text)
                        || block.observation.detection.text.split_whitespace().count() == 1
                            && block
                                .observation
                                .detection
                                .text
                                .ends_with(['!', '?', '！', '？'])))
        {
            &mut alternative
        } else {
            continue;
        };
        if slot
            .as_ref()
            .is_none_or(|current| current.score < block.score)
        {
            *slot = Some(block);
        }
    }
    (local, alternative)
}

fn bottom_objective(
    text: &str,
    rect: Region,
    view: Region,
    dialogue_above: Option<Region>,
    continues_dialogue: bool,
) -> bool {
    let center = (center_x(rect) - view.x) / view.width;
    let height = (rect.y - view.y) / view.height;
    let text = text.trim();
    if height < 0.73
        || !(0.28..=0.72).contains(&center)
        || crate::subtitle::speaker_label(text).is_some()
    {
        return false;
    }
    if !continues_dialogue
        && dialogue_above.is_some_and(|previous| {
            let gap = rect.y - previous.y - previous.height;
            gap >= (0.023 * view.height).max(previous.height * 0.55)
                && gap <= 0.18 * view.height
                && (center_x(rect) - center_x(previous)).abs() <= 0.13 * view.width
                && rect.height <= previous.height * 1.05
                && rect.width <= (view.width * 0.55).min(previous.width * 0.88)
        })
    {
        return true;
    }
    if text.ends_with(['?', '…', '？', '"', '”', '»']) {
        return false;
    }
    let words: Vec<_> = text.split_whitespace().collect();
    if !(2..=6).contains(&words.len()) {
        return false;
    }
    // At startup only protect an unknown isolated label on strong HUD-format evidence.
    let cased_letters = text
        .chars()
        .filter(|ch| ch.is_uppercase() || ch.is_lowercase())
        .count();
    let banner = cased_letters >= 6 && !text.chars().any(char::is_lowercase);
    if height >= 0.85 && rect.width <= 0.45 * view.width && banner {
        return true;
    }
    let verb = words[0]
        .trim_matches(|c: char| !c.is_alphabetic())
        .to_lowercase();
    let travel = [
        "go", "head", "drive", "return", "walk", "ride", "travel", "get",
    ]
    .contains(&verb.as_str())
        && words.len() >= 3
        && words[1].eq_ignore_ascii_case("to");
    let action = [
        "rob",
        "loot",
        "steal",
        "escape",
        "evade",
        "lose",
        "retrieve",
        "deliver",
        "collect",
        "eliminate",
        "defeat",
        "destroy",
        "investigate",
        "interact",
        "equip",
        "press",
        "hold",
        "tap",
        "talk",
        "meet",
        "drive",
        "follow",
        "reach",
        "return",
        "enter",
        "find",
        "unlock",
        "open",
        "hack",
        "search",
        "protect",
        "defend",
        "use",
        "chase",
        "bring",
        "take",
    ]
    .contains(&verb.as_str());
    let direct_address = words.iter().skip(1).any(|word| {
        matches!(
            word.trim_matches(|ch: char| !ch.is_alphabetic())
                .to_ascii_lowercase()
                .as_str(),
            "me" | "us" | "you" | "your" | "i" | "we" | "please" | "buddy"
        )
    });
    let just_below_dialogue = dialogue_above.is_some_and(|previous| {
        let gap = rect.y - (previous.y + previous.height);
        (-0.004 * view.height..=0.12 * view.height).contains(&gap)
            && (center_x(rect) - center_x(previous)).abs() <= 0.15 * view.width
    });
    // A title-cased destination is recognizable even in frames without a subtitle above it.
    let named_destination = travel
        && words[2..].iter().any(|word| {
            word.chars()
                .find(|ch| ch.is_alphabetic())
                .is_some_and(char::is_uppercase)
        });
    let target = words[1]
        .trim_matches(|c: char| !c.is_alphabetic())
        .to_ascii_lowercase();
    let object = words.len() >= 3 && matches!(target.as_str(), "the" | "a" | "an" | "to" | "with");
    let dedicated = matches!(
        verb.as_str(),
        "rob" | "loot" | "steal" | "evade" | "retrieve" | "equip" | "interact" | "press" | "tap"
    );
    let punctuated = text.ends_with(['.', '!', '。', '！']);
    if !(travel || action)
        || direct_address
        || continues_dialogue && !named_destination && !(dedicated && object)
    {
        return false;
    }
    named_destination
        || just_below_dialogue && !punctuated
        || height >= 0.76 && dedicated && (object || !punctuated)
        || height >= 0.80 && object && !punctuated
        || height >= 0.935 && !punctuated
}

fn center_x(rect: Region) -> f64 {
    rect.x + rect.width / 2.0
}

fn objective_cover(text: &str, rect: Region, view: Region) -> Region {
    if text.split_whitespace().count() > 2 {
        return rect;
    }
    // Colored words sometimes disappear from OCR while their white prefix remains.
    let right = (rect.x + rect.width + view.width * 0.09).min(view.x + view.width);
    Region {
        width: right - rect.x,
        ..rect
    }
}

fn wrapped_continuation(previous: Region, current: &Line, crop_height: f64) -> bool {
    let next = current.rect;
    let gap = next.y - previous.y - previous.height;
    let overlap = (next.x + next.width).min(previous.x + previous.width) - next.x.max(previous.x);
    current.text.starts_with(char::is_lowercase)
        && (0.72..=1.38).contains(&(next.height / previous.height))
        && (0.0..=0.075).contains(&(gap * crop_height))
        && gap <= previous.height * 1.45
        && overlap >= 0.55 * previous.width.min(next.width)
}

fn grouped_speakers(group: &[Line], next: &Line, crop: Region, search: &Search) -> bool {
    let Some((name, body)) = crate::subtitle::speaker_label(&next.text) else {
        return false;
    };
    let Some(previous) = group
        .iter()
        .rev()
        .find(|line| crate::subtitle::speaker_label(&line.text).is_some())
    else {
        return false;
    };
    let (other, speech) = crate::subtitle::speaker_label(&previous.text).unwrap();
    let (a, b) = (
        geometry::map(previous.rect, crop),
        geometry::map(next.rect, crop),
    );
    let dialogue = |rect: Region| {
        search.viewport.is_none_or(|view| {
            let center = (rect.x + rect.width / 2.0 - view.x) / view.width;
            (0.24..=0.76).contains(&center) && rect.y >= view.y + view.height * 0.53
        })
    };
    !crate::subtitle::same_caption(name, other)
        && !body.is_empty()
        && !speech.is_empty()
        && (b.y - a.y).abs() <= 0.12
        && (0.65..=1.55).contains(&(a.height / b.height))
        && dialogue(a)
        && dialogue(b)
}

fn sounds_like_dialogue(text: &str) -> bool {
    let words = text.split_whitespace().count();
    let last = text.trim_end_matches(['"', '\'', '”', '’', '»']);
    let sentence = last.ends_with(['.', '!', '?', '…', '。', '！', '？']);
    let contains_prose = words > 1 || text.chars().filter(|ch| ch.is_alphabetic()).count() >= 8;
    (sentence && contains_prose)
        || text.split_once([':', '：']).is_some_and(|(name, speech)| {
            name.chars().count() <= 27 && speech.split_whitespace().count() >= 3
        })
}

fn looks_like_world_text(text: &str) -> bool {
    let letters = text.chars().filter(|ch| ch.is_alphabetic()).count();
    if letters < 6 {
        return false;
    }
    let uppercase = text.chars().filter(|ch| ch.is_uppercase()).count();
    let lowercase = text.chars().filter(|ch| ch.is_lowercase()).count();
    let all_caps = uppercase >= 6 && lowercase == 0;
    let title_words = text
        .split_whitespace()
        .skip(1)
        .filter(|word| {
            let letters: Vec<_> = word.chars().filter(|ch| ch.is_alphabetic()).collect();
            letters.first().is_some_and(|first| first.is_uppercase())
                && letters.iter().skip(1).all(|ch| ch.is_lowercase())
        })
        .count();
    all_caps
        || title_words >= 2
            && !text
                .trim_end()
                .ends_with(['.', '!', '?', '…', '。', '！', '？'])
}

fn materially_different(old: &str, new: &str) -> bool {
    let normalize = |value: &str| {
        value
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    let (a, b) = (normalize(old), normalize(new));
    // OCR changes to a single character or truncation of the same label do not
    // count as a second line from a different speaker or scene.
    !a.contains(&b) && !b.contains(&a) && strsim::normalized_levenshtein(&a, &b) < 0.72
}

fn has_conversational_words(text: &str) -> bool {
    let words = text.split_whitespace().collect::<Vec<_>>();
    (words.len() >= 3
        && words
            .iter()
            .skip(1)
            .filter(|word| word.starts_with(char::is_lowercase))
            .count()
            >= 2)
        || (words.len() == 1
            && text
                .chars()
                .filter(|ch| {
                    ch.is_alphabetic() && !ch.is_ascii() && !ch.is_lowercase() && !ch.is_uppercase()
                })
                .count()
                >= 5)
}

pub fn lane_score(current: &Anchor, lane: &Anchor) -> Option<f64> {
    let row = lane.lines.first()?.height;
    let scale = current.lines.first()?.height / row;
    let (a, b) = (current.bounds, lane.bounds);
    let vertical = vertical_offset(current, lane).abs();
    let horizontal = horizontal_offsets(a, b)
        .into_iter()
        .map(f64::abs)
        .fold(f64::INFINITY, f64::min);
    let tolerance = (row * 0.85).clamp(0.019, 0.040);
    (vertical <= tolerance && horizontal <= 0.075)
        .then_some(-vertical * 22.0 - horizontal * 10.0 - scale.ln().abs().min(2.0) * 0.12)
}

fn horizontal_offsets(a: Region, b: Region) -> [f64; 3] {
    [
        b.x - a.x,
        b.x + b.width / 2.0 - a.x - a.width / 2.0,
        b.x + b.width - a.x - a.width,
    ]
}

fn vertical_offset(current: &Anchor, lane: &Anchor) -> f64 {
    let top = lane.bounds.y - current.bounds.y;
    let bottom = top + lane.bounds.height - current.bounds.height;
    let edge = if top.abs() <= bottom.abs() {
        top
    } else {
        bottom
    };
    // A wrapped caption may grow from either edge or around its center.
    let center = (top + bottom) / 2.0;
    if current.lines.len() != lane.lines.len() && center.abs() < edge.abs() {
        center
    } else {
        edge
    }
}

fn stabilize(current: &mut Anchor, lane: &Anchor, smoothing: f64) {
    let shift_y = vertical_offset(current, lane);
    let bounds = &mut current.bounds;
    let offsets = horizontal_offsets(*bounds, lane.bounds);
    let preferred = offsets[match lane.alignment {
        "left" => 0,
        "right" => 2,
        _ => 1,
    }];
    let shift_x = if preferred.abs() <= 0.025 {
        preferred
    } else {
        offsets
            .into_iter()
            .min_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or(0.0)
    };
    let damp = |shift: f64| {
        if shift.abs() <= 0.012 * smoothing {
            shift
        } else {
            shift * smoothing
        }
    };
    bounds.x = (bounds.x + damp(shift_x)).clamp(0.0, (1.0 - bounds.width).max(0.0));
    bounds.y = (bounds.y + damp(shift_y)).clamp(0.0, (1.0 - bounds.height).max(0.0));
}

fn adjacent(a: Region, b: Region, crop_height: f64) -> bool {
    let gap = b.y - (a.y + a.height);
    let scale = a.height / b.height;
    // OCR read order sometimes yields two widgets on the same row. Only group
    // successive rows of similar size whose horizontal spans agree.
    let overlap = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    (0.60..=1.67).contains(&scale)
        && gap >= -0.20 * a.height
        && gap <= a.height.max(b.height) * 0.92
        && gap * crop_height < 0.035
        && (overlap >= a.width.min(b.width) * 0.42
            || (a.x + a.width / 2.0 - b.x - b.width / 2.0).abs() < 0.09)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::geometry::Word;
    const FULL: Region = Region {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };
    fn search(min_y: f64) -> Search {
        Search {
            min_y,
            viewport: Some(FULL),
            objective_view: Some(FULL),
        }
    }
    fn line(text: &str, x: f64, y: f64, width: f64) -> Line {
        let rect = Region {
            x,
            y,
            width,
            height: 0.042,
        };
        Line {
            text: text.into(),
            rect,
            words: text
                .split_whitespace()
                .map(|text| Word {
                    text: text.into(),
                    rect,
                })
                .collect(),
        }
    }
    fn det(lines: Vec<Line>) -> Detection {
        Detection {
            lines,
            ..Default::default()
        }
    }
    #[test]
    fn groups_dialogue_without_merging_unrelated_hud() {
        let source = det(vec![
            line("Mission equipment status", 0.02, 0.12, 0.26),
            line("Mara: Do not cross the bridge.", 0.30, 0.61, 0.43),
            line("Inventory", 0.02, 0.64, 0.13),
            line("It will break.", 0.42, 0.67, 0.18),
        ]);
        let result = Tracker::default()
            .observe(source, FULL, 540, search(0.55), 0.55, Instant::now())
            .unwrap();
        assert_eq!(
            result.detection.text,
            "Mara: Do not cross the bridge.\nIt will break."
        );
        assert_eq!(result.anchor.lines.len(), 2);
    }

    #[test]
    fn groups_two_simultaneous_speakers_and_ignores_world_text() {
        let both = det(vec![
            line("Lucky: Just like we showed you, okay?", 0.34, 0.82, 0.47),
            line(
                "Frankie: Now here at Delights, you know we love bad boys, right?",
                0.20,
                0.91,
                0.65,
            ),
        ]);
        let found = Tracker::default()
            .observe(both, FULL, 900, search(0.62), 0.55, Instant::now())
            .unwrap();
        assert_eq!(found.detection.lines.len(), 2);
        assert!(found.detection.text.starts_with("Lucky:"));
        assert!(found.detection.text.contains("\nFrankie:"));

        let sign = det(vec![line(
            "STOP CRYING BEFORE GOING BACK TO THE FLOOR.",
            0.53,
            0.26,
            0.28,
        )]);
        assert!(
            Tracker::default()
                .observe(sign, FULL, 900, search(0.62), 0.55, Instant::now())
                .is_none()
        );
        for label in ["WELCOME TO THE DINER", "Ancient Sword Of Kings"] {
            let object_text = det(vec![line(label, 0.30, 0.82, 0.40)]);
            assert!(
                Tracker::default()
                    .observe(object_text, FULL, 900, search(0.62), 0.55, Instant::now())
                    .is_none(),
                "world text should be ignored: {label}"
            );
        }
    }

    #[test]
    fn places_a_single_row_at_its_new_top_after_a_two_row_cue() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        let initial = tracker
            .observe(
                det(vec![
                    line("Mara: We must cross here.", 0.28, 0.750, 0.44),
                    line("The bridge won't hold.", 0.31, 0.805, 0.38),
                ]),
                FULL,
                540,
                search(0.60),
                0.55,
                now,
            )
            .unwrap();
        let next = tracker
            .observe(
                det(vec![line("Mara: Follow me.", 0.34, 0.806, 0.32)]),
                FULL,
                540,
                search(0.60),
                0.55,
                now + Duration::from_millis(250),
            )
            .unwrap();
        assert!(!next.relocated);
        let placed = tracker.layout_anchor(&next.anchor, false);
        assert_eq!(placed.bounds.x, initial.anchor.bounds.x);
        assert_eq!(placed.bounds.y, next.anchor.lines[0].y);
        assert_eq!(placed.lines.len(), 1);
    }

    #[test]
    fn original_rows_can_correct_a_small_offset_within_the_same_lane() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        let initial = tracker
            .observe(
                det(vec![line("Keep moving.", 0.36, 0.774, 0.28)]),
                FULL,
                1080,
                search(0.60),
                0.55,
                now,
            )
            .unwrap();
        let next = tracker
            .observe(
                det(vec![line("Get in the car.", 0.34, 0.780, 0.32)]),
                FULL,
                1080,
                search(0.60),
                0.55,
                now + Duration::from_millis(80),
            )
            .unwrap();
        assert!(!next.relocated);
        assert_eq!(
            tracker.layout_anchor(&next.anchor, false).bounds.y,
            initial.anchor.bounds.y
        );
        let on_source = tracker.layout_anchor(&next.anchor, true);
        assert_eq!(on_source.bounds.y, next.anchor.lines[0].y);
        assert_eq!(on_source.bounds.x, initial.anchor.bounds.x);
    }
    #[test]
    fn excludes_object_in_upper_area_even_before_dialogue_begins() {
        let now = Instant::now();
        let mut track = Tracker::default();
        let item = || {
            det(vec![line(
                "Ancient silver sword of the northern guard",
                0.21,
                0.34,
                0.58,
            )])
        };
        for seconds in 0..3 {
            assert!(
                track
                    .observe(
                        item(),
                        FULL,
                        540,
                        search(0.60),
                        0.55,
                        now + Duration::from_secs(seconds)
                    )
                    .is_none()
            );
        }
        let mut frame = item();
        frame.lines.push(line("Go!", 0.47, 0.77, 0.06));
        let observed = track
            .observe(
                frame,
                FULL,
                540,
                search(0.60),
                0.55,
                now + Duration::from_secs(3),
            )
            .unwrap();
        assert_eq!(observed.detection.text, "Go!");
    }

    #[test]
    fn accepts_dialogue_above_the_preferred_area_in_a_broad_capture() {
        let frame = det(vec![
            line("Mara: Why is the door locked?", 0.28, 0.33, 0.44),
            line("Inventory Relic", 0.39, 0.74, 0.22),
        ]);
        let found = Tracker::default()
            .observe(frame, FULL, 540, search(0.62), 0.55, Instant::now())
            .unwrap();
        assert_eq!(found.detection.text, "Mara: Why is the door locked?");
    }

    #[test]
    fn recovers_from_a_startup_label_without_waiting_for_it_to_disappear() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        let label = || line("Inventory Relic", 0.36, 0.67, 0.28);
        assert!(
            tracker
                .observe(det(vec![label()]), FULL, 540, search(0.62), 0.55, now)
                .is_none()
        );
        let dialogue = || {
            det(vec![
                label(),
                line("Mara: Wait for us at the bridge.", 0.22, 0.85, 0.56),
            ])
        };
        let first = tracker
            .observe(
                dialogue(),
                FULL,
                540,
                search(0.62),
                0.55,
                now + Duration::from_millis(80),
            )
            .unwrap();
        assert_eq!(first.detection.text, "Mara: Wait for us at the bridge.");
        let recovered = tracker
            .observe(
                dialogue(),
                FULL,
                540,
                search(0.62),
                0.55,
                now + Duration::from_millis(240),
            )
            .unwrap();
        assert!(!recovered.relocated);
        assert_eq!(recovered.detection.text, "Mara: Wait for us at the bridge.");
    }

    #[test]
    fn recovers_moved_dialogue_without_punctuation_when_words_change() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        let previous = det(vec![line("Where are we going?", 0.31, 0.78, 0.38)]);
        tracker
            .observe(previous, FULL, 540, search(0.62), 0.55, now)
            .unwrap();
        for (millis, text) in [(80, "meet me outside"), (430, "meet me outslde")] {
            let frame = det(vec![line(text, 0.24, 0.90, 0.51)]);
            assert!(
                tracker
                    .observe(
                        frame,
                        FULL,
                        540,
                        search(0.62),
                        0.55,
                        now + Duration::from_millis(millis)
                    )
                    .is_none()
            );
        }
        let frame = det(vec![line("we have to go now", 0.25, 0.90, 0.50)]);
        let recovered = tracker
            .observe(
                frame,
                FULL,
                540,
                search(0.62),
                0.55,
                now + Duration::from_millis(520),
            )
            .unwrap();
        assert!(recovered.relocated);
        assert_eq!(recovered.detection.text, "we have to go now");
    }
    #[test]
    fn keeps_dialogue_lane_through_silence_and_sustained_item_labels() {
        let now = Instant::now();
        let mut track = Tracker::default();
        let first = det(vec![line("Meet me at the gate.", 0.29, 0.77, 0.42)]);
        track
            .observe(first, FULL, 540, search(0.60), 0.55, now)
            .unwrap();
        let outlier = || det(vec![line("Torches in the inventory", 0.30, 0.65, 0.40)]);
        for offset in [80, 250, 550] {
            assert!(
                track
                    .observe(
                        outlier(),
                        FULL,
                        540,
                        search(0.60),
                        0.55,
                        now + Duration::from_millis(offset)
                    )
                    .is_none()
            );
        }
        assert!(track.expired(now + Duration::from_millis(550)));
        track.clear_visible();
        assert!(
            track
                .observe(
                    outlier(),
                    FULL,
                    540,
                    search(0.60),
                    0.55,
                    now + Duration::from_secs(5)
                )
                .is_none()
        );
        assert!(!track.expired(now + Duration::from_secs(6)));
        let wrapped = det(vec![
            line("Mara: Get everyone", 0.29, 0.774, 0.42),
            line("through the gate.", 0.33, 0.829, 0.34),
        ]);
        let resumed = track
            .observe(
                wrapped,
                FULL,
                540,
                search(0.60),
                0.55,
                now + Duration::from_secs(6),
            )
            .unwrap();
        assert!((resumed.anchor.bounds.y - 0.77).abs() < 1e-6);
        // Effects can continue using the real glyph bounds after the text is aligned.
        assert!((resumed.detection.bounds.unwrap().y - 0.774).abs() < 1e-6);
        assert_eq!(resumed.anchor.lines.len(), 2);

        let centered = det(vec![
            line("It is already too late.", 0.29, 0.741, 0.42),
            line("We have to go.", 0.33, 0.799, 0.34),
        ]);
        let centered = track
            .observe(
                centered,
                FULL,
                540,
                search(0.60),
                0.55,
                now + Duration::from_secs(7),
            )
            .unwrap();
        let rect = centered.anchor.bounds;
        assert!((rect.y + rect.height / 2.0 - 0.791).abs() < 1e-6);
    }
    #[test]
    fn brief_ocr_loss_does_not_remove_the_current_caption() {
        let now = Instant::now();
        let mut track = Tracker::default();
        track
            .observe(
                det(vec![line("Wait here.", 0.31, 0.69, 0.28)]),
                FULL,
                540,
                search(0.0),
                0.55,
                now,
            )
            .unwrap();
        assert!(
            track
                .observe(
                    Detection::default(),
                    FULL,
                    540,
                    search(0.0),
                    0.55,
                    now + Duration::from_millis(80)
                )
                .is_none()
        );
        assert!(!track.expired(now + Duration::from_millis(300)));
        assert!(track.expired(now + Duration::from_millis(550)));
    }

    #[test]
    fn ignores_phone_speech_and_restores_unpunctuated_dialogue_in_the_main_lane() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        let phone = || line("Mara: You need to call me!", 0.72, 0.83, 0.24);
        let observe = |tracker: &mut Tracker, lines, ms| {
            tracker.observe(
                det(lines),
                FULL,
                540,
                search(0.62),
                0.55,
                now + Duration::from_millis(ms),
            )
        };
        assert!(observe(&mut tracker, vec![phone()], 0).is_none());
        let initial = observe(
            &mut tracker,
            vec![line("Meet me by the bridge.", 0.32, 0.80, 0.36)],
            200,
        )
        .unwrap();
        for ms in [280, 440, 700, 1400] {
            assert!(observe(&mut tracker, vec![phone()], ms).is_none());
        }
        tracker.clear_visible();
        let resumed = observe(
            &mut tracker,
            vec![phone(), line("stay where you are", 0.34, 0.80, 0.32)],
            1500,
        )
        .unwrap();
        assert_eq!(resumed.detection.text, "stay where you are");
        assert_eq!(
            tracker.layout_anchor(&resumed.anchor, false),
            initial.anchor
        );
    }

    #[test]
    fn skips_the_bottom_objective_when_no_one_is_speaking() {
        let now = Instant::now();
        let mut tracker = Tracker::default();
        let hint = || line("Drive to town", 0.43, 0.946, 0.14);
        assert!(
            tracker
                .observe(det(vec![hint()]), FULL, 540, search(0.62), 0.55, now)
                .is_none()
        );
        let dialogue = line("Vicki: Take the next left.", 0.31, 0.887, 0.38);
        let found = tracker
            .observe(
                det(vec![dialogue, hint()]),
                FULL,
                540,
                search(0.62),
                0.55,
                now,
            )
            .unwrap();
        assert_eq!(found.detection.text, "Vicki: Take the next left.");
        assert!(found.style_eligible);
    }

    #[test]
    fn protects_a_robbery_objective_below_wrapped_dialogue_and_when_it_is_alone() {
        let now = Instant::now();
        let objective = || line("Rob the diner", 0.39, 0.869, 0.18);
        let sample = |tracker: &mut Tracker, lines, offset| {
            tracker.observe(
                det(lines),
                FULL,
                516,
                search(0.62),
                0.55,
                now + Duration::from_millis(offset),
            )
        };
        assert!(sample(&mut Tracker::default(), vec![objective()], 0).is_none());
        let mut tracker = Tracker::default();
        let observed = sample(
            &mut tracker,
            vec![
                line("Jason: This is a robbery,", 0.29, 0.566, 0.38),
                line(
                    "do everything we say and nobody'll get hurt!",
                    0.13,
                    0.661,
                    0.70,
                ),
                objective(),
            ],
            80,
        )
        .unwrap();
        assert_eq!(observed.detection.lines.len(), 2);
        assert!(observed.detection.text.contains("get hurt"));
        assert_eq!(tracker.objectives(), [objective().rect]);
        assert!(
            sample(
                &mut tracker,
                vec![line("Rob the dlner", 0.39, 0.870, 0.18)],
                160
            )
            .is_none()
        );
        assert!(!tracker.objectives().is_empty());
        assert!(sample(&mut tracker, vec![line("diner", 0.48, 0.871, 0.08)], 200).is_none());
        assert!(tracker.cover_visible(now + Duration::from_millis(260)));
        assert!(!tracker.cover_visible(now + Duration::from_millis(390)));
        let dialogue = sample(
            &mut Tracker::default(),
            vec![line("Follow me to the car.", 0.37, 0.82, 0.24)],
            600,
        )
        .unwrap();
        assert_eq!(dialogue.detection.text, "Follow me to the car.");
    }

    #[test]
    fn protects_changing_words_in_the_same_hud_slot_without_a_keyword_list() {
        let now = Instant::now();
        let dialogue = || line("Keep both hands where I can see them.", 0.21, 0.70, 0.58);
        let objective = |text| line(text, 0.36, 0.85, 0.28);
        let mut tracker = Tracker::default();
        let observe = |tracker: &mut Tracker, lines, elapsed| {
            tracker.observe(
                det(lines),
                FULL,
                540,
                search(0.62),
                0.55,
                now + Duration::from_millis(elapsed),
            )
        };
        let first = observe(
            &mut tracker,
            vec![dialogue(), objective("Driver spotted!")],
            0,
        )
        .unwrap();
        assert_eq!(first.detection.lines.len(), 1);
        assert_eq!(
            tracker.objectives(),
            [objective_cover("Driver spotted!", objective("").rect, FULL)]
        );
        for (elapsed, label) in [
            (300, "No witnesses"),
            (1500, "Stay in the marked area."),
            (2300, "2 / 3 supplies remaining"),
        ] {
            assert!(observe(&mut tracker, vec![objective(label)], elapsed).is_none());
            assert_eq!(
                tracker.objectives(),
                [geometry::union(
                    objective_cover(label, objective("").rect, FULL),
                    objective("").rect
                )]
            );
        }
        observe(
            &mut tracker,
            vec![objective("Mara: We need to get out.")],
            2500,
        );
        assert!(tracker.objectives().is_empty());
        let moved = observe(
            &mut tracker,
            vec![objective("Mara: We need to get out.")],
            2700,
        )
        .unwrap();
        assert!(moved.relocated);
        assert!(tracker.objectives().is_empty());
    }

    #[test]
    #[ignore = "requires the supplied image and Windows OCR"]
    fn separates_dialogue_from_the_objective_in_a_captured_game_image() {
        use crate::{
            config::Settings,
            native::ocr::{WindowsOcr, recognize_geometry},
        };
        let path =
            std::env::var_os("LINGUAPLAY_OBJECTIVE_FIXTURE").expect("set the attached image path");
        let image = image::open(path).unwrap().into_rgb8();
        let cfg = Settings::default();
        let ocr = WindowsOcr::open(&cfg.ocr_language, &cfg.source_language).unwrap();
        let now = Instant::now();
        let raw = recognize_geometry(&ocr, &image, &cfg).unwrap();
        println!("Source OCR: {}", raw.text);
        let mut tracker = Tracker::default();
        let dialogue = tracker
            .observe(raw, FULL, image.height(), search(0.62), 0.55, now)
            .unwrap();
        assert!(
            dialogue
                .detection
                .text
                .to_ascii_lowercase()
                .contains("this is a robbery")
        );
        assert!(
            dialogue
                .detection
                .text
                .to_ascii_lowercase()
                .contains("get hurt")
        );
        assert!(
            !dialogue
                .detection
                .text
                .to_ascii_lowercase()
                .contains("diner")
        );
        assert_eq!(tracker.objectives().len(), 1);

        let lower = Region {
            y: 0.80,
            height: 0.20,
            ..FULL
        };
        let (x, y, right, bottom) = lower.pixels(image.width(), image.height());
        let remaining = image::imageops::crop_imm(&image, x, y, right - x, bottom - y).to_image();
        let raw = recognize_geometry(&ocr, &remaining, &cfg).unwrap();
        assert!(
            raw.text.to_ascii_lowercase().contains("rob"),
            "{}",
            raw.text
        );
        assert!(
            tracker
                .observe(
                    raw.clone(),
                    lower,
                    remaining.height(),
                    search(0.62),
                    0.55,
                    now + Duration::from_millis(700)
                )
                .is_none()
        );
        assert_eq!(tracker.objectives().len(), 1);
        let mut fresh = Tracker::default();
        assert!(
            fresh
                .observe(raw, lower, remaining.height(), search(0.62), 0.55, now)
                .is_none()
        );
        assert_eq!(fresh.objectives().len(), 1);
        let protected = fresh.objectives()[0];
        assert!(protected.x + protected.width >= 0.555, "{protected:?}");
    }

    #[test]
    fn protects_the_mission_prompt_even_in_a_narrow_dialogue_crop() {
        let mut tracker = Tracker::default();
        let t = Instant::now();
        let crop = Region {
            x: 0.24,
            y: 0.75,
            width: 0.52,
            height: 0.20,
        };
        let objective = || line("Go to Delights", 0.36, 0.42, 0.29);
        let search = || Search {
            viewport: None,
            ..search(0.0)
        };
        let result = tracker
            .observe(
                det(vec![
                    line("Vicki: Take the next left.", 0.21, 0.32, 0.58),
                    objective(),
                ]),
                crop,
                220,
                search(),
                0.55,
                t,
            )
            .unwrap();
        assert_eq!(result.detection.text, "Vicki: Take the next left.");
        assert_eq!(result.anchor.lines.len(), 1);
        assert_eq!(
            tracker.objectives(),
            [geometry::map(objective().rect, crop)]
        );
        assert!(
            tracker
                .observe(det(vec![objective()]), crop, 220, search(), 0.55, t)
                .is_none()
        );
        assert!(!tracker.has_observation());
        assert_eq!(tracker.objectives().len(), 1);
        let spoken = tracker
            .observe(
                det(vec![line("Vicki: Go to Delights!", 0.21, 0.32, 0.58)]),
                crop,
                220,
                search(),
                0.55,
                t,
            )
            .unwrap();
        assert_eq!(spoken.detection.text, "Vicki: Go to Delights!");
        assert!(tracker.objectives().is_empty());
    }
}
