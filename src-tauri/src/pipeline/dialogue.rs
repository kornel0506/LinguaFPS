use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const CONTEXT_CHARS: usize = 420;

pub fn with_other_speakers(
    previous: &[String],
    cue: &[String],
    index: usize,
    count: usize,
) -> Vec<String> {
    let mut room = CONTEXT_CHARS;
    let mut context = Vec::new();
    for line in cue
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(i, line)| (i != index).then_some(line))
        .chain(previous.iter().rev())
        .take(count)
    {
        if room < 32 {
            break;
        }
        let excerpt = line.chars().take(room.min(160)).collect::<String>();
        room -= excerpt.chars().count();
        context.push(excerpt);
    }
    context.reverse();
    context
}

#[derive(Default)]
pub struct Dialogue {
    lines: VecDeque<(Instant, String)>,
}

impl Dialogue {
    pub fn observe(&mut self, time: Instant, text: &str, count: usize) {
        if count == 0 || text.is_empty() {
            return;
        }
        if self.lines.back().is_some_and(|(at, previous)| {
            time.saturating_duration_since(*at) < Duration::from_secs(8)
                && crate::subtitle::similar(text, previous, 0.94)
        }) {
            return;
        }
        self.lines
            .push_back((time, text.chars().take(210).collect()));
        while self.lines.len() > count + 1 {
            self.lines.pop_front();
        }
    }

    pub fn previous(&self, time: Instant, count: usize) -> Vec<String> {
        let mut room = CONTEXT_CHARS;
        let mut result = Vec::new();
        for (at, line) in self
            .lines
            .iter()
            .rev()
            .filter(|(at, _)| *at < time)
            .take(count)
        {
            if time.saturating_duration_since(*at) > Duration::from_secs(120) || room < 32 {
                break;
            }
            let excerpt = line.chars().take(room).collect::<String>();
            room = room.saturating_sub(excerpt.chars().count());
            result.push(excerpt);
        }
        result.reverse();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uses_preceding_ocr_in_order_even_when_a_line_was_not_translated() {
        let t = Instant::now();
        let mut d = Dialogue::default();
        d.observe(t, "The commander's sister is missing.", 4);
        d.observe(
            t + Duration::from_millis(250),
            "They saw her near the gate.",
            4,
        );
        d.observe(t + Duration::from_millis(500), "Bring her back.", 4);
        d.observe(t + Duration::from_millis(1000), "That sounds dangerous.", 4);
        assert_eq!(
            d.previous(t + Duration::from_millis(500), 4),
            [
                "The commander's sister is missing.",
                "They saw her near the gate."
            ]
        );
        assert!(d.previous(t + Duration::from_millis(500), 0).is_empty());
        assert!(d.previous(t + Duration::from_secs(125), 4).is_empty());
    }
    #[test]
    fn prompt_budget_is_independent_of_the_number_of_lines() {
        let t = Instant::now();
        let mut d = Dialogue::default();
        for i in 0..8 {
            d.observe(
                t + Duration::from_millis(i),
                &format!("{i} {}", "é".repeat(300)),
                12,
            );
        }
        assert!(
            d.previous(t + Duration::from_millis(10), 12)
                .iter()
                .map(|s| s.chars().count())
                .sum::<usize>()
                <= CONTEXT_CHARS
        );
    }
}
