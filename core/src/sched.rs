//! Spaced repetition: Leitner boxes with day-based intervals, and study sessions.
//!
//! A card starts in box 0 and is due at once. A correct answer moves it up a box and
//! pushes its next due day out by that box's interval; a miss sends it back to box 0
//! (due today, so it also comes round again in the same session). Days are whole days
//! of the device clock, passed in by the shell (`today`); core never reads a clock.

use crate::{Entropy, EntropyError};
use precursor_appkit_core::entropy::shuffle;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Days until the next review for boxes 0..=5 (box 0 repeats immediately).
pub const INTERVALS: [u32; 6] = [0, 1, 3, 7, 16, 35];
pub const MAX_BOX: u8 = (INTERVALS.len() - 1) as u8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CardState {
    #[serde(rename = "bx", default)]
    pub box_: u8,
    /// Day number the card next comes up.
    #[serde(default)]
    pub due: u32,
    #[serde(rename = "n", default)]
    pub reviews: u32,
    #[serde(rename = "l", default)]
    pub lapses: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    Again,
    Good,
    Easy,
}

impl CardState {
    /// Due today or earlier. A due day further off than the longest interval
    /// can only come from a clock that was wrong when the card was graded; such
    /// a card is due now instead of being lost for years.
    pub fn is_due(&self, today: u32) -> bool {
        self.due <= today || self.due - today > INTERVALS[MAX_BOX as usize]
    }

    /// Days until the card would come back if it were given `grade` now.
    pub fn days_after(&self, grade: Grade) -> u32 {
        let mut s = *self;
        s.apply(grade, 0);
        s.due
    }

    pub fn is_new(&self) -> bool { self.reviews == 0 }

    /// Apply a review on day `today`.
    pub fn apply(&mut self, grade: Grade, today: u32) {
        self.reviews = self.reviews.saturating_add(1);
        match grade {
            Grade::Again => {
                self.lapses = self.lapses.saturating_add(1);
                self.box_ = 0;
            }
            Grade::Good => self.box_ = (self.box_ + 1).min(MAX_BOX),
            Grade::Easy => self.box_ = (self.box_ + 2).min(MAX_BOX),
        }
        self.due = today.saturating_add(INTERVALS[self.box_ as usize]);
    }

    /// Repair stored values.
    pub fn sanitize(&mut self) { self.box_ = self.box_.min(MAX_BOX); }
}

/// How many of `states` are due on `today`.
pub fn due_count(states: impl Iterator<Item = CardState>, today: u32) -> usize { states.filter(|s| s.is_due(today)).count() }

/// Days until the soonest card comes due (`None` if nothing is scheduled after today).
pub fn next_due_in(states: &[CardState], today: u32) -> Option<u32> {
    states.iter().filter(|s| !s.is_due(today)).map(|s| s.due - today).min()
}

/// Cards in one sitting at most. A new deck of 500 isn't 500 cards to do today.
pub const SITTING: usize = 20;
/// Of those, cards never seen before.
pub const NEW_IN_SITTING: usize = 10;

/// What waits today: cards seen before that are due, and cards never seen.
pub fn waiting(states: impl Iterator<Item = CardState>, today: u32) -> (usize, usize) {
    states.filter(|s| s.is_due(today)).fold((0, 0), |(old, new), s| if s.is_new() { (old, new + 1) } else { (old + 1, new) })
}

/// How well one card is known: 0 never seen, 1 missed, then 2 to 6 by its wait.
pub fn level(s: &CardState) -> u8 { if s.is_new() { 0 } else { 1 + s.box_.min(MAX_BOX) } }

/// Cards never seen, then cards in each box: how well a deck is known.
pub fn known(states: &[CardState]) -> [usize; INTERVALS.len() + 1] {
    let mut out = [0; INTERVALS.len() + 1];
    for s in states {
        out[level(s) as usize] += 1;
    }
    out
}

/// Cards that come up on each of the next `N` days, today first. Cards that
/// are overdue count for today.
pub fn coming<const N: usize>(states: &[CardState], today: u32) -> [usize; N] {
    let mut out = [0; N];
    for s in states {
        let day = if s.is_due(today) { 0 } else { (s.due - today) as usize };
        if let Some(n) = out.get_mut(day) {
            *n += 1;
        }
    }
    out
}

/// A run through the cards that are due. Cards answered `Again` go to the back of the queue
/// and come round again before the session ends.
#[derive(Debug, Clone)]
pub struct Session {
    queue: VecDeque<usize>,
    pub total: usize,
    pub again: usize,
    pub good: usize,
    pub easy: usize,
    /// Cards answered right without a miss this session.
    pub first_time: usize,
    /// Cards missed, each once.
    pub missed: Vec<usize>,
}

