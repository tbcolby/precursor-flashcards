//! Is a typed answer right? Only a suggestion: the grade stays the user's.

use crate::clip;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Right,
    /// A slip or two in the spelling.
    Nearly,
    Wrong,
}

/// Longest text compared letter by letter.
const MAX_COMPARED: usize = 120;

/// Lowercase words with everything but letters and digits dropped, accents
/// on Latin letters ignored.
fn plain(s: &str) -> String {
    let letters: String = s
        .chars()
        .filter(|c| !matches!(c, '\'' | '\u{2019}'))
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { bare(c) } else { ' ' })
        .collect();
    let words: Vec<&str> = letters.split_whitespace().collect();
    // "a towhee" and "the towhee" are "towhee".
    let from = usize::from(words.len() > 1 && matches!(words[0], "a" | "an" | "the"));
    words[from..].join(" ")
}

fn bare(c: char) -> char {
    match c {
        'à'..='å' => 'a',
        'ç' => 'c',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ñ' => 'n',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        c => c,
    }
}

/// Letters to add, drop or change to get from one to the other.
fn distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let here = if x == y { diagonal } else { 1 + diagonal.min(row[j]).min(row[j + 1]) };
            diagonal = row[j + 1];
            row[j + 1] = here;
        }
    }
    row[b.len()]
}

/// Compare what was typed with the card. The whole answer counts, and so does
/// its first part alone: "Blue jay" for "Blue jay, pretending".
pub fn check(typed: &str, answer: &str) -> Verdict {
    let t: Vec<char> = plain(&clip(typed, MAX_COMPARED)).chars().collect();
    let first = answer.split([',', '.', ';', '(', ':', '/', '\n']).next().unwrap_or("");
    let mut best = Verdict::Wrong;
    for part in [answer, first] {
        let a: Vec<char> = plain(&clip(part, MAX_COMPARED)).chars().collect();
        if a.is_empty() || t.is_empty() {
            // Nothing but signs ("+"): those have to be the same.
            if a.is_empty() && !typed.trim().is_empty() && typed.trim() == part.trim() {
                return Verdict::Right;
            }
            continue;
        }
        if a == t {
            return Verdict::Right;
        }
        // One slip in short answers, more in long ones; numbers must be exact.
        let digits = |s: &[char]| s.iter().filter(|c| c.is_numeric()).collect::<String>();
        if a.len() >= 4 && digits(&a) == digits(&t) && distance(&t, &a) <= (a.len() / 6).max(1) {
            best = Verdict::Nearly;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts() {
        for (typed, answer, want) in [
            ("blue jay", "Blue jay, pretending", Verdict::Right),
            ("a  BLUE-JAY!", "Blue jay", Verdict::Right),
            ("espanol", "Español", Verdict::Right),
            ("Dippers", "The Dipper's", Verdict::Right),
            ("blu jay", "Blue jay, pretending", Verdict::Nearly),
            ("Beetlejuice", "Betelgeuse", Verdict::Wrong),
            ("Betelgeus", "Betelgeuse", Verdict::Nearly),
            ("cat", "car", Verdict::Wrong),
            ("1944", "1945", Verdict::Wrong),
            ("in 1945 it endet", "in 1945 it ended", Verdict::Nearly),
            ("", "x", Verdict::Wrong),
            (" ", "", Verdict::Wrong),
            ("+", "+", Verdict::Right),
            ("-", "+", Verdict::Wrong),
            ("日本", "日本", Verdict::Right),
        ] {
            assert_eq!(check(typed, answer), want, "{typed:?} for {answer:?}");
        }
    }

    #[test]
    fn long_texts_and_known_distances() {
        let long = "word ".repeat(5000);
        assert_eq!(check(&long, &long), Verdict::Right);
        assert_eq!(distance(&['a', 'b'], &[]), 2);
        assert_eq!(distance(&"kitten".chars().collect::<Vec<_>>(), &"sitting".chars().collect::<Vec<_>>()), 3);
    }
}
