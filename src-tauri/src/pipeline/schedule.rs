use super::Pending;
use std::time::{Duration, Instant};

// Skip stale work after dialogue has ended. Ongoing dialogue can still show
// the latest completed result, even when the model is slower than the game.
const SILENCE_GRACE: Duration = Duration::from_secs(4);
const SUPERSEDE_AFTER: Duration = Duration::from_millis(650);
const NEW_CUE_DWELL: Duration = Duration::from_millis(55);

pub struct Cue {
    pub text: String,
    pub anchor: Option<crate::display::geometry::Anchor>,
    pub captured: Instant,
}

struct Waiting {
    cue: Cue,
    since: Instant,
    hidden_at: Option<Instant>,
}

pub struct Scheduler<T> {
    job: Option<Pending<T>>,
    in_flight_text: Option<String>,
    started: Option<Instant>,
    next: Option<Waiting>,
    superseded: bool,
    quiet_since: Option<Instant>,
    supersede_after: Duration,
}

impl<T> Default for Scheduler<T> {
    fn default() -> Self {
        Self {
            job: None,
            in_flight_text: None,
            started: None,
            next: None,
            superseded: false,
            quiet_since: None,
            supersede_after: SUPERSEDE_AFTER,
        }
    }
}

impl<T> Scheduler<T> {
    pub fn for_online() -> Self {
        Self {
            supersede_after: Duration::from_millis(1800),
            ..Self::default()
        }
    }
    pub fn observe(&mut self, cue: Option<Cue>, now: Instant) -> bool {
        if let Some(cue) = cue.as_ref() {
            if self
                .in_flight_text
                .as_ref()
                .is_some_and(|active| crate::subtitle::same_screen(active, &cue.text))
            {
                self.quiet_since = None;
                self.superseded = false;
                self.next = None;
                return false;
            }
            if let Some(waiting) = self.next.as_mut() {
                if crate::subtitle::same_screen(&waiting.cue.text, &cue.text) {
                    waiting.hidden_at = None;
                    self.quiet_since = None;
                    return false;
                }
            }
        }
        if self.job.is_some() {
            self.superseded = true;
        }
        if let Some(cue) = cue {
            self.quiet_since = None;
            self.next = Some(Waiting {
                cue,
                since: now,
                hidden_at: None,
            });
            true
        } else {
            self.quiet_since.get_or_insert(now);
            if let Some(waiting) = &mut self.next {
                waiting.hidden_at.get_or_insert(now);
            }
            false
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn protect_pending(&self, now: Instant) -> bool {
        self.started
            .is_some_and(|started| now.saturating_duration_since(started) < Duration::from_secs(3))
    }

    pub fn start_next(&mut self, now: Instant, translate: impl FnOnce(Cue) -> Pending<T>) {
        if self.job.is_some()
            && !self
                .started
                .zip(self.in_flight_text.as_deref())
                .is_some_and(|(started, active)| {
                    now.saturating_duration_since(started) >= self.supersede_after
                        && self.next.as_ref().is_some_and(|waiting| {
                            waiting.hidden_at.is_none()
                                && now.saturating_duration_since(waiting.since) >= NEW_CUE_DWELL
                                && !crate::subtitle::shares_utterance(active, &waiting.cue.text)
                        })
                })
        {
            return;
        }
        let Some(waiting) = self.next.take() else {
            return;
        };
        if waiting
            .hidden_at
            .is_some_and(|hidden| now.saturating_duration_since(hidden) > SILENCE_GRACE)
        {
            return;
        }
        self.superseded = waiting.hidden_at.is_some();
        // Replacing the future drops the obsolete HTTP request as the newest cue starts.
        self.in_flight_text = Some(waiting.cue.text.clone());
        self.started = Some(now);
        self.job = Some(translate(waiting.cue));
    }

    pub async fn finish(&mut self) -> T {
        match &mut self.job {
            Some(job) => job.await,
            None => std::future::pending().await,
        }
    }

    pub fn complete(&mut self, now: Instant) -> Delivery {
        self.job = None;
        self.in_flight_text = None;
        self.started = None;
        if !std::mem::take(&mut self.superseded) {
            Delivery::Current
        } else if self
            .quiet_since
            .is_some_and(|since| now.saturating_duration_since(since) > SILENCE_GRACE)
        {
            Delivery::Obsolete
        } else {
            Delivery::Recent
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Current,
    Recent,
    Obsolete,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(text: &str, captured: Instant) -> Option<Cue> {
        Some(Cue {
            text: text.into(),
            anchor: None,
            captured,
        })
    }

    #[tokio::test]
    async fn equivalent_cues_only_start_one_request() {
        let t = Instant::now();
        let mut scheduler = Scheduler::default();
        assert!(scheduler.observe(cue("We have to go now.", t), t));
        assert!(!scheduler.observe(cue("We have to go n0w!", t), t));
        scheduler.start_next(t, |cue| Box::pin(async move { cue.text }));
        scheduler.observe(None, t);
        assert!(!scheduler.observe(cue("WE HAVE TO GO NOW", t), t));
        assert_eq!(scheduler.finish().await, "We have to go now.");
        assert_eq!(scheduler.complete(t), Delivery::Current);
        scheduler.start_next(t, |_| panic!("Duplicate request"));
    }

    #[tokio::test]
    async fn short_cues_do_not_cancel_the_active_request_or_form_a_backlog() {
        let start = Instant::now();
        let (sender, done) = tokio::sync::oneshot::channel();
        let mut scheduler = Scheduler::default();
        scheduler.observe(cue("First", start), start);
        scheduler.start_next(start, |cue| {
            Box::pin(async move {
                done.await.unwrap();
                cue.text
            })
        });
        scheduler.observe(None, start + Duration::from_millis(200));
        scheduler.observe(cue("Second", start), start + Duration::from_millis(350));
        scheduler.observe(cue("Third", start), start + Duration::from_millis(650));
        scheduler.start_next(start, |_| panic!("Do not start a second request"));
        sender.send(()).expect("Request is still running");
        assert_eq!(scheduler.finish().await, "First");
        assert_eq!(
            scheduler.complete(start + Duration::from_millis(800)),
            Delivery::Recent
        );

        scheduler.start_next(start, |cue| Box::pin(async move { cue.text }));
        assert_eq!(scheduler.finish().await, "Third");
        assert_eq!(
            scheduler.complete(start + Duration::from_millis(1000)),
            Delivery::Current
        );
        scheduler.start_next(start, |_| panic!("No older subtitles may remain queued"));
        assert!(!scheduler.busy());
    }

    #[tokio::test]
    async fn a_confirmed_disjoint_cue_replaces_a_stalled_request() {
        let start = Instant::now();
        let mut scheduler = Scheduler::default();
        let (released, response) = tokio::sync::oneshot::channel::<()>();
        scheduler.observe(cue("Cal: Are we ready to leave?", start), start);
        scheduler.start_next(start, |cue| {
            Box::pin(async move {
                response.await.unwrap();
                cue.text
            })
        });
        let new = "Mara: Come back before dark!";
        let change = start + Duration::from_millis(625);
        scheduler.observe(cue(new, change), change);
        scheduler.start_next(change + Duration::from_millis(40), |_| {
            panic!("Still confirming cue")
        });
        let ready = change + Duration::from_millis(60);
        scheduler.start_next(ready, |cue| Box::pin(async move { cue.text }));
        assert!(released.send(()).is_err());
        assert_eq!(scheduler.finish().await, new);
        assert_eq!(scheduler.complete(ready), Delivery::Current);
    }

    #[tokio::test]
    async fn keeps_in_flight_dialogue_when_one_speaker_is_still_visible() {
        let start = Instant::now();
        let mut scheduler = Scheduler::default();
        let first = "Cal: Are we ready to leave?\nMara: The ship is fueled.";
        scheduler.observe(cue(first, start), start);
        scheduler.start_next(start, |cue| Box::pin(async move { cue.text }));
        let next = "Mara: The ship is fueled.\nBode: Close the ramp.";
        let change = start + Duration::from_millis(780);
        scheduler.observe(cue(next, change), change);
        scheduler.start_next(change + Duration::from_millis(160), |_| {
            panic!("Mara is still visible")
        });
        assert_eq!(scheduler.finish().await, first);
        assert_eq!(scheduler.complete(change), Delivery::Recent);
    }

    #[tokio::test]
    async fn briefly_visible_waiting_line_can_finish_after_a_blank() {
        let start = Instant::now();
        let mut scheduler = Scheduler::default();
        scheduler.observe(cue("Brief", start), start);
        scheduler.observe(None, start + Duration::from_millis(200));
        scheduler.start_next(start + Duration::from_millis(450), |cue| {
            Box::pin(async move { cue.text })
        });
        assert_eq!(scheduler.finish().await, "Brief");
        assert_eq!(
            scheduler.complete(start + Duration::from_millis(900)),
            Delivery::Recent
        );

        scheduler.observe(cue("Too old", start), start);
        scheduler.observe(None, start);
        scheduler.start_next(start + Duration::from_secs(5), |_| {
            panic!("This cue expired")
        });
        assert!(!scheduler.busy());
    }

    #[tokio::test]
    async fn drops_a_late_result_after_dialogue_has_ended() {
        let start = Instant::now();
        let mut scheduler = Scheduler::default();
        scheduler.observe(cue("Old", start), start);
        scheduler.start_next(start, |cue| Box::pin(async move { cue.text }));
        scheduler.observe(None, start + Duration::from_millis(500));
        scheduler.observe(None, start + Duration::from_secs(4));
        assert_eq!(scheduler.finish().await, "Old");
        assert_eq!(
            scheduler.complete(start + Duration::from_secs(5)),
            Delivery::Obsolete
        );
    }

    #[tokio::test]
    async fn slow_translation_still_displays_during_continuous_dialogue() {
        let start = Instant::now();
        let mut scheduler = Scheduler::default();
        scheduler.observe(cue("Old", start), start);
        scheduler.start_next(start, |cue| Box::pin(async move { cue.text }));
        scheduler.observe(cue("New", start), start + Duration::from_millis(100));
        scheduler.observe(cue("Latest", start), start + Duration::from_millis(1900));
        assert_eq!(scheduler.finish().await, "Old");
        assert_eq!(
            scheduler.complete(start + Duration::from_secs(2)),
            Delivery::Recent
        );
    }
}
