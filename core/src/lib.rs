//! Flashcards logic with no Xous dependencies.
//!
//! * [`answer`]: whether a typed answer is right.
//! * [`form`]: typing cards and deck names on the device.
//! * [`days`]: cards studied per day, days in a row.
//! * [`deck`]: the per-deck record (one PDDB key each), limits and the 0.1 binary reader.
//! * [`tsv`]: import/export text format, name rules.
//! * [`sched`]: Leitner-style spaced repetition and study sessions.
//! * [`xfer`]: the one-time-code handshake for LAN import and export.

pub use precursor_appkit_core::entropy::{Entropy, EntropyError};
pub use precursor_appkit_core::records::is_key as is_record_key;
pub use precursor_appkit_core::text::TextField;

pub mod answer;
pub mod days;
pub mod deck;
pub mod form;
pub mod sched;
pub mod tsv;
pub mod xfer;

/// Truncate to at most `max` characters (never splits a UTF-8 sequence).
pub fn clip(s: &str, max: usize) -> String { s.chars().take(max).collect() }

/// A random permutation of `0..n` (used to shuffle browsing order without touching stored order).
pub fn shuffled_order<E: Entropy + ?Sized>(n: usize, e: &mut E) -> Result<Vec<usize>, EntropyError> {
    let mut v: Vec<usize> = (0..n).collect();
    precursor_appkit_core::entropy::shuffle(e, &mut v)?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use precursor_appkit_core::entropy::testing::*;

    #[test]
    fn clip_is_char_safe() {
        assert_eq!(clip("héllo", 2), "hé");
        assert_eq!(clip("日本語", 2), "日本");
    }

    #[test]
    fn shuffled_order_is_a_fair_permutation_and_fails_closed() {
        let mut e = XorShift(42);
        let mut first = [0u32; 6];
        for _ in 0..6000 {
            let o = shuffled_order(6, &mut e).unwrap();
            let mut s = o.clone();
            s.sort_unstable();
            assert_eq!(s, [0, 1, 2, 3, 4, 5]);
            first[o[0]] += 1;
        }
        // 0.1 shuffled with an LCG's low bits; each card should lead about a sixth of the time
        assert!(first.iter().all(|&c| (800..1200).contains(&c)), "{first:?}");
        assert!(shuffled_order(6, &mut Broken).is_err());
        assert_eq!(shuffled_order(0, &mut Broken).unwrap(), Vec::<usize>::new());
    }
}
