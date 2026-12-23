//! The per-deck record. Each deck is one PDDB key, so deleting a deck deletes its key and a
//! damaged deck affects only itself. (0.1 kept a newline-joined `_index` key that was rewritten
//! over its old contents without truncation: deleting a deck brought back a ghost entry or
//! duplicated another.)

use crate::clip;
use crate::sched::CardState;
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;
pub const MAX_CARDS: usize = 500;
/// Longest front or back, in characters. Fits the card view without scrolling.
pub const MAX_FIELD_CHARS: usize = 300;
pub const MAX_NAME_CHARS: usize = 48;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    #[serde(rename = "f")]
    pub front: String,
    #[serde(rename = "b")]
    pub back: String,
    #[serde(flatten)]
    pub state: CardState,
}

impl Card {
    pub fn new(front: &str, back: &str) -> Card {
        Card { front: clip(front, MAX_FIELD_CHARS), back: clip(back, MAX_FIELD_CHARS), state: CardState::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deck {
    pub version: u32,
    pub name: String,
    pub cards: Vec<Card>,
    /// Ask with the back and answer with the front. Missing before 0.3.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub backs_first: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DeckError {
    Parse,
    /// Written by a newer app version: leave it alone.
    Newer(u32),
}

impl Deck {
    pub fn new(name: &str, cards: Vec<Card>) -> Deck {
        let mut d = Deck { version: VERSION, name: clean_name(name), cards, backs_first: false };
        d.sanitize();
        d
    }

    /// Hold stored data to the limits: card count, field lengths, state values.
    pub fn sanitize(&mut self) {
        self.cards.truncate(MAX_CARDS);
        for c in &mut self.cards {
            c.front = clip(&c.front, MAX_FIELD_CHARS);
            c.back = clip(&c.back, MAX_FIELD_CHARS);
            c.state.sanitize();
        }
        self.name = clean_name(&self.name);
    }

    pub fn to_bytes(&self) -> Vec<u8> { serde_json::to_vec(self).unwrap_or_default() }

    pub fn from_bytes(bytes: &[u8]) -> Result<Deck, DeckError> {
        // A whole deck, whatever follows it (an older record's tail, say).
        let mut d = match serde_json::Deserializer::from_slice(bytes).into_iter::<Deck>().next() {
            Some(Ok(d)) => d,
            _ => Deck::salvage(bytes).ok_or(DeckError::Parse)?,
        };
        if d.version > VERSION {
            return Err(DeckError::Newer(d.version));
        }
        d.sanitize();
        Ok(d)
    }

    /// What can still be read of a damaged record: every card that is whole.
    fn salvage(bytes: &[u8]) -> Option<Deck> {
        fn read<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
            serde_json::Deserializer::from_str(s).into_iter::<T>().next()?.ok()
        }
        let text = String::from_utf8_lossy(bytes);
        let after = |tag: &str| text.find(tag).map(|i| &text[i + tag.len()..]);
        let cards: Vec<Card> = text.match_indices("{\"f\":").filter_map(|(i, _)| read(&text[i..])).take(MAX_CARDS).collect();
        if cards.is_empty() {
            return None;
        }
        Some(Deck {
            version: after("\"version\":").and_then(read).unwrap_or(VERSION),
            name: after("\"name\":").and_then(read).unwrap_or_else(|| "Recovered deck".into()),
            backs_first: text.contains("\"backs_first\":true"),
            cards,
        })
    }

    /// A card's question and answer, the way round this deck is studied.
    pub fn sides<'a>(&self, card: &'a Card) -> (&'a str, &'a str) {
        if self.backs_first {
            (&card.back, &card.front)
        } else {
            (&card.front, &card.back)
        }
    }

    pub fn states(&self) -> Vec<CardState> { self.cards.iter().map(|c| c.state).collect() }

    pub fn set_states(&mut self, states: &[CardState]) {
        for (c, s) in self.cards.iter_mut().zip(states) {
            c.state = *s;
        }
    }

    /// Cards due that were seen before, and cards never seen.
    pub fn waiting(&self, today: u32) -> (usize, usize) { crate::sched::waiting(self.cards.iter().map(|c| c.state), today) }

    pub fn due_count(&self, today: u32) -> usize { self.cards.iter().filter(|c| c.state.is_due(today)).count() }
}

/// A deck name: control characters removed, trimmed, clipped; never empty.
pub fn clean_name(name: &str) -> String {
    let s: String = name.chars().filter(|c| !c.is_control()).collect();
    let s = clip(s.trim(), MAX_NAME_CHARS);
    if s.is_empty() {
        "Untitled".into()
    } else {
        s
    }
}

/// Make `base` unique among `existing` by adding " (2)", " (3)", ... (still within the name limit).
pub fn unique_name(base: &str, existing: &[&str]) -> String {
    let base = clean_name(base);
    if !existing.contains(&base.as_str()) {
        return base;
    }
    for i in 2.. {
        let suffix = format!(" ({i})");
        let candidate = format!("{}{}", clip(&base, MAX_NAME_CHARS - suffix.chars().count()), suffix);
        if !existing.contains(&candidate.as_str()) {
            return candidate;
        }
    }
    unreachable!()
}

/// Read the 0.1 binary deck format: `[u32 count] { [u16 len][front] [u16 len][back] }*`. Validated:
/// 0.1 reserved `count` entries up front, so a damaged count overflowed on the 32-bit device.
pub fn decode_legacy(data: &[u8]) -> Option<Vec<Card>> {
    let count = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
    // each card takes at least 4 bytes (two length prefixes)
    let count = count.min((data.len() - 4) / 4).min(MAX_CARDS);
    let mut cards = Vec::new();
    let mut pos = 4;
    let field = |pos: &mut usize| -> Option<String> {
        let len = u16::from_le_bytes(data.get(*pos..*pos + 2)?.try_into().ok()?) as usize;
        let s = std::str::from_utf8(data.get(*pos + 2..*pos + 2 + len)?).ok()?.to_string();
        *pos += 2 + len;
        Some(s)
    };
    for _ in 0..count {
        let front = field(&mut pos)?;
        let back = field(&mut pos)?;
        cards.push(Card::new(&front, &back));
    }
    Some(cards)
}

/// The deck created on first run.
pub fn demo_deck() -> Deck {
    let cards = [
        ("What is Xous?", "A microkernel OS for the Precursor, using message-passing IPC between servers."),
        ("What is the Precursor display?", "336x536 pixels, 1-bit (black and white only). No grayscale or color."),
        ("What is the PDDB?", "Plausibly Deniable Database. Encrypted key-value storage organized as basis > dictionary > key."),
        ("How do apps draw to screen?", "Through the GAM (Graphics Abstraction Manager) service, which manages canvases and trust levels."),
        ("What CPU does Precursor use?", "100MHz VexRISC-V RV32IMAC. Single core, no FPU."),
        ("How does IPC work in Xous?", "Message passing. Scalar messages (4 usizes) or memory messages (buffer transfer). No shared memory."),
        ("What is a Server ID (SID)?", "A unique address for a process's message queue. Obtained by registering a name with xous-names."),
        ("How do apps handle input?", "Register rawkeys_id with GAM. Keys arrive as up to 4 chars packed in scalar message parameters."),
    ];
    Deck::new("Xous Basics", cards.iter().map(|(f, b)| Card::new(f, b)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sched::Grade;

    #[test]
    fn round_trip_keeps_text_and_schedule() {
        let mut d = Deck::new("Spanish", vec![Card::new("hola", "hello"), Card::new("日本", "Japan")]);
        d.cards[0].state.apply(Grade::Good, 100);
        let back = Deck::from_bytes(&d.to_bytes()).unwrap();
        assert_eq!(back, d);
        assert_eq!(back.cards[0].state.due, 101);
    }

    #[test]
    fn newer_and_garbage_are_errors() {
        let mut d = demo_deck();
        d.version = 9;
        assert_eq!(Deck::from_bytes(&d.to_bytes()), Err(DeckError::Newer(9)));
        assert_eq!(Deck::from_bytes(b"not json"), Err(DeckError::Parse));
        // stale bytes after a record are ignored
        let mut b = demo_deck().to_bytes();
        b.extend_from_slice(b"stale {\"f\":\"x\",\"b\":\"y\"}]}");
        assert_eq!(Deck::from_bytes(&b), Ok(demo_deck()));
    }

    /// A cut or changed record gives back every card that is whole.
    #[test]
    fn damaged_decks_give_back_their_cards() {
        let mut whole = demo_deck();
        whole.backs_first = true;
        whole.cards[1].front = "say \"{\\ é\"".into();
        let b = whole.to_bytes();
        let mut most = 0;
        for i in 0..b.len() {
            if let Ok(d) = Deck::from_bytes(&b[..i]) {
                assert!(d.cards.iter().zip(&whole.cards).all(|(a, b)| a == b), "cut at {i}");
                assert!(d.cards.len() >= most);
                most = d.cards.len();
            }
            for bad in [0, b'"', 0xff, b'}'] {
                let mut c = b.clone();
                c[i] = bad;
                if let Ok(d) = Deck::from_bytes(&c) {
                    assert!(d.cards.len() + 1 >= whole.cards.len(), "byte {i}: one card at most is lost");
                }
            }
        }
        assert_eq!(most, whole.cards.len());
    }

    #[test]
    fn decks_saved_before_backs_first_still_load() {
        let old = br#"{"version":1,"name":"Old","cards":[{"f":"a","b":"b","bx":2,"due":20000,"n":3,"l":1}]}"#;
        let mut d = Deck::from_bytes(old).unwrap();
        assert_eq!(d.sides(&d.cards[0]), ("a", "b"));
        assert_eq!(d.to_bytes(), old, "and are written the same");
        d.backs_first = true;
        let d = Deck::from_bytes(&d.to_bytes()).unwrap();
        assert_eq!(d.sides(&d.cards[0]), ("b", "a"));
    }

    #[test]
    fn stored_data_is_held_to_the_limits() {
        let mut d = Deck::new("x", (0..600).map(|i| Card::new(&i.to_string(), "b")).collect());
        assert_eq!(d.cards.len(), MAX_CARDS);
        d.cards[0].front = "é".repeat(2000);
        d.cards[1].state.box_ = 250;
        d.name = "  \u{7}  ".into();
        let back = Deck::from_bytes(&d.to_bytes()).unwrap();
        assert_eq!(back.cards[0].front.chars().count(), MAX_FIELD_CHARS);
        assert_eq!(back.cards[1].state.box_, crate::sched::MAX_BOX);
        assert_eq!(back.name, "Untitled");
    }

    #[test]
    fn names_are_cleaned_and_made_unique() {
        assert_eq!(clean_name("  Bio\t101 \n"), "Bio101");
        assert_eq!(clean_name(&"é".repeat(100)).chars().count(), MAX_NAME_CHARS);
        assert_eq!(unique_name("Bio", &["Bio"]), "Bio (2)");
        assert_eq!(unique_name("Bio", &["Bio", "Bio (2)", "Bio (3)"]), "Bio (4)");
        let long = "x".repeat(MAX_NAME_CHARS);
        let u = unique_name(&long, &[long.as_str()]);
        assert_eq!(u.chars().count(), MAX_NAME_CHARS);
        assert!(u.ends_with(" (2)"));
    }

    fn legacy(cards: &[(&str, &str)]) -> Vec<u8> {
        let mut b = (cards.len() as u32).to_le_bytes().to_vec();
        for (f, k) in cards {
            b.extend((f.len() as u16).to_le_bytes());
            b.extend(f.as_bytes());
            b.extend((k.len() as u16).to_le_bytes());
            b.extend(k.as_bytes());
        }
        b
    }

    #[test]
    fn legacy_format_reads_and_survives_damage() {
        let cards = decode_legacy(&legacy(&[("a", "b"), ("c", "日本")])).unwrap();
        assert_eq!((cards[0].front.as_str(), cards[1].back.as_str()), ("a", "日本"));
        assert_eq!(cards[0].state, CardState::default());
        // Regression: a huge stored count used to reserve that many cards up front and abort on the device.
        let mut huge = legacy(&[("a", "b")]);
        huge[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        let got = decode_legacy(&huge).unwrap();
        assert_eq!(got.len(), 1, "a count larger than the data yields only the cards that are there");
        assert_eq!(decode_legacy(&[1, 0, 0]), None);
        assert_eq!(decode_legacy(&[]), None);
        // truncated mid-card
        let ok = legacy(&[("front", "back")]);
        assert_eq!(decode_legacy(&ok[..ok.len() - 2]), None);
        // invalid UTF-8
        let mut bad = legacy(&[("a", "b")]);
        bad[6] = 0xFF;
        assert_eq!(decode_legacy(&bad), None);
        // zero cards is a valid empty deck
        assert_eq!(decode_legacy(&0u32.to_le_bytes()), Some(vec![]));
    }

    #[test]
    fn due_counts_and_state_round_trip() {
        let mut d = demo_deck();
        assert_eq!(d.due_count(0), 8);
        let mut st = d.states();
        st[0].apply(Grade::Good, 0);
        d.set_states(&st);
        assert_eq!(d.due_count(0), 7);
        assert_eq!(d.due_count(1), 8);
    }
}
