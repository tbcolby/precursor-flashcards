//! Key handling, saving and drawing for Flashcards. Deck records, TSV, scheduling and the
//! transfer handshake live in `flashcards-core`.

use flashcards_core::answer::{self, Verdict};
use flashcards_core::days::{weekday, Days};
use flashcards_core::deck::{self, decode_legacy, Card, Deck, MAX_CARDS};
use flashcards_core::form::{Form, Out, Purpose};
use flashcards_core::sched::{coming, known, level, next_due_in, Grade, Session};
use flashcards_core::tsv::{cards_to_tsv, parse_tsv, to_cards};
use flashcards_core::xfer::{failure_text, one_time_code, MAX_IMPORT_BYTES, TIMEOUT_SECS};
use flashcards_core::{is_record_key, shuffled_order, TextField};

use gam::menu::{PixelColor, Point};
use gam::GlyphStyle;
use precursor_appkit::keys::Key;
use precursor_appkit::layout::ListState;
use precursor_appkit::pump::Pump;
use precursor_appkit::rng::Trng;
use precursor_appkit::screen::Screen;
use precursor_appkit::store::Store;

use crate::net::{Kind, Transfer};

#[path = "garden.rs"]
mod garden;

pub const DICT: &str = "flashcards";
const DECK_PREFIX: &str = "deck.";
const META_KEY: &str = "meta";
const DAYS_KEY: &str = "days";
/// Time between ticks while something isn't saved.
pub const TICK_MS: usize = 500;
/// Saved after this many ticks without a key.
const SAVE_AFTER: u32 = 6;
/// Bigger decks take a second or more to save: that waits for a pause.
const BIG_DECK: usize = 100;
const LEGACY_INDEX: &str = "_index";
const DAY_MS: u64 = 86_400_000;

#[derive(PartialEq, Eq)]
pub enum Action {
    Stay,
    Leave,
}

struct Entry {
    key: String,
    deck: Deck,
    /// Its schedule changed and isn't saved yet.
    dirty: bool,
}

fn days(n: u32) -> String {
    match n {
        0 => "today".into(),
        1 => "1 day".into(),
        n => format!("{n} days"),
    }
}

fn cards(n: usize) -> String { format!("{n} card{}", if n == 1 { "" } else { "s" }) }

fn clip_to(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        format!("{}…", s.chars().take(max - 1).collect::<String>())
    } else {
        s.to_string()
    }
}

/// How well a deck is known, a bar for each step, and what comes up when.
fn draw_known(s: &Screen, top: isize, deck: &Deck, today: Option<u32>) -> isize {
    let w = s.size().x;
    let small = s.line_height(GlyphStyle::Small);
    let states = deck.states();
    let counts = known(&states);
    let most = counts.iter().copied().max().unwrap_or(0).max(1) as isize;
    let mut y = top + 4;
    s.line(Point::new(6, y), Point::new(w - 7, y));
    y += 6;
    s.text_in(Point::new(6, y), Point::new(w - 6, y + small), GlyphStyle::Small, "How well you know it: cards by the wait until next time");
    y += small + 6;
    for (label, n) in ["not seen", "missed", "1 day", "3 days", "a week", "16 days", "35 days"].iter().zip(counts) {
        s.text_in(Point::new(12, y), Point::new(74, y + small), GlyphStyle::Small, label);
        let len = (w - 78 - 44) * n as isize / most;
        s.fill(Point::new(78, y + 1), Point::new(78 + len.max(1), y + small - 2), PixelColor::Dark);
        if n > 0 {
            s.text_in(Point::new(84 + len, y), Point::new(w - 6, y + small), GlyphStyle::Small, &n.to_string());
        }
        y += small + 4;
    }
    if let Some(t) = today {
        let c = coming::<7>(&states, t);
        let text = format!("Today {}, tomorrow {}, the five days after {}", c[0], c[1], c[2..].iter().sum::<usize>());
        s.text_in(Point::new(6, y + 2), Point::new(w - 6, y + 2 + small), GlyphStyle::Small, &text);
        y += small + 4;
    }
    y
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    List,
    Browse,
    Study,
    Summary,
    DeckMenu { confirm_delete: bool },
    Transfer,
    /// Typing a card or a name.
    Edit,
    /// What was studied each day.
    Days,
}

/// The deck being reviewed.
struct Open {
    idx: usize,
    /// Browsing order (shuffled without touching the stored order).
    order: Vec<usize>,
    pos: usize,
    flipped: bool,
    session: Option<Session>,
    /// The answer typed so far, or that was checked.
    typed: TextField,
}

impl Open {
    fn new(idx: usize, n: usize) -> Open {
        Open { idx, order: (0..n).collect(), pos: 0, flipped: false, session: None, typed: TextField::with_max(120) }
    }
}

pub struct App {
    /// The decks couldn't be read, which is not the same as there being none.
    unlisted: bool,
    screen: Screen,
    store: Store,
    trng: Trng,
    clock: llio::LocalTime,
    self_cid: xous::CID,
    xfer_op: usize,

    decks: Vec<Entry>,
    list: ListState,
    visible_rows: usize,
    view: View,
    open: Option<Open>,
    transfer: Option<Transfer>,
    next_xfer_id: usize,
    help: bool,
    status: String,
    form: Option<Form>,
    /// Asked whether the card on screen goes.
    delete_card: bool,
    /// Answers are typed while studying.
    typing: bool,
    /// Cards studied per day.
    days: Days,
    /// False if a newer version keeps them: then they are left alone.
    days_ours: bool,
    days_dirty: bool,
    /// Ticks while something isn't saved, so that a flat battery takes a few answers at most.
    pump: Option<Pump>,
    ticking: bool,
    quiet: u32,
}

impl App {
    pub fn new(screen: Screen, store: Store, trng: Trng, self_cid: xous::CID, xfer_op: usize) -> Self {
        let mut app = Self {
            unlisted: false,
            screen,
            store,
            trng,
            clock: llio::LocalTime::new(),
            self_cid,
            xfer_op,
            decks: Vec::new(),
            list: ListState::default(),
            visible_rows: 8,
            view: View::List,
            open: None,
            transfer: None,
            next_xfer_id: 1,
            help: false,
            status: String::new(),
            form: None,
            delete_card: false,
            typing: false,
            days: Days::default(),
            days_ours: true,
            days_dirty: false,
            pump: None,
            ticking: false,
            quiet: 0,
        };
        app.reload();
        app
    }

    pub fn screen(&self) -> &Screen { &self.screen }

    /// Whole days of the device clock, or `None` if it isn't set.
    fn today(&mut self) -> Option<u32> { self.clock.get_local_time_ms().map(|ms| (ms / DAY_MS) as u32) }

    // ---------------------------------------------------------------- storage