impl Session {
    /// Due cards in random order, those seen before first; at most [`SITTING`] with
    /// [`NEW_IN_SITTING`] new ones. `Ok(None)` if nothing is due. A failed shuffle starts nothing.
    pub fn start<E: Entropy + ?Sized>(states: &[CardState], today: u32, e: &mut E) -> Result<Option<Session>, EntropyError> {
        let mut due: Vec<usize> = (0..states.len()).filter(|&i| states[i].is_due(today)).collect();
        if due.is_empty() {
            return Ok(None);
        }
        shuffle(e, &mut due)?;
        let (mut old, mut new): (Vec<usize>, Vec<usize>) = due.into_iter().partition(|&i| !states[i].is_new());
        old.truncate(SITTING);
        new.truncate(NEW_IN_SITTING.min(SITTING - old.len()));
        // Mixed again, so that the new ones don't all come at the end.
        let mut due = old;
        due.append(&mut new);
        shuffle(e, &mut due)?;
        Ok(Some(Session { total: due.len(), queue: due.into(), again: 0, good: 0, easy: 0, first_time: 0, missed: Vec::new() }))
    }

    /// Index of the card being reviewed, or `None` when the session is over.
    pub fn current(&self) -> Option<usize> { self.queue.front().copied() }

    pub fn remaining(&self) -> usize { self.queue.len() }

    pub fn reviewed(&self) -> usize { self.again + self.good + self.easy }

