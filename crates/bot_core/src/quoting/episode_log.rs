//! Bounds the log lines of a venue condition that comes and goes (stale book,
//! divergent mid): one line per [`LINE_EVERY_MS`], with what happened since the
//! line before, and one more at once when an episode lasts. It only decides
//! what is written to the log; no quoting decision reads it.

use chrono::{DateTime, Utc};

/// At most one line for starting episodes in this time.
const LINE_EVERY_MS: i64 = 60_000;
/// An episode older than this is told at once.
const LASTING_MS: i64 = 5_000;

/// One line to write.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Line<T> {
    /// The current episode has lasted longer than [`LASTING_MS`].
    pub lasting: bool,
    /// Episodes started since the line before, this one included.
    pub episodes: u64,
    /// Largest value seen since the line before.
    pub worst: T,
}

/// Log state of one (venue, condition).
#[derive(Debug, Default)]
pub(super) struct EpisodeLog<T> {
    line_at: Option<DateTime<Utc>>,
    /// First look of the current episode; `None` between episodes.
    since: Option<DateTime<Utc>>,
    /// The current episode has been told as lasting.
    lasting_told: bool,
    /// The current episode has had a line.
    told: bool,
    episodes: u64,
    worst: T,
}

impl<T: Copy + Ord + Default> EpisodeLog<T> {
    /// One look at a venue in the condition. `new` starts an episode, `value`
    /// is its size now and `known_ms` how old the condition is apart from what
    /// was watched here (the age of a stale book).
    pub(super) fn observe(&mut self, now: DateTime<Utc>, new: bool, value: T, known_ms: i64) -> Option<Line<T>> {
        if new {
            self.episodes += 1;
            self.since = None;
            self.lasting_told = false;
            self.told = false;
        }
        let since = *self.since.get_or_insert(now);
        self.worst = self.worst.max(value);
        let lasting = (now - since).num_milliseconds().max(known_ms) > LASTING_MS;
        let due = new && self.line_at.is_none_or(|t| (now - t).num_milliseconds() >= LINE_EVERY_MS);
        if !(due || (lasting && !self.lasting_told)) {
            return None;
        }
        self.line_at = Some(now);
        self.lasting_told |= lasting;
        self.told = true;
        Some(Line { lasting, episodes: std::mem::take(&mut self.episodes), worst: std::mem::take(&mut self.worst) })
    }

    /// The condition is over; returns whether the episode had a line.
    pub(super) fn end(&mut self) -> bool {
        self.since = None;
        std::mem::take(&mut self.told)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_780_000_000_000 + ms).unwrap()
    }

    #[test]
    fn should_tell_many_short_episodes_once_per_minute_with_their_count_and_worst() {
        let mut log = EpisodeLog::<u64>::default();
        let mut told = Vec::new();
        // An episode every second for two and a half minutes, ages 600..=659.
        for i in 0..150_u32 {
            let ms = i64::from(i) * 1_000;
            if let Some(line) = log.observe(at(ms), true, 600 + u64::from(i) % 60, 600) {
                told.push((i, line.lasting, line.episodes, line.worst));
            }
            log.end();
        }
        assert_eq!(told, [(0, false, 1, 600), (60, false, 60, 659), (120, false, 60, 659)]);
    }

    #[test]
    fn should_tell_a_lasting_episode_at_once_and_only_once() {
        let mut log = EpisodeLog::<u64>::default();
        assert!(log.observe(at(0), true, 600, 600).is_some());
        log.end();
        // Inside the quiet minute: the start is only counted.
        assert_eq!(log.observe(at(1_000), true, 700, 700), None);
        assert_eq!(log.observe(at(5_000), false, 4_700, 4_700), None);
        assert_eq!(
            log.observe(at(5_500), false, 5_200, 5_200),
            Some(Line { lasting: true, episodes: 1, worst: 5_200 })
        );
        assert_eq!(log.observe(at(70_000), false, 69_700, 69_700), None);
    }

    #[test]
    fn should_measure_a_lasting_episode_by_its_duration_when_the_value_has_no_age() {
        let mut log = EpisodeLog::<u64>::default();
        assert!(log.observe(at(0), true, 30, 0).is_some());
        assert_eq!(log.observe(at(5_000), false, 40, 0), None);
        assert_eq!(log.observe(at(5_500), false, 35, 0), Some(Line { lasting: true, episodes: 0, worst: 40 }));
        assert!(log.end());
        // A pause between two looks is not counted into the next episode.
        assert_eq!(log.observe(at(20_000), false, 30, 0), None);
    }

    #[test]
    fn should_tell_an_episode_that_is_old_when_first_seen_as_lasting() {
        let mut log = EpisodeLog::<u64>::default();
        assert_eq!(log.observe(at(0), true, 9_000, 9_000), Some(Line { lasting: true, episodes: 1, worst: 9_000 }));
    }

    #[test]
    fn should_report_at_the_end_whether_the_episode_had_a_line() {
        let mut log = EpisodeLog::<u64>::default();
        log.observe(at(0), true, 1, 0);
        assert!(log.end());
        log.observe(at(1_000), true, 1, 0);
        assert!(!log.end());
    }
}