    /// (Re)load the decks: at start and when the set of open PDDB bases changes.
    pub fn reload(&mut self) {
        self.save();
        if !self.days_dirty {
            let read = match self.store.read_bytes(DAYS_KEY) {
                Ok(b) => b.map_or(Some(Days::default()), |b| Days::from_bytes(&b)),
                Err(_) => None,
            };
            self.days_ours = read.is_some();
            self.days = read.unwrap_or_default();
        }
        self.delete_card = false;
        // A form being typed stays open if its deck is still there.
        let editing = self.open.take().filter(|_| self.view == View::Edit).map(|o| self.decks[o.idx].key.clone());
        if matches!(self.view, View::Browse | View::Study | View::Summary | View::DeckMenu { .. } | View::Days) {
            self.view = View::List;
        }
        let keys = match self.store.keys() {
            Ok(k) => k,
            Err(e) => {
                log::error!("couldn't list keys: {:?}", e.kind());
                self.couldnt_read(editing.is_some());
                return;
            }
        };
        self.migrate_legacy(&keys);
        let loaded = match self.store.load_records(DECK_PREFIX, Deck::from_bytes) {
            Ok(l) => l,
            Err(e) => {
                log::error!("couldn't load decks: {:?}", e.kind());
                self.couldnt_read(editing.is_some());
                return;
            }
        };
        if core::mem::take(&mut self.unlisted) {
            self.status.clear();
        }
        // What couldn't be saved a moment ago is newer than what was read.
        let mut unsaved: Vec<Entry> = core::mem::take(&mut self.decks).into_iter().filter(|e| e.dirty).collect();
        for (key, deck, _) in loaded.items {
            match unsaved.iter().position(|e| e.key == key) {
                Some(i) => self.decks.push(unsaved.swap_remove(i)),
                None => self.decks.push(Entry { key, deck, dirty: false }),
            }
        }
        self.decks.sort_by(|a, b| a.deck.name.to_lowercase().cmp(&b.deck.name.to_lowercase()));
        if loaded.unreadable > 0 {
            self.status = format!("Left alone, couldn't be read: {} deck(s)", loaded.unreadable);
        }
        self.seed_demo(loaded.unreadable);
        self.list.clamp(self.decks.len(), self.visible_rows);
        if let Some(key) = editing {
            match self.decks.iter().position(|e| e.key == key) {
                Some(i) => self.open = Some(Open::new(i, self.decks[i].deck.cards.len())),
                None => {
                    self.form = None;
                    self.view = View::List;
                }
            }
        }
    }

    /// Show that, and keep what isn't saved yet.
    fn couldnt_read(&mut self, editing: bool) {
        self.unlisted = true;
        self.status = "Couldn't read saved decks. Nothing was changed.".into();
        self.decks.retain(|e| e.dirty);
        self.list.clamp(self.decks.len(), self.visible_rows);
        if editing {
            self.form = None;
            self.view = View::List;
        }
    }

