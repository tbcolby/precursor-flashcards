//! Cards studied on each day, over all decks.

use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
/// Days kept: a year and a bit.
const MAX_DAYS: usize = 400;

/// `(day, answers, of those right)`, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Days {
    version: u32,
    days: Vec<(u32, u32, u32)>,
}

impl Default for Days {
    fn default() -> Days { Days { version: VERSION, days: Vec::new() } }
}

impl Days {
    /// Damaged data counts as none: it is only a tally. `None` if a newer
    /// version wrote it, which must be left alone.
    pub fn from_bytes(bytes: &[u8]) -> Option<Days> {
        let mut d: Days = serde_json::from_slice(bytes).unwrap_or_default();
        if d.version > VERSION {
            return None;
        }
        d.tidy();
        Some(d)
    }

    pub fn to_bytes(&self) -> Vec<u8> { serde_json::to_vec(self).unwrap_or_default() }

    fn tidy(&mut self) {
        self.days.sort_unstable();
        self.days.dedup_by_key(|d| d.0);
        for d in &mut self.days {
            d.2 = d.2.min(d.1);
        }
        let extra = self.days.len().saturating_sub(MAX_DAYS);
        self.days.drain(..extra);
    }

    /// One answer on `day`.
    pub fn add(&mut self, day: u32, right: bool) {
        match self.days.iter_mut().find(|d| d.0 == day) {
            Some(d) => {
                d.1 = d.1.saturating_add(1);
                d.2 = d.2.saturating_add(u32::from(right)).min(d.1);
            }
            None => {
                self.days.push((day, 1, u32::from(right)));
                self.tidy();
            }
        }
    }

    pub fn on(&self, day: u32) -> u32 { self.days.iter().find(|d| d.0 == day).map_or(0, |d| d.1) }

    /// Answers and right answers in the `n` days up to `today`.
    pub fn sum(&self, today: u32, n: u32) -> (u32, u32) {
        self.days
            .iter()
            .filter(|d| d.0 <= today && today - d.0 < n)
            .fold((0, 0), |s, d| (s.0.saturating_add(d.1), s.1.saturating_add(d.2)))
    }

    /// Days in a row up to today, or to yesterday while today is still open.
    pub fn streak(&self, today: u32) -> u32 {
        let mut day = if self.on(today) > 0 { Some(today) } else { today.checked_sub(1) };
        let mut n = 0;
        while let Some(d) = day.filter(|d| self.on(*d) > 0) {
            n += 1;
            day = d.checked_sub(1);
        }
        n
    }

    /// The most days in a row there ever were.
    pub fn longest(&self) -> u32 {
        let (mut best, mut run, mut last) = (0, 0, None);
        for d in self.days.iter().filter(|d| d.1 > 0) {
            run = if last.is_some_and(|l: u32| l.checked_add(1) == Some(d.0)) { run + 1 } else { 1 };
            last = Some(d.0);
            best = best.max(run);
        }
        best
    }
}

/// Monday is 0. Day 0, 1 January 1970, was a Thursday.
pub fn weekday(day: u32) -> u32 { (day % 7 + 3) % 7 }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaks_and_sums() {
        let mut d = Days::default();
        for day in [10, 11, 12, 20, 21] {
            d.add(day, true);
            d.add(day, false);
        }
        assert_eq!((d.streak(21), d.streak(22), d.streak(23)), (2, 2, 0));
        assert_eq!(d.longest(), 3);
        assert_eq!(d.sum(21, 2), (4, 2));
        assert_eq!(d.sum(21, 7), (4, 2));
        assert_eq!(d.sum(21, 50), (10, 5));
        assert_eq!(d.sum(5, 7), (0, 0), "a clock put back doesn't underflow");
        assert_eq!(Days::from_bytes(&d.to_bytes()), Some(d));
    }

    #[test]
    fn any_bytes_are_harmless() {
        for b in [&b""[..], b"{", b"\xff\xff", b"[]", br#"{"version":1,"days":[[5,1]]}"#] {
            assert_eq!(Days::from_bytes(b), Some(Days::default()));
        }
        assert_eq!(Days::from_bytes(br#"{"version":2,"days":[]}"#), None);
        let odd = Days::from_bytes(br#"{"version":1,"days":[[9,2,7],[4294967295,1,1],[9,1,1],[0,1,0]]}"#).unwrap();
        assert_eq!(odd.days, [(0, 1, 0), (9, 1, 1), (u32::MAX, 1, 1)]);
        assert_eq!((odd.longest(), odd.streak(0), odd.streak(u32::MAX)), (1, 1, 1));
    }

    #[test]
    fn old_days_go() {
        let mut d = Days::default();
        for day in 0..1000 {
            d.add(day, true);
        }
        assert_eq!((d.days.len(), d.longest()), (MAX_DAYS, MAX_DAYS as u32));
    }

    #[test]
    fn weekdays() {
        assert_eq!(weekday(0), 3);
        assert_eq!(weekday(20_810), 2, "23 December 2026 is a Wednesday");
    }
}
