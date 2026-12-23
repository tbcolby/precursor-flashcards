//! Typing a card, or a deck's name, on the device.

use crate::deck::{Card, MAX_FIELD_CHARS, MAX_NAME_CHARS};
use precursor_appkit_core::keys::Key;
use precursor_appkit_core::text::TextField;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    NewDeck,
    RenameDeck,
    NewCard,
    /// Change the card at this place in the deck.
    EditCard(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    Stay,
    /// Close the form, keeping nothing.
    Cancel,
    /// Save what [`Form::text`] holds.
    Save,
}

pub struct Form {
    pub purpose: Purpose,
    fields: Vec<TextField>,
    pub at: usize,
    before: Vec<String>,
    /// F4 was pressed once with something to lose.
    asking: bool,
    pub note: String,
}

impl Form {
    pub fn name(purpose: Purpose, name: &str) -> Form { Form::build(purpose, &[(name, MAX_NAME_CHARS)]) }

    pub fn card(purpose: Purpose, card: Option<&Card>) -> Form {
        let (f, b) = card.map_or(("", ""), |c| (c.front.as_str(), c.back.as_str()));
        Form::build(purpose, &[(f, MAX_FIELD_CHARS), (b, MAX_FIELD_CHARS)])
    }

    fn build(purpose: Purpose, texts: &[(&str, usize)]) -> Form {
        Form {
            purpose,
            fields: texts.iter().map(|(t, max)| TextField::with_max(*max).with_text(t)).collect(),
            at: 0,
            before: texts.iter().map(|(t, _)| t.to_string()).collect(),
            asking: false,
            note: String::new(),
        }
    }

    pub fn labels(&self) -> &'static [&'static str] {
        if self.fields.len() == 1 {
            &["Name of the deck"]
        } else {
            &["Front", "Back"]
        }
    }

    pub fn fields(&self) -> &[TextField] { &self.fields }

    /// What was typed, trimmed.
    pub fn text(&self, i: usize) -> &str { self.fields.get(i).map_or("", |f| f.as_str().trim()) }

    pub fn changed(&self) -> bool { self.fields.iter().zip(&self.before).any(|(f, b)| f.as_str() != b) }

    /// Save if nothing is missing, else go to what is.
    fn submit(&mut self) -> Out {
        match (0..self.fields.len()).find(|&i| self.text(i).is_empty()) {
            Some(i) => {
                self.at = i;
                self.note = if self.fields.len() == 1 { "A deck needs a name" } else { "A card needs both sides" }.into();
                Out::Stay
            }
            None => Out::Save,
        }
    }

    pub fn on_key(&mut self, key: Key) -> Out {
        let asked = core::mem::take(&mut self.asking);
        self.note.clear();
        let last = self.fields.len() - 1;
        let changed = self.changed();
        let field = &mut self.fields[self.at];
        match key {
            Key::Char(c) => {
                if !field.insert(c) && !c.is_control() {
                    self.note = format!("Full: {} characters at most", field.len());
                }
            }
            Key::Left => field.left(),
            Key::Right => field.right(),
            Key::Up => self.at = self.at.saturating_sub(1),
            Key::Down => self.at = (self.at + 1).min(last),
            Key::Backspace if field.is_empty() && self.at > 0 => self.at -= 1,
            Key::Backspace if field.is_empty() && !changed => return Out::Cancel,
            Key::Backspace => {
                field.backspace();
            }
            Key::Enter if self.at < last => self.at += 1,
            Key::Enter | Key::F(2) => return self.submit(),
            Key::F(4) if changed && !asked => {
                self.asking = true;
                self.note = "F4 again throws this away. Any other key keeps it.".into();
            }
            Key::F(4) => return Out::Cancel,
            _ => {}
        }
        Out::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typ(f: &mut Form, s: &str) { s.chars().for_each(|c| assert_eq!(f.on_key(Key::Char(c)), Out::Stay)) }

    #[test]
    fn a_card_is_typed_and_saved() {
        let mut f = Form::card(Purpose::NewCard, None);
        assert_eq!(f.on_key(Key::F(2)), Out::Stay);
        assert_eq!(f.note, "A card needs both sides");
        typ(&mut f, "hola ");
        assert_eq!(f.on_key(Key::Enter), Out::Stay);
        assert_eq!(f.on_key(Key::Enter), Out::Stay, "no back yet");
        typ(&mut f, "hello");
        assert_eq!(f.on_key(Key::Enter), Out::Save);
        assert_eq!((f.text(0), f.text(1)), ("hola", "hello"));
    }

    #[test]
    fn nothing_typed_is_lost_by_one_key() {
        let mut f = Form::card(Purpose::NewCard, None);
        assert_eq!(f.on_key(Key::Backspace), Out::Cancel, "empty: nothing to lose");
        typ(&mut f, "a");
        f.on_key(Key::Down);
        assert_eq!(f.on_key(Key::Backspace), Out::Stay);
        assert_eq!((f.at, f.text(0)), (0, "a"));
        assert_eq!(f.on_key(Key::F(4)), Out::Stay);
        assert_eq!(f.on_key(Key::Right), Out::Stay);
        assert_eq!(f.on_key(Key::F(4)), Out::Stay, "asks afresh");
        assert_eq!(f.on_key(Key::F(4)), Out::Cancel);
        let mut f = Form::card(Purpose::EditCard(0), Some(&Card::new("a", "b")));
        assert_eq!(f.on_key(Key::F(4)), Out::Cancel, "unchanged");
        let mut f = Form::name(Purpose::RenameDeck, "x");
        f.on_key(Key::Backspace);
        assert_eq!(f.on_key(Key::Backspace), Out::Stay, "emptied, not cancelled");
        assert_eq!(f.on_key(Key::Enter), Out::Stay);
    }

    #[test]
    fn long_text_stops_at_the_limit() {
        let mut f = Form::name(Purpose::NewDeck, "");
        typ(&mut f, &"é".repeat(MAX_NAME_CHARS + 5));
        assert_eq!(f.text(0).chars().count(), MAX_NAME_CHARS);
        assert!(f.note.contains("48"));
    }
}