    /// First run: add the demo deck once. A marker key stops it coming back after the user
    /// deletes every deck (0.1 re-created it whenever its index key was missing).
    fn seed_demo(&mut self, unreadable: usize) {
        if unreadable > 0 || matches!(self.store.basis_of(META_KEY), Ok(Some(_)) | Err(_)) {
            return;
        }
        if self.decks.is_empty() {
            let d = deck::demo_deck();
            if let Ok(key) = self.store.create_record(DECK_PREFIX, &mut self.trng, &d.to_bytes()) {
                self.decks.push(Entry { key, deck: d, dirty: false });
            }
        }
        self.store.write_bytes(META_KEY, br#"{"version":1,"seeded":true}"#).ok();
    }

    /// Move 0.1 decks (`deck.<name>`, binary, listed in `_index`) to one record each. The old key
    /// is deleted only after its replacement was written.
    fn migrate_legacy(&mut self, keys: &[String]) {
        let mut all_ok = true;
        let mut any = false;
        for key in keys.iter().filter(|k| k.starts_with(DECK_PREFIX) && !is_record_key(DECK_PREFIX, k)) {
            any = true;
            let bytes = match self.store.read_bytes(key) {
                Ok(Some(b)) => b,
                _ => {
                    all_ok = false;
                    continue;
                }
            };
            let Some(cards) = decode_legacy(&bytes) else {
                all_ok = false;
                continue;
            };
            let name = key.trim_start_matches(DECK_PREFIX);
            let d = Deck::new(name, cards);
            match self.store.create_record(DECK_PREFIX, &mut self.trng, &d.to_bytes()) {
                Ok(_) => {
                    self.store.delete(key).ok();
                }
                Err(_) => all_ok = false,
            }
        }
        if any && all_ok && keys.iter().any(|k| k == LEGACY_INDEX) {
            self.store.delete(LEGACY_INDEX).ok();
        }
        if any {
            // an upgrade from 0.1: the demo deck was already offered then
            self.store.write_bytes(META_KEY, br#"{"version":1,"seeded":true}"#).ok();
        }
    }

    /// Write every deck whose schedule changed. One that fails stays marked and
    /// is tried again next time.
    pub fn save(&mut self) {
        for e in self.decks.iter_mut().filter(|e| e.dirty) {
            match self.store.write_bytes(&e.key, &e.deck.to_bytes()) {
                Ok(()) => e.dirty = false,
                Err(err) => {
                    log::error!("save failed: {:?}", err.kind());
                    self.status = "Not saved: storage is full or failing. Will try again.".into();
                }
            }
        }
    }

    /// Studied days and everything else that isn't saved yet.
    fn save_all(&mut self) {
        self.save();
        if self.days_dirty && self.days_ours {
            match self.store.write_bytes(DAYS_KEY, &self.days.to_bytes()) {
                Ok(()) => self.days_dirty = false,
                Err(e) => log::error!("days not saved: {:?}", e.kind()),
            }
        }
    }

    /// With a pump, answers are saved in the next pause. Without one, after a sitting.
    pub fn attach_pump(&mut self, pump: Pump) { self.pump = Some(pump); }

    /// Tick only while something isn't saved.
    fn update_pump(&mut self) {
        let want = self.decks.iter().any(|e| e.dirty) || (self.days_dirty && self.days_ours);
        if let Some(p) = self.pump.as_ref().filter(|_| want != self.ticking) {
            if want {
                p.run();
            } else {
                p.stop();
            }
            self.ticking = want;
        }
    }

    /// Returns true if there is something to say.
    pub fn tick(&mut self) -> bool {
        self.quiet += 1;
        // Between sittings there is no need to wait.
        // A big deck takes seconds to save, so that wants a longer pause.
        let unsaved: usize = self.decks.iter().filter(|e| e.dirty).map(|e| e.deck.cards.len()).sum();
        let wait = if matches!(self.view, View::Study | View::Edit) { SAVE_AFTER + (unsaved / 25) as u32 } else { 1 };
        if self.quiet < wait {
            return false;
        }
        self.quiet = 0;
        self.save_all();
        self.update_pump();
        !self.status.is_empty()
    }

    /// Save now, or as soon as the screen is drawn if there is a pump.
    fn save_soon(&mut self) {
        if self.pump.is_none() {
            self.save_all();
        }
    }

    /// Called before the app hands focus back: stop any listener and save.
    pub fn leaving(&mut self) {
        self.cancel_transfer();
        self.background();
    }

    /// Something else is on the screen now.
    pub fn background(&mut self) {
        self.save_all();
        if let Some(p) = &self.pump {
            p.stop();
        }
        self.ticking = false;
    }

    // ------------------------------------------------------------------ input

    pub fn on_foreground(&mut self) {
        self.screen.refresh_size();
        if self.unlisted {
            self.reload();
        }
        self.update_pump();
        self.draw();
    }

    pub fn on_key(&mut self, key: Key) -> Action {
        self.quiet = 0;
        let action = self.key(key);
        self.update_pump();
        action
    }

    fn key(&mut self, key: Key) -> Action {
        if self.help {
            self.help = false; // any key closes help
            return Action::Stay;
        }
        if key == Key::F(1) && self.view != View::Edit {
            self.help = true;
            return Action::Stay;
        }
        self.status.clear();
        match self.view {
            View::List => return self.list_key(key),
            View::Browse => self.browse_key(key),
            View::Study => self.study_key(key),
            View::Summary if matches!(key, Key::Char('r' | 'R')) => {
                self.save_soon();
                self.start_study();
            }
            View::Summary => self.close_deck(),
            View::Days => self.view = View::List,
            View::DeckMenu { confirm_delete } => self.menu_key(key, confirm_delete),
            View::Transfer => self.transfer_key(key),
            View::Edit => self.edit_key(key),
        }
        Action::Stay
    }

    fn list_key(&mut self, key: Key) -> Action {
        let len = self.decks.len();
        match key {
            k if k.is_back() || k == Key::Char('q') => return Action::Leave,
            Key::Down | Key::Char('j') => self.list.step(1, len, self.visible_rows),
            Key::Up | Key::Char('k') => self.list.step(-1, len, self.visible_rows),
            Key::Enter => self.open_deck(false),
            Key::Char('r') | Key::Char('R') => self.open_deck(true),
            Key::Char('i') | Key::Char('I') => self.start_transfer(Kind::Import),
            Key::Char('m') | Key::Char('M') => {
                if let Some(e) = self.decks.get(self.list.selected) {
                    self.open = Some(Open::new(self.list.selected, e.deck.cards.len()));
                    self.view = View::DeckMenu { confirm_delete: false };
                }
            }
            Key::Char('n') | Key::Char('N') => self.edit(Form::name(Purpose::NewDeck, "")),
            Key::Char('p') | Key::Char('P') => self.view = View::Days,
            _ => {}
        }
        Action::Stay
    }

    fn open_deck(&mut self, study: bool) {
        let idx = self.list.selected;
        let Some(e) = self.decks.get(idx) else { return };
        let n = e.deck.cards.len();
        self.open = Some(Open::new(idx, n));
        if n == 0 {
            // An empty deck wants its first card.
            self.edit(Form::card(Purpose::NewCard, None));
        } else if study {
            self.start_study();
        } else {
            self.view = View::Browse;
        }
    }

    fn close_deck(&mut self) {
        self.save_soon();
        self.open = None;
        self.view = View::List;
    }

    fn start_study(&mut self) {
        let Some(today) = self.today() else {
            self.status = "Set the device clock to use scheduled study".into();
            self.view = if self.open.is_some() { View::Browse } else { View::List };
            return;
        };
        let Some(o) = self.open.as_mut() else { return };
        let states = self.decks[o.idx].deck.states();
        match Session::start(&states, today, &mut self.trng) {
            Ok(Some(s)) => {
                o.session = Some(s);
                o.flipped = false;
                o.typed.clear();
                self.view = View::Study;
            }
            Ok(None) => {
                self.status = match next_due_in(&states, today) {
                    Some(d) => format!("Nothing due. Next card in {}.", days(d)),
                    None => "Nothing due".into(),
                };
                self.view = View::Browse;
            }
            Err(_) => {
                self.status = "TRNG error: study not started".into();
                self.view = View::Browse;
            }
        }
    }

    fn browse_key(&mut self, key: Key) {
        if core::mem::take(&mut self.delete_card) {
            if matches!(key, Key::Char('y') | Key::Char('Y')) {
                self.delete_shown_card();
            }
            return;
        }
        if key.is_back() || key == Key::Char('q') {
            return self.close_deck();
        }
        let Some(o) = self.open.as_mut() else { return };
        let n = o.order.len();
        match key {
            Key::Right | Key::Char('n') | Key::F(3) => {
                if o.pos + 1 < n {
                    o.pos += 1;
                    o.flipped = false;
                }
            }
            Key::Left | Key::Char('p') => {
                if o.pos > 0 {
                    o.pos -= 1;
                    o.flipped = false;
                }
            }
            Key::Enter | Key::Char(' ') | Key::F(2) => o.flipped = !o.flipped,
            Key::Char('s') | Key::Char('S') => match shuffled_order(n, &mut self.trng) {
                Ok(order) => {
                    o.order = order;
                    o.pos = 0;
                    o.flipped = false;
                }
                Err(_) => self.status = "TRNG error: not shuffled".into(),
            },
            Key::Char('b') | Key::Char('B') => self.turn_deck(),
            Key::Char('a') | Key::Char('A') => self.edit(Form::card(Purpose::NewCard, None)),
            Key::Char('e') | Key::Char('E') => {
                if let Some(&i) = o.order.get(o.pos) {
                    let form = Form::card(Purpose::EditCard(i), self.decks[o.idx].deck.cards.get(i));
                    self.edit(form);
                }
            }
            Key::Char('x') | Key::Char('X') => self.delete_card = n > 0,
            Key::Char('r') | Key::Char('R') => self.start_study(),
            _ => {}
        }
    }

    /// Ask with the backs, or with the fronts again.
    fn turn_deck(&mut self) {
        let Some(o) = self.open.as_mut() else { return };
        let e = &mut self.decks[o.idx];
        e.deck.backs_first = !e.deck.backs_first;
        e.dirty = true;
        o.flipped = false;
        self.status = if e.deck.backs_first { "Asks with the backs now" } else { "Asks with the fronts now" }.into();
    }

    // ---------------------------------------------------------------- editing

    fn edit(&mut self, form: Form) {
        let full = self.open.as_ref().is_some_and(|o| self.decks[o.idx].deck.cards.len() >= MAX_CARDS);
        if form.purpose == Purpose::NewCard && full {
            self.status = format!("This deck is full: {MAX_CARDS} cards");
            return;
        }
        self.form = Some(form);
        self.view = View::Edit;
    }

    /// Back to the cards, or to the list if there are none.
    fn close_form(&mut self) {
        self.form = None;
        let Some(o) = self.open.as_mut() else {
            self.view = View::List;
            return;
        };
        let n = self.decks[o.idx].deck.cards.len();
        if n == 0 {
            return self.close_deck();
        }
        if o.order.len() != n {
            o.order = (0..n).collect();
        }
        o.pos = o.pos.min(n - 1);
        o.flipped = false;
        self.view = View::Browse;
    }

    fn edit_key(&mut self, key: Key) {
        let Some(form) = self.form.as_mut() else { return };
        match form.on_key(key) {
            Out::Stay => return,
            Out::Cancel => return self.close_form(),
            Out::Save => {}
        }
        let purpose = form.purpose;
        let (first, second) = (form.text(0).to_string(), form.text(1).to_string());
        if purpose == Purpose::NewDeck {
            let existing: Vec<&str> = self.decks.iter().map(|e| e.deck.name.as_str()).collect();
            let d = Deck::new(&deck::unique_name(&first, &existing), vec![]);
            match self.store.create_record(DECK_PREFIX, &mut self.trng, &d.to_bytes()) {
                Ok(key) => {
                    self.decks.push(Entry { key: key.clone(), deck: d, dirty: false });
                    self.show_deck(&key);
                    self.edit(Form::card(Purpose::NewCard, None));
                }
                Err(e) => {
                    log::error!("new deck failed: {:?}", e.kind());
                    form.note = "Not saved: storage is full or failing".into();
                }
            }
            return;
        }
        let Some(o) = self.open.as_mut() else { return };
        let entry = &mut self.decks[o.idx];
        entry.dirty = true;
        let key = entry.key.clone();
        match purpose {
            Purpose::RenameDeck => entry.deck.name = deck::clean_name(&first),
            Purpose::EditCard(i) => {
                if let Some(c) = entry.deck.cards.get_mut(i) {
                    // Its schedule stays: a mended card is still the same card.
                    let state = c.state;
                    *c = Card { state, ..Card::new(&first, &second) };
                }
            }
            _ => {
                entry.deck.cards.push(Card::new(&first, &second));
                o.order.push(entry.deck.cards.len() - 1);
                o.pos = o.order.len() - 1;
            }
        }
        let n = entry.deck.cards.len();
        if n <= BIG_DECK || self.pump.is_none() {
            self.save();
        }
        match purpose {
            Purpose::RenameDeck => {
                self.form = None;
                self.show_deck(&key);
                self.view = View::DeckMenu { confirm_delete: false };
            }
            Purpose::EditCard(_) => self.close_form(),
            _ => {
                self.close_form();
                let failed = self.status.clone();
                self.edit(Form::card(Purpose::NewCard, None));
                if let Some(f) = self.form.as_mut() {
                    f.note = if failed.is_empty() { format!("Card {n} added. Another one, or F4 when done.") } else { failed };
                }
            }
        }
    }

    /// Sort the decks by name again and open this one.
    fn show_deck(&mut self, key: &str) {
        self.decks.sort_by_key(|e| e.deck.name.to_lowercase());
        if let Some(i) = self.decks.iter().position(|e| e.key == key) {
            self.list.selected = i;
            self.list.clamp(self.decks.len(), self.visible_rows);
            self.open = Some(Open::new(i, self.decks[i].deck.cards.len()));
        }
    }

    fn delete_shown_card(&mut self) {
        let Some(o) = self.open.as_mut() else { return };
        let Some(&i) = o.order.get(o.pos) else { return };
        let entry = &mut self.decks[o.idx];
        entry.deck.cards.remove(i);
        entry.dirty = true;
        o.order.remove(o.pos);
        o.order.iter_mut().filter(|c| **c > i).for_each(|c| *c -= 1);
        self.save();
        self.close_form();
        if self.status.is_empty() {
            self.status = "Card deleted".into();
        }
    }

    fn study_key(&mut self, key: Key) {
        // While an answer is typed, letters and Backspace belong to it.
        if self.typing {
            if let Some(o) = self.open.as_mut().filter(|o| !o.flipped) {
                match key {
                    Key::Char(c) => {
                        o.typed.insert(c);
                        return;
                    }
                    Key::Backspace if !o.typed.is_empty() => {
                        o.typed.backspace();
                        return;
                    }
                    Key::Left => return o.typed.left(),
                    Key::Right => return o.typed.right(),
                    _ => {}
                }
            }
        }
        let flipped = self.open.as_ref().is_some_and(|o| o.flipped);
        if !flipped && matches!(key, Key::F(3) | Key::Char('t') | Key::Char('T')) {
            self.typing = !self.typing;
            if let Some(o) = self.open.as_mut() {
                o.typed.clear();
            }
            return;
        }
        if key.is_back() || key == Key::Char('q') {
            // end the session early; what was graded is kept, and summed up
            if self.open.as_ref().and_then(|o| o.session.as_ref()).is_some_and(|s| s.reviewed() > 0) {
                self.save_soon();
                self.view = View::Summary;
                return;
            }
            return self.close_deck();
        }
        let Some(today) = self.today() else { return };
        let Some(o) = self.open.as_mut() else { return };
        let Some(session) = o.session.as_mut() else { return };
        if !o.flipped {
            // A grade before the answer was seen shows the answer first.
            if matches!(key, Key::Enter | Key::Char(' ' | '1' | '2' | '3') | Key::F(2)) {
                o.flipped = true;
            }
            return;
        }
        let deck = &self.decks[o.idx].deck;
        let answer = session.current().and_then(|i| deck.cards.get(i)).map_or("", |c| deck.sides(c).1);
        let wrong = !o.typed.is_empty() && answer::check(o.typed.as_str(), answer) == Verdict::Wrong;
        let grade = match key {
            Key::Char('1') => Grade::Again,
            // After a wrong answer Enter means that.
            Key::Enter | Key::Char(' ') if wrong => Grade::Again,
            Key::Char('2') | Key::Enter | Key::Char(' ') => Grade::Good,
            Key::Char('3') => Grade::Easy,
            Key::F(2) => {
                o.flipped = false;
                return;
            }
            _ => return,
        };
        let deck = &mut self.decks[o.idx].deck;
        let mut states = deck.states();
        session.grade(&mut states, grade, today);
        deck.set_states(&states);
        self.decks[o.idx].dirty = true;
        o.flipped = false;
        o.typed.clear();
        let over = session.current().is_none();
        self.days.add(today, grade != Grade::Again);
        self.days_dirty = true;
        if over {
            self.save_soon();
            self.view = View::Summary;
        }
    }

    fn menu_key(&mut self, key: Key, confirm: bool) {
        if confirm {
            match key {
                Key::Char('y') | Key::Char('Y') => self.delete_open_deck(),
                _ => self.view = View::DeckMenu { confirm_delete: false },
            }
            return;
        }
        match key {
            k if k.is_back() || k == Key::Char('q') => self.close_deck(),
            Key::Char('e') | Key::Char('E') => self.start_transfer(Kind::Export),
            Key::Char('d') | Key::Char('D') => self.view = View::DeckMenu { confirm_delete: true },
            Key::Char('a') | Key::Char('A') => self.edit(Form::card(Purpose::NewCard, None)),
            Key::Char('b') | Key::Char('B') => self.turn_deck(),
            Key::Char('n') | Key::Char('N') => {
                if let Some(o) = &self.open {
                    let form = Form::name(Purpose::RenameDeck, &self.decks[o.idx].deck.name);
                    self.edit(form);
                }
            }
            _ => {}
        }
    }

    /// Deleting a deck deletes its key: no index to fall out of step.
    fn delete_open_deck(&mut self) {
        let Some(o) = self.open.take() else { return };
        let key = self.decks[o.idx].key.clone();
        match self.store.delete(&key) {
            Ok(()) => {
                self.decks.remove(o.idx);
                self.list.clamp(self.decks.len(), self.visible_rows);
                self.status = "Deck deleted".into();
            }
            Err(e) => {
                log::error!("delete failed: {:?}", e.kind());
                self.status = "Delete failed".into();
            }
        }
        self.view = View::List;
    }

    // -------------------------------------------------------------- transfers

    fn start_transfer(&mut self, kind: Kind) {
        if self.transfer.is_some() {
            return;
        }
        let content = match (kind, self.open.as_ref()) {
            (Kind::Export, Some(o)) => {
                let d = &self.decks[o.idx].deck;
                cards_to_tsv(&d.name, &d.cards)
            }
            (Kind::Export, None) => return,
            (Kind::Import, _) => String::new(),
        };
        // Fail closed: no random code, no listener.
        let code = match one_time_code(&mut self.trng) {
            Ok(c) => c,
            Err(_) => {
                self.status = "TRNG error: transfer not started".into();
                return;
            }
        };
        let id = self.next_xfer_id;
        self.next_xfer_id += 1;
        self.transfer = Some(Transfer::start(kind, id, code, content, self.self_cid, self.xfer_op));
        self.view = View::Transfer;
    }

    fn transfer_key(&mut self, key: Key) {
        if key.is_back() || key == Key::Char('q') {
            let kind = self.transfer.as_ref().map(|t| t.kind);
            self.cancel_transfer();
            self.status = "Transfer cancelled".into();
            self.view = if kind == Some(Kind::Export) { View::DeckMenu { confirm_delete: false } } else { View::List };
        }
    }

    fn cancel_transfer(&mut self) {
        if let Some(t) = self.transfer.take() {
            t.cancel();
        }
    }

    /// A worker finished. A message from a cancelled transfer (older id) is ignored.
    pub fn transfer_done(&mut self, id: usize, ok: bool, value: usize) {
        let Some(t) = self.transfer.take_if(|t| t.id == id) else { return };
        match (t.kind, ok) {
            (Kind::Export, true) => {
                self.status = format!("Exported {value} bytes");
                self.view = View::DeckMenu { confirm_delete: false };
            }
            (Kind::Export, false) => {
                self.status = format!("Export failed: {}", failure_text(value));
                self.view = View::DeckMenu { confirm_delete: false };
            }
            (Kind::Import, true) => {
                self.finish_import(&t, value);
                self.view = View::List;
            }
            (Kind::Import, false) => {
                self.status = format!("Import failed: {}", failure_text(value));
                self.view = View::List;
            }
        }
    }

    fn finish_import(&mut self, t: &Transfer, len: usize) {
        let Some(bytes) = t.take_payload() else {
            self.status = "Import failed: nothing received".into();
            return;
        };
        let text = String::from_utf8_lossy(&bytes);
        let Some(imp) = parse_tsv(&text, len >= MAX_IMPORT_BYTES) else {
            self.status = "Import failed: no cards found (need front<TAB>back lines)".into();
            return;
        };
        let existing: Vec<&str> = self.decks.iter().map(|e| e.deck.name.as_str()).collect();
        let fallback = format!("Imported {}", self.decks.len() + 1);
        let name = deck::unique_name(imp.name.as_deref().unwrap_or(&fallback), &existing);
        let d = Deck::new(&name, to_cards(&imp));
        // The deck is listed only after its key was written (0.1 updated the index regardless).
        match self.store.create_record(DECK_PREFIX, &mut self.trng, &d.to_bytes()) {
            Ok(key) => {
                let mut note = format!("Imported '{}': {} cards", d.name, d.cards.len());
                if imp.skipped > 0 {
                    note += &format!(", {} line(s) skipped", imp.skipped);
                }
                if imp.over_limit {
                    note += &format!(" (limit {})", deck::MAX_CARDS);
                }
                self.decks.push(Entry { key, deck: d, dirty: false });
                self.decks.sort_by(|a, b| a.deck.name.to_lowercase().cmp(&b.deck.name.to_lowercase()));
                self.status = note;
            }
            Err(e) => {
                log::error!("import save failed: {:?}", e.kind());
                self.status = "Import failed: couldn't save the deck".into();
            }
        }
    }

    // ---------------------------------------------------------------- drawing

    pub fn draw(&mut self) {
        self.screen.clear();
        if self.help {
            self.draw_help();
        } else {
            match self.view {
                View::List => self.draw_list(),
                View::Browse | View::Study => self.draw_card(),
                View::Summary => self.draw_summary(),
                View::DeckMenu { confirm_delete } => self.draw_menu(confirm_delete),
                View::Transfer => self.draw_transfer(),
                View::Edit => self.draw_edit(),
                View::Days => self.draw_days(),
            }
        }
        self.screen.flush();
    }

    fn status_line(&self, bottom: isize) {
        if !self.status.is_empty() {
            self.screen.para(bottom - 34, bottom, GlyphStyle::Small, &self.status);
        }
    }

    fn draw_list(&mut self) {
        let today = self.today();
        let s = &self.screen;
        let top = s.header("Flashcards");
        let bottom = s.footer("R study · Enter cards · N new · P progress · F1 help");
        let w = s.size().x;
        let small = s.line_height(GlyphStyle::Small);
        if self.decks.is_empty() && self.unlisted {
            s.para(top + 10, bottom, GlyphStyle::Regular, "Couldn't read your decks just now. Nothing was changed. Leave the app and open it again.");
            return self.status_line(bottom);
        }
        if self.decks.is_empty() {
            let reg = s.line_height(GlyphStyle::Regular);
            garden::draw(s, top + 40, top + 180, &[0, 1, 2, 3, 4, 5, 6]);
            let mut y = top + 210;
            for (style, text) in [(GlyphStyle::Bold, "Nothing planted yet"), (GlyphStyle::Regular, "N makes a deck here, card by card."), (GlyphStyle::Regular, "I brings one in from a computer.")] {
                s.text_centered(Point::new(8, y), Point::new(w - 8, y + reg), style, text);
                y += reg + 8;
            }
            return self.status_line(bottom);
        }
        let items: Vec<String> = self.decks.iter().map(|e| clip_to(&e.deck.name, 26)).collect();
        let split = bottom - 236;
        self.visible_rows = s.list(top, split, &items, &self.list).max(1);
        let row_h = s.line_height(GlyphStyle::Regular) + 4;
        for (row, i) in self.list.visible_range(items.len(), self.visible_rows).enumerate() {
            let d = &self.decks[i].deck;
            let text = match today.map(|t| d.waiting(t)) {
                _ if d.cards.is_empty() => "empty".into(),
                Some((0, 0)) => "done".into(),
                Some((due, 0)) => format!("{due} due"),
                Some((0, new)) => format!("{new} new"),
                Some((due, new)) => format!("{due} due, {new} new"),
                None => cards(d.cards.len()),
            };
            s.text_right(Point::new(w - 12, top + row as isize * row_h + 2), 130, GlyphStyle::Regular, &text);
        }
        let said = bottom - 2 * small - 10;
        if let Some(e) = self.decks.get(self.list.selected) {
            s.line(Point::new(6, split + 2), Point::new(w - 7, split + 2));
            let levels: Vec<u8> = e.deck.cards.iter().map(|c| level(&c.state)).collect();
            let each = garden::draw(s, split + 8 + small, said - 4, &levels);
            let known = levels.iter().filter(|l| **l >= 4).count();
            let text = match each {
                _ if levels.is_empty() => "Nothing planted here yet. Enter adds a card.".to_string(),
                1 => format!("{known} of {} known for a week or more", levels.len()),
                n => format!("{known} of {} known for a week or more. A plant is {n} cards.", levels.len()),
            };
            s.text_in(Point::new(6, split + 6), Point::new(w - 6, split + 6 + small), GlyphStyle::Small, &text);
        }
        if !self.status.is_empty() {
            return self.status_line(bottom);
        }
        if let Some(t) = today {
            let (due, new) = self.decks.iter().map(|e| e.deck.waiting(t)).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
            let (streak, studied) = (self.days.streak(t), self.days.on(t) > 0);
            let row = match (streak, studied) {
                (0, _) => "Every day a little, and they grow.".to_string(),
                (n, true) => format!("Today is done. {} in a row.", days(n)),
                (n, false) => format!("{} in a row. Today is still open.", days(n)),
            };
            let todo = match (due, new) {
                (0, 0) => {
                    let states: Vec<_> = self.decks.iter().flat_map(|e| e.deck.states()).collect();
                    match next_due_in(&states, t) {
                        Some(1) => format!("All done. Tomorrow: {}.", cards(coming::<2>(&states, t)[1])),
                        Some(d) => format!("All done. The next card comes in {}.", days(d)),
                        None => "All done.".into(),
                    }
                }
                (0, n) => format!("{} to meet. R starts the marked deck.", cards(n)),
                (n, _) => format!("{} to see again. R starts the marked deck.", cards(n)),
            };
            s.text(said + 2, GlyphStyle::Small, &row);
            s.text(said + 6 + small, GlyphStyle::Small, &todo);
        }
    }

    /// What was studied, day by day, and what is coming.
    fn draw_days(&mut self) {
        let today = self.today();
        let s = &self.screen;
        let top = s.header("Your progress");
        let bottom = s.footer("Any key: back to the decks");
        let Some(today) = today else {
            s.para(top + 8, bottom, GlyphStyle::Regular, "Set the device clock, and this shows what you study each day.");
            return;
        };
        let w = s.size().x;
        let (small, reg) = (s.line_height(GlyphStyle::Small), s.line_height(GlyphStyle::Regular));
        let streak = self.days.streak(today);
        let big = s.line_height(GlyphStyle::ExtraLarge);
        s.text_centered(Point::new(8, top + 8), Point::new(w - 8, top + 8 + big), GlyphStyle::ExtraLarge, &days(streak).replace("today", "0 days"));
        let mut y = top + 10 + big;
        let longest = self.days.longest();
        let text = match streak {
            0 => "One card makes it a first day.".to_string(),
            n if n < longest => format!("in a row. Your longest is {}.", days(longest)),
            _ => "in a row, your longest so far".to_string(),
        };
        s.text_centered(Point::new(8, y), Point::new(w - 8, y + reg), GlyphStyle::Regular, &text);
        y += reg + 12;
        // A column for each week, Monday on top. The more cards, the bigger the square.
        const WEEKS: isize = 17;
        const CELL: isize = 16;
        let (x0, y0) = (52, y);
        for (row, name) in ["Mon", "", "Wed", "", "Fri", "", "Sun"].iter().enumerate() {
            s.text_in(Point::new(10, y0 + row as isize * CELL + 1), Point::new(x0 - 2, y0 + row as isize * CELL + 1 + small), GlyphStyle::Small, name);
        }
        let monday = today as isize - weekday(today) as isize - (WEEKS - 1) * 7;
        let squares = (monday.max(0)..=today as isize).map(|day| {
            let i = day - monday;
            let (cx, cy) = (x0 + i / 7 * CELL + CELL / 2, y0 + i % 7 * CELL + CELL / 2);
            let r = match self.days.on(day as u32) {
                0 => 0,
                1..=5 => 2,
                6..=15 => 4,
                16..=30 => 5,
                _ => 6,
            };
            (Point::new(cx - r, cy - r), Point::new(cx + r, cy + r))
        });
        s.fill_rects(squares, PixelColor::Dark);
        let (cx, cy) = (x0 + (WEEKS - 1) * CELL, y0 + weekday(today) as isize * CELL);
        s.frame(Point::new(cx, cy), Point::new(cx + CELL, cy + CELL), 1);
        y = y0 + 7 * CELL + 6;
        let (n, right) = self.days.sum(today, 7);
        let week = if n == 0 { "Nothing in the last seven days yet.".into() } else { format!("Last seven days: {}, {}% right", cards(n as usize), right as u64 * 100 / n as u64) };
        s.text(y, GlyphStyle::Small, &week);
        y += small + 10;
        // The two weeks ahead.
        let states: Vec<_> = self.decks.iter().flat_map(|e| e.deck.states()).filter(|c| !c.is_new()).collect();
        let ahead = coming::<14>(&states, today);
        s.line(Point::new(6, y), Point::new(w - 7, y));
        s.text(y + 5, GlyphStyle::Small, "Coming up, from today");
        let (floor, ceiling) = (bottom - small - 6, y + 2 * small + 10);
        let most = ahead.iter().copied().max().unwrap_or(0).max(5) as isize;
        let step = (w - 20) / 14;
        for (i, n) in ahead.iter().enumerate() {
            let x = 10 + i as isize * step;
            let h = (floor - ceiling) * *n as isize / most;
            s.fill(Point::new(x + 1, floor - h), Point::new(x + step - 4, floor), PixelColor::Dark);
            if *n > 0 {
                s.text_centered(Point::new(x - 2, floor - h - small - 1), Point::new(x + step - 1, floor - h - 1), GlyphStyle::Small, &n.to_string());
            }
            let day = ["M", "T", "W", "T", "F", "S", "S"][weekday(today + i as u32) as usize];
            s.text_centered(Point::new(x - 2, floor + 3), Point::new(x + step - 1, floor + 3 + small), GlyphStyle::Small, day);
        }
    }

    fn draw_card(&self) {
        let s = &self.screen;
        let Some(o) = self.open.as_ref() else { return };
        let deck = &self.decks[o.idx].deck;
        let studying = self.view == View::Study;
        let (card_idx, progress) = match (&o.session, studying) {
            (Some(sess), true) => (sess.current().unwrap_or(0), format!("{} left", sess.remaining())),
            _ => (o.order.get(o.pos).copied().unwrap_or(0), format!("{}/{}", o.pos + 1, o.order.len())),
        };
        let top = s.header(&format!("{}  {}", deck::clean_name(&deck.name), progress));
        let bottom = s.footer(match (studying, o.flipped) {
            (true, false) if self.typing => "Enter check · F3 stop typing · F4 end",
            (true, false) => "Space show the answer · T type it · F4 end",
            (true, true) => "1 2 3 how did it go? · F4 end",
            (false, _) if self.delete_card => "Y delete this card · any other key keeps it",
            (false, _) => "Space flip · ←→ card · A add · E edit · R study · F1",
        });
        let Some(card) = deck.cards.get(card_idx) else { return };
        let (question, reply) = deck.sides(card);
        let verdict = (studying && !o.typed.is_empty()).then(|| answer::check(o.typed.as_str(), reply));
        let grading = studying && o.flipped;
        let w = s.size().x;
        let (small, bold) = (s.line_height(GlyphStyle::Small), s.line_height(GlyphStyle::Bold));
        // The card, with the edge of the pile showing under it.
        let foot = bottom - if grading { bold + small + 24 } else { small + 12 };
        let (tl, br) = (Point::new(8, top + 6), Point::new(w - 13, foot - 8));
        let (left, right) = (tl.x + 10, br.x - 10);
        let mut y = tl.y + 10;
        let say = |y: isize, text: &str, height: isize| {
            // Short cards get big letters.
            let style = if text.chars().count() <= 60 { GlyphStyle::Large } else { GlyphStyle::Regular };
            let line = s.line_height(style);
            let per_line = if style == GlyphStyle::Large { 20 } else { 40 };
            let tall = (text.chars().count() as isize / per_line + 1) * line;
            let at = y + ((height - tall) / 3).max(0);
            s.text_centered(Point::new(left, at), Point::new(right, y + height), style, text);
        };
        if o.flipped {
            y += s.text_in(Point::new(left, y), Point::new(right, y + 9 * small), GlyphStyle::Small, question) + 8;
            s.line(Point::new(left, y), Point::new(right, y));
            y += 8;
            let below = if verdict.is_some() { 3 * small + 14 } else { 0 };
            say(y, reply, br.y - y - 6 - below);
            if let Some(v) = verdict {
                let y = br.y - below;
                s.line(Point::new(left, y), Point::new(right, y));
                let word = match v {
                    Verdict::Right => "Right! You wrote:",
                    Verdict::Nearly => "Nearly. You wrote:",
                    Verdict::Wrong => "You wrote:",
                };
                s.text_in(Point::new(left, y + 6), Point::new(right, y + 6 + small), GlyphStyle::Small, word);
                s.text_in(Point::new(left, y + 8 + small), Point::new(right, y + 8 + 3 * small), GlyphStyle::Small, o.typed.as_str());
            }
        } else if studying && self.typing {
            let reg = s.line_height(GlyphStyle::Regular);
            let box_top = br.y - 2 * reg - 18;
            say(y, question, box_top - y - 6);
            // The end of a long answer is what is being typed.
            let shown = o.typed.display_with_cursor('|');
            let n = shown.chars().count();
            let shown: String = shown.chars().skip(n.saturating_sub(70)).collect();
            s.text_in(Point::new(left + 4, box_top + 5), Point::new(right - 4, box_top + 5 + 2 * reg), GlyphStyle::Regular, &shown);
            s.frame(Point::new(left - 4, box_top), Point::new(right + 4, br.y - 8), 1);
        } else {
            say(y, question, br.y - y - 6);
        }
        s.frame(tl, br, 2);
        for i in [3, 6] {
            s.line(Point::new(tl.x + i, br.y + i), Point::new(br.x + i, br.y + i));
            s.line(Point::new(br.x + i, tl.y + i), Point::new(br.x + i, br.y + i));
        }
        if grading {
            let each = (w - 16) / 3;
            for (i, (name, grade)) in [("1 Again", Grade::Again), ("2 Good", Grade::Good), ("3 Easy", Grade::Easy)].into_iter().enumerate() {
                let x = 8 + i as isize * each;
                let when = match card.state.days_after(grade) {
                    0 => "this session".into(),
                    d => format!("in {}", days(d)),
                };
                let y = foot + 6;
                s.text_centered(Point::new(x + 2, y + 3), Point::new(x + each - 6, y + 3 + bold), GlyphStyle::Bold, name);
                s.text_centered(Point::new(x + 2, y + 5 + bold), Point::new(x + each - 6, y + 5 + bold + small), GlyphStyle::Small, &when);
                // Thick: what Enter means.
                let enter = if verdict == Some(Verdict::Wrong) { 0 } else { 1 };
                s.frame(Point::new(x, y), Point::new(x + each - 4, y + bold + small + 9), if i == enter { 2 } else { 1 });
            }
        } else {
            let text = if self.delete_card { "Delete this card? It can't be brought back." } else { self.status.as_str() };
            if !text.is_empty() {
                s.text(bottom - small - 1, GlyphStyle::Small, text);
            }
        }
    }

    fn draw_summary(&mut self) {
        let today = self.today().unwrap_or(0);
        let s = &self.screen;
        let Some(o) = self.open.as_ref() else { return };
        let Some(sess) = &o.session else { return };
        let deck = &self.decks[o.idx].deck;
        let states = deck.states();
        let top = s.header(&clip_to(&deck.name, 36));
        let (due, new) = deck.waiting(today);
        let bottom = s.footer(if due + new > 0 { "R go on · any other key: back to the decks" } else { "Any key: back to the decks" });
        let w = s.size().x;
        let small = s.line_height(GlyphStyle::Small);
        let mut y = top + 12;
        let line = |y: &mut isize, style: GlyphStyle, text: &str| {
            let h = s.line_height(style);
            s.text_centered(Point::new(8, *y), Point::new(w - 8, *y + h), style, text);
            *y += h + 4;
        };
        let done = sess.total - sess.remaining();
        let all = sess.first_time == sess.total;
        line(&mut y, GlyphStyle::ExtraLarge, &if all { format!("All {done}!") } else { format!("{done} of {}", sess.total) });
        line(&mut y, GlyphStyle::Regular, &if all { "right first time".into() } else { format!("cards done, {} right first time", sess.first_time) });
        y += 6;
        let levels: Vec<u8> = states.iter().map(level).collect();
        garden::draw(s, y, y + 148, &levels);
        y += 158;
        // The last seven days, today last.
        let cell = 34;
        let x0 = (w - 7 * cell) / 2;
        for i in 0..7u32 {
            let Some(day) = today.checked_sub(6 - i) else { continue };
            let c = Point::new(x0 + i as isize * cell + cell / 2, y + 12);
            let a = Point::new(c.x - 11, c.y - 11);
            let b = Point::new(c.x + 11, c.y + 11);
            if self.days.on(day) > 0 {
                s.fill(a, b, PixelColor::Dark);
                // A tick.
                let tick = (0..5).map(|i| (c.x - 6 + i, c.y + i)).chain((0..9).map(|i| (c.x - 2 + i, c.y + 4 - i)));
                s.fill_rects(tick.map(|(x, y)| (Point::new(x, y - 1), Point::new(x + 1, y + 1))), PixelColor::Light);
            } else {
                s.frame(a, b, 1);
            }
            let name = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][weekday(day) as usize];
            s.text_centered(Point::new(c.x - cell / 2, y + 26), Point::new(c.x + cell / 2, y + 26 + small), GlyphStyle::Small, name);
        }
        y += 32 + small;
        let streak = self.days.streak(today);
        if streak > 1 {
            line(&mut y, GlyphStyle::Bold, &format!("{} in a row", days(streak)));
        }
        let next = match next_due_in(&states, today) {
            _ if due + new > 0 => format!("{} more when you like", cards(due + new)),
            Some(1) => format!("Tomorrow: {}", cards(coming::<2>(&states, today)[1])),
            Some(d) => format!("The next card comes in {}", days(d)),
            None => "Nothing else is scheduled".into(),
        };
        line(&mut y, GlyphStyle::Regular, &next);
        if !self.status.is_empty() {
            return self.status_line(bottom);
        }
        let missed: Vec<String> = sess.missed.iter().filter_map(|i| deck.cards.get(*i)).map(|c| clip_to(deck.sides(c).0, 44)).collect();
        if !missed.is_empty() {
            y += 6;
            s.line(Point::new(6, y), Point::new(w - 7, y));
            y += 5;
            let fit = ((bottom - y) / (small + 2) - 1).max(0) as usize;
            for text in std::iter::once("These slipped:").chain(missed.iter().map(String::as_str).take(fit)) {
                s.text(y, GlyphStyle::Small, text);
                y += small + 2;
            }
        }
    }

    fn draw_menu(&mut self, confirm: bool) {
        let today = self.today();
        let s = &self.screen;
        let Some(o) = self.open.as_ref() else { return };
        let d = &self.decks[o.idx].deck;
        let top = s.header("Manage deck");
        let bottom = s.footer(if confirm { "Y delete · any other key cancels" } else { "A add · N rename · B turn · E export · D delete" });
        let y = s.para(top, bottom, GlyphStyle::Bold, &d.name);
        let asks = if d.backs_first { "asks with the backs" } else { "asks with the fronts" };
        let y = s.para(y, bottom, GlyphStyle::Regular, &format!("{}, {asks}", cards(d.cards.len())));
        let y = draw_known(s, y + 8, d, today) + 8;
        if confirm {
            s.para(y, bottom, GlyphStyle::Bold, "Delete this deck? This can't be undone.");
        }
        self.status_line(bottom);
    }

    fn draw_edit(&self) {
        let s = &self.screen;
        let Some(form) = self.form.as_ref() else { return };
        let title = match (form.purpose, &self.open) {
            (Purpose::NewDeck, _) => "New deck".into(),
            (Purpose::RenameDeck, _) => "Rename deck".into(),
            (Purpose::NewCard, Some(o)) => format!("New card: {}", clip_to(&self.decks[o.idx].deck.name, 26)),
            (Purpose::NewCard, None) => "New card".into(),
            (Purpose::EditCard(_), _) => "Edit card".into(),
        };
        let top = s.header(&title);
        let last = form.at + 1 == form.fields().len();
        let bottom = s.footer(if last { "Enter save · F4 back" } else { "Enter next · ↑↓ side · F2 save · F4 back" });
        let w = s.size().x;
        let (small, reg) = (s.line_height(GlyphStyle::Small), s.line_height(GlyphStyle::Regular));
        let rows = if form.fields().len() == 1 { 2 } else { 9 };
        let mut y = top + 8;
        for (i, (label, field)) in form.labels().iter().zip(form.fields()).enumerate() {
            let here = i == form.at;
            s.text_in(Point::new(10, y), Point::new(w - 10, y + small), GlyphStyle::Small, label);
            y += small + 3;
            let text = if here { field.display_with_cursor('|') } else { field.as_str().to_string() };
            s.text_in(Point::new(12, y + 5), Point::new(w - 12, y + 5 + rows * reg), GlyphStyle::Regular, &text);
            s.frame(Point::new(6, y), Point::new(w - 7, y + rows * reg + 9), if here { 2 } else { 1 });
            y += rows * reg + 20;
        }
        if !form.note.is_empty() {
            s.para(bottom - 2 * small - 2, bottom, GlyphStyle::Small, &form.note);
        }
    }

    fn draw_transfer(&self) {
        let s = &self.screen;
        let Some(t) = self.transfer.as_ref() else { return };
        let (title, how, cmd) = match t.kind {
            Kind::Import => (
                "Import deck",
                "On your computer, send the code, then the deck, as one stream:".to_string(),
                format!("(echo {}; cat deck.tsv) | nc <device-ip> {}", t.code, Transfer::port(t.kind)),
            ),
            Kind::Export => (
                "Export deck",
                "On your computer, send the code and read the deck:".to_string(),
                format!("echo {} | nc <device-ip> {} > deck.tsv", t.code, Transfer::port(t.kind)),
            ),
        };
        let top = s.header(title);
        let bottom = s.footer("Backspace cancel");
        let y = s.para(top, bottom, GlyphStyle::Small, "One-time code:");
        let y = s.para(y, bottom, GlyphStyle::ExtraLarge, &t.code);
        let y = s.para(y, bottom, GlyphStyle::Small, &how);
        let y = s.para(y, bottom, GlyphStyle::Monospace, &cmd);
        let y = s.para(
            y,
            bottom,
            GlyphStyle::Small,
            &format!("Waits up to {} minutes. The device IP is in the network settings.", TIMEOUT_SECS / 60),
        );
        s.para(y, bottom, GlyphStyle::Small, "Not encrypted: the code and deck cross the network in plain text.");
    }

    fn draw_help(&self) {
        let s = &self.screen;
        let top = s.header("Help");
        let bottom = s.footer("Any key: close");
        let text = match self.view {
            View::List => "R study: twenty cards at most, ten of them new\nP your progress, day by day\nEnter look through the cards\nN make a new deck\nM manage: add, rename, turn, export, delete\nI import over the network\nUp/Down choose a deck\nBackspace or F4 leave the app",
            View::Browse => "Space or F2 flip\nLeft/Right or P/N previous/next\nA add cards\nE edit this card\nX delete this card\nB ask with the backs, or the fronts\nS shuffle\nR study due cards\nBackspace or F4 back",
            View::Study => "Space show the answer\nthen 1 again, 2 or Enter good, 3 easy\nT or F3 type your answers, F3 stop\nBackspace or F4 end the session\n\nCards you miss come round again. A typed answer is only compared: the grade is yours.",
            View::Summary => "R goes on with this deck. Any other key returns to the list.",
            View::Days => "Each square is a day, bigger the more you studied. The bars are the cards that come back in the next two weeks.",
            View::DeckMenu { .. } => "A add cards\nN rename the deck\nB ask with the backs, or the fronts\nE export to a computer (needs a code)\nD delete the deck\nBackspace or F4 back",
            View::Edit => "",
            View::Transfer => "Run the command shown on a computer on the same network.\nBackspace or F4 cancels and stops listening.",
        };
        s.para(top, bottom, GlyphStyle::Regular, text);
    }
}