    /// Grade the current card, update its state and move on.
    pub fn grade(&mut self, states: &mut [CardState], grade: Grade, today: u32) {
        let Some(i) = self.queue.pop_front() else { return };
        if let Some(s) = states.get_mut(i) {
            s.apply(grade, today);
        }
        if grade == Grade::Again {
            if !self.missed.contains(&i) {
                self.missed.push(i);
            }
        } else if !self.missed.contains(&i) {
            self.first_time += 1;
        }
        match grade {
            Grade::Again => {
                self.again += 1;
                self.queue.push_back(i);
            }
            Grade::Good => self.good += 1,
            Grade::Easy => self.easy += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use precursor_appkit_core::entropy::testing::*;

    #[test]
    fn good_answers_climb_the_boxes_and_push_the_due_date_out() {
        let mut s = CardState::default();
        assert!(s.is_due(0) && s.is_new());
        let mut day = 10;
        let mut gaps = Vec::new();
        for _ in 0..6 {
            s.apply(Grade::Good, day);
            gaps.push(s.due - day);
            day = s.due;
        }
        assert_eq!(gaps, [1, 3, 7, 16, 35, 35], "intervals grow and stay at the top box");
        assert_eq!(s.box_, MAX_BOX);
        assert_eq!(s.reviews, 6);
    }

    #[test]
    fn again_resets_to_box_zero_due_today() {
        let mut s = CardState { box_: 4, due: 99, reviews: 5, lapses: 0 };
        s.apply(Grade::Again, 50);
        assert_eq!((s.box_, s.due, s.lapses, s.reviews), (0, 50, 1, 6));
        assert!(s.is_due(50));
    }

    #[test]
    fn easy_skips_a_box_and_caps() {
        let mut s = CardState::default();
        s.apply(Grade::Easy, 0);
        assert_eq!((s.box_, s.due), (2, 3));
        s.apply(Grade::Easy, 3);
        s.apply(Grade::Easy, 10);
        assert_eq!(s.box_, MAX_BOX);
    }

    #[test]
    fn due_is_inclusive_and_not_due_before() {
        let s = CardState { box_: 1, due: 20, reviews: 1, lapses: 0 };
        assert!(!s.is_due(19) && s.is_due(20) && s.is_due(21));
        let states = [s, CardState::default(), CardState { due: 25, ..s }];
        assert_eq!(due_count(states.iter().copied(), 20), 2);
        assert_eq!(next_due_in(&states, 20), Some(5));
        assert_eq!(next_due_in(&states[..2], 30), None);
    }

    #[test]
    fn a_wrong_clock_does_not_hide_cards_for_years() {
        // Graded while the clock said 2099, then the clock was put right.
        let mut s = CardState::default();
        s.apply(Grade::Good, 47_000);
        assert!(s.is_due(20_600));
        assert_eq!(next_due_in(&[s], 20_600), None);
        // The longest real interval is not mistaken for that.
        let s = CardState { box_: MAX_BOX, due: 20_635, reviews: 9, lapses: 0 };
        assert!(!s.is_due(20_600));
    }

    #[test]
    fn days_after_matches_what_grading_does() {
        for b in 0..=MAX_BOX {
            for g in [Grade::Again, Grade::Good, Grade::Easy] {
                let s = CardState { box_: b, due: 5, reviews: 1, lapses: 0 };
                let mut t = s;
                t.apply(g, 1000);
                assert_eq!(s.days_after(g), t.due - 1000);
            }
        }
    }

    #[test]
    fn sanitize_clamps_a_bad_box() {
        let mut s = CardState { box_: 200, ..CardState::default() };
        s.sanitize();
        assert_eq!(s.box_, MAX_BOX);
    }

    #[test]
    fn session_serves_only_due_cards_and_repeats_misses() {
        let mut states = vec![
            CardState::default(),                                          // new, due
            CardState { box_: 2, due: 40, reviews: 2, lapses: 0 },         // not due
            CardState { box_: 1, due: 5, reviews: 1, lapses: 0 },          // due
        ];
        let mut sess = Session::start(&states, 10, &mut XorShift(3)).unwrap().unwrap();
        assert_eq!(sess.total, 2);
        let first = sess.current().unwrap();
        assert!(first == 0 || first == 2);
        sess.grade(&mut states, Grade::Again, 10); // miss: goes to the back
        assert_eq!(sess.remaining(), 2);
        let second = sess.current().unwrap();
        assert_ne!(second, first);
        sess.grade(&mut states, Grade::Good, 10);
        assert_eq!(sess.current(), Some(first), "missed card comes round again");
        sess.grade(&mut states, Grade::Easy, 10);
        assert_eq!(sess.current(), None);
        assert_eq!((sess.again, sess.good, sess.easy, sess.reviewed()), (1, 1, 1, 3));
        assert_eq!(sess.first_time, 1);
        assert_eq!(states[1].due, 40, "a card that wasn't due is untouched");
        assert_eq!(states[first].lapses, 1);
        assert!(states[first].due > 10, "after Easy it is scheduled out");
        sess.grade(&mut states, Grade::Good, 10); // over: nothing happens
        assert_eq!(sess.reviewed(), 3);
    }

    #[test]
    fn a_sitting_is_not_the_whole_deck() {
        let mut states = vec![CardState::default(); 100];
        assert_eq!(Session::start(&states, 10, &mut XorShift(3)).unwrap().unwrap().total, NEW_IN_SITTING);
        for s in &mut states[..15] {
            *s = CardState { box_: 1, due: 5, reviews: 1, lapses: 0 };
        }
        assert_eq!(waiting(states.iter().copied(), 10), (15, 85));
        let mut sess = Session::start(&states, 10, &mut XorShift(3)).unwrap().unwrap();
        assert_eq!(sess.total, SITTING);
        for _ in 0..SITTING {
            sess.grade(&mut states, Grade::Good, 10);
        }
        assert_eq!(waiting(states.iter().copied(), 10), (0, 80), "what was due comes before what is new");
        assert_eq!(states.iter().map(level).filter(|l| *l == 2).count(), 5);
    }

    #[test]
    fn nothing_due_means_no_session_and_no_entropy_used() {
        let states = vec![CardState { box_: 1, due: 40, reviews: 1, lapses: 0 }];
        assert!(Session::start(&states, 10, &mut Broken).unwrap().is_none());
        assert!(Session::start(&[], 10, &mut Broken).unwrap().is_none());
    }

    #[test]
    fn broken_entropy_starts_no_session() {
        let states = vec![CardState::default(); 3];
        assert!(Session::start(&states, 0, &mut Broken).is_err());
    }

    #[test]
    fn order_is_random_not_index_order() {
        let states = vec![CardState::default(); 12];
        let mut led = [0u32; 12];
        let mut e = XorShift(5);
        for _ in 0..2400 {
            led[Session::start(&states, 0, &mut e).unwrap().unwrap().current().unwrap()] += 1;
        }
        assert!(led.iter().all(|&c| (120..280).contains(&c)), "{led:?}");
    }

    #[test]
    fn known_and_coming_count_every_card() {
        let mut s = vec![CardState::default(); 5];
        s[1].apply(Grade::Good, 100);
        s[2].apply(Grade::Easy, 100);
        s[3].apply(Grade::Again, 100);
        s[4] = CardState { box_: 5, due: 50, reviews: 9, lapses: 0 };
        assert_eq!(known(&s), [1, 1, 1, 1, 0, 0, 1]);
        assert_eq!(coming::<7>(&s, 100), [3, 1, 0, 1, 0, 0, 0]);
        assert_eq!(coming::<2>(&s, 100), [3, 1]);
        assert_eq!(coming::<7>(&[CardState { due: u32::MAX, ..CardState::default() }], 0)[0], 1);
    }
}
