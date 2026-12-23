//! Import and export text: an optional `#name:` line, then `front<TAB>back` per line.

use crate::clip;
use crate::deck::{clean_name, Card, MAX_CARDS, MAX_FIELD_CHARS, MAX_NAME_CHARS};

#[derive(Debug, PartialEq, Eq)]
pub struct Imported {
    pub name: Option<String>,
    /// `(front, back)` pairs.
    pub cards: Vec<(String, String)>,
    /// Lines that weren't a card (no tab, or an empty side).
    pub skipped: usize,
    /// More cards were offered than a deck holds; the rest were left out.
    pub over_limit: bool,
}

/// Parse TSV. `truncated` says the transfer stopped at its size cap, so the last line may be
/// partial and is dropped (0.1 kept it, giving a clipped final card).
pub fn parse_tsv(data: &str, truncated: bool) -> Option<Imported> {
    // Windows editors put a byte order mark in front of `#name:`.
    let data = data.strip_prefix('\u{feff}').unwrap_or(data);
    let mut lines: Vec<&str> = data.lines().collect();
    if truncated && !data.ends_with('\n') {
        lines.pop();
    }
    let mut name = None;
    let mut cards = Vec::new();
    let (mut skipped, mut over_limit) = (0, false);
    for raw in lines {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(n) = raw.strip_prefix("#name:") {
            // an empty name means unnamed (0.1 saved the cards but never listed them)
            name = (!n.trim().is_empty()).then(|| clean_name(n));
            continue;
        }
        // Only at the very start of a line: a card front may begin with '#'
        // if there is a space before it, and exports put one there.
        if raw.starts_with('#') {
            continue;
        }
        match line.split_once('\t') {
            Some((f, b)) if !f.trim().is_empty() && !b.trim().is_empty() => {
                if cards.len() >= MAX_CARDS {
                    over_limit = true;
                    break;
                }
                cards.push((clip(f.trim(), MAX_FIELD_CHARS), clip(b.trim().replace('\t', "  ").as_str(), MAX_FIELD_CHARS)));
            }
            _ => skipped += 1,
        }
    }
    (!cards.is_empty()).then_some(Imported { name, cards, skipped, over_limit })
}

/// Build the cards for an imported deck.
pub fn to_cards(imported: &Imported) -> Vec<Card> { imported.cards.iter().map(|(f, b)| Card::new(f, b)).collect() }

/// Export text. Tabs and line breaks inside a card are turned into spaces so the file reads back
/// as the same cards.
pub fn cards_to_tsv(name: &str, cards: &[Card]) -> String {
    let flat = |s: &str| s.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect::<String>();
    let mut out = format!("#name:{}\n", clip(&flat(name), MAX_NAME_CHARS));
    for c in cards {
        let front = flat(&c.front);
        if front.starts_with('#') {
            out.push(' ');
        }
        out.push_str(&front);
        out.push('\t');
        out.push_str(&flat(&c.back));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_name_cards_comments_and_blank_lines() {
        let t = "#name:Spanish Vocab\n# a comment\n\nhola\thello\ngato\tcat\nbroken line\nempty\t\n";
        let i = parse_tsv(t, false).unwrap();
        assert_eq!(i.name.as_deref(), Some("Spanish Vocab"));
        assert_eq!(i.cards, [("hola".into(), "hello".into()), ("gato".into(), "cat".into())]);
        assert_eq!(i.skipped, 2);
        assert!(!i.over_limit);
        assert_eq!(parse_tsv("#name:X\n", false), None, "no cards, no deck");
        assert_eq!(parse_tsv("", false), None);
    }

    #[test]
    fn cards_starting_with_a_hash_survive_a_round_trip() {
        // They used to come back as comments, or as the deck's name.
        let cards = [Card::new("#hashtag", "a tag"), Card::new("#name: is what?", "the name line")];
        let i = parse_tsv(&cards_to_tsv("Signs", &cards), false).unwrap();
        assert_eq!(i.name.as_deref(), Some("Signs"));
        assert_eq!(to_cards(&i), cards);
    }

    #[test]
    fn files_from_windows_and_spreadsheets() {
        let i = parse_tsv("\u{feff}#name:Birds\r\nwren\ttiny\tbrown\r\n", false).unwrap();
        assert_eq!(i.name.as_deref(), Some("Birds"));
        assert_eq!(i.cards, [("wren".into(), "tiny  brown".into())]);
    }

    #[test]
    fn name_rules() {
        // Regression: an overlong name made `pddb.get` fail and an empty one hid the deck.
        let long = format!("#name:{}\na\tb\n", "n".repeat(500));
        assert_eq!(parse_tsv(&long, false).unwrap().name.unwrap().chars().count(), MAX_NAME_CHARS);
        assert_eq!(parse_tsv("#name:   \na\tb\n", false).unwrap().name, None, "an empty name means unnamed");
        assert_eq!(parse_tsv("a\tb\n", false).unwrap().name, None);
        assert_eq!(parse_tsv("#name:Ünï\u{7}code\na\tb\n", false).unwrap().name.as_deref(), Some("Ünïcode"));
    }

    #[test]
    fn long_fields_are_clipped_on_a_char_boundary() {
        let t = format!("{}\t{}\n", "é".repeat(5000), "日".repeat(5000));
        let i = parse_tsv(&t, false).unwrap();
        assert_eq!(i.cards[0].0.chars().count(), MAX_FIELD_CHARS);
        assert_eq!(i.cards[0].1.chars().count(), MAX_FIELD_CHARS);
        assert!(i.cards[0].0.len() < 3072 && i.cards[0].1.len() < 3072, "well under the GAM text limit");
    }

    #[test]
    fn card_limit_is_reported() {
        let t: String = (0..MAX_CARDS + 5).map(|i| format!("q{i}\ta{i}\n")).collect();
        let i = parse_tsv(&t, false).unwrap();
        assert_eq!(i.cards.len(), MAX_CARDS);
        assert!(i.over_limit);
        let t: String = (0..MAX_CARDS).map(|i| format!("q{i}\ta{i}\n")).collect();
        assert!(!parse_tsv(&t, false).unwrap().over_limit);
    }

    #[test]
    fn truncated_transfer_drops_the_partial_last_line() {
        // Regression: the cap landed mid-line and the clipped card was kept.
        let t = "a\tb\nc\td\nhalf\tdon";
        let i = parse_tsv(t, true).unwrap();
        assert_eq!(i.cards.len(), 2);
        assert_eq!(parse_tsv(t, false).unwrap().cards.len(), 3);
        // a transfer that stops exactly on a newline loses nothing
        assert_eq!(parse_tsv("a\tb\nc\td\n", true).unwrap().cards.len(), 2);
    }

    #[test]
    fn export_round_trips_through_import() {
        let cards = vec![Card::new("tab\there", "line\nbreak"), Card::new("日本", "Japan")];
        let text = cards_to_tsv("My\tDeck", &cards);
        assert!(text.starts_with("#name:My Deck\n"));
        let i = parse_tsv(&text, false).unwrap();
        assert_eq!(i.name.as_deref(), Some("My Deck"));
        assert_eq!(i.cards[0], ("tab here".into(), "line break".into()));
        assert_eq!(i.cards[1], ("日本".into(), "Japan".into()));
        assert_eq!(to_cards(&i).len(), 2);
    }
}
