//! Key handling, saving and drawing for Flashcards. Deck records, TSV, scheduling and the
//! transfer handshake live in `flashcards-core`.

use flashcards_core::deck::{self, decode_legacy, Deck};
use flashcards_core::sched::{next_due_in, Grade, Session};
use flashcards_core::tsv::{cards_to_tsv, parse_tsv, to_cards};
use flashcards_core::xfer::{failure_text, one_time_code, MAX_IMPORT_BYTES, TIMEOUT_SECS};
use flashcards_core::{is_record_key, shuffled_order};
use gam::menu::Point;
use gam::GlyphStyle;
use precursor_appkit::keys::Key;
use precursor_appkit::layout::ListState;
use precursor_appkit::rng::Trng;
use precursor_appkit::screen::Screen;
use precursor_appkit::store::Store;

use crate::net::{Kind, Transfer};

pub const DICT: &str = "flashcards";
const DECK_PREFIX: &str = "deck.";
const META_KEY: &str = "meta";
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

/// `Store::write_bytes` deletes the old record first, so a write that fails
/// (a full store) would lose the deck. Put the old one back if that happens.
fn write_or_restore(store: &Store, key: &str, bytes: &[u8]) -> std::io::Result<()> {
    let old = store.read_bytes(key)?;
    store.write_bytes(key, bytes).inspect_err(|_| {
        if let Some(old) = old {
            store.write_bytes(key, &old).ok();
        }
    })
}

fn days(n: u32) -> String {
    match n {
        0 => "today".into(),
        1 => "1 day".into(),
        n => format!("{n} days"),
    }
}

fn cards(n: usize) -> String { format!("{n} card{}", if n == 1 { "" } else { "s" }) }

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    List,
    Browse,
    Study,
    Summary,
    DeckMenu { confirm_delete: bool },
    Transfer,
}

/// The deck being reviewed.
struct Open {
    idx: usize,
    /// Browsing order (shuffled without touching the stored order).
    order: Vec<usize>,
    pos: usize,
    flipped: bool,
    session: Option<Session>,
}

pub struct App {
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
}

impl App {
    pub fn new(screen: Screen, store: Store, trng: Trng, self_cid: xous::CID, xfer_op: usize) -> Self {
        let mut app = Self {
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
        self.open = None;
        if matches!(self.view, View::Browse | View::Study | View::Summary | View::DeckMenu { .. }) {
            self.view = View::List;
        }
        let keys = match self.store.keys() {
            Ok(k) => k,
            Err(e) => {
                log::error!("couldn't list keys: {:?}", e.kind());
                self.status = "Couldn't read saved decks".into();
                self.decks.clear();
                return;
            }
        };
        self.migrate_legacy(&keys);
        let loaded = match self.store.load_records(DECK_PREFIX, Deck::from_bytes) {
            Ok(l) => l,
            Err(e) => {
                log::error!("couldn't load decks: {:?}", e.kind());
                self.status = "Couldn't read saved decks".into();
                self.decks.clear();
                return;
            }
        };
        self.decks = loaded.items.into_iter().map(|(key, deck, _)| Entry { key, deck, dirty: false }).collect();
        self.decks.sort_by(|a, b| a.deck.name.to_lowercase().cmp(&b.deck.name.to_lowercase()));
        if loaded.unreadable > 0 {
            self.status = format!("Left alone, couldn't be read: {} deck(s)", loaded.unreadable);
        }
        self.seed_demo(loaded.unreadable);
        self.list.clamp(self.decks.len(), self.visible_rows);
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
            match write_or_restore(&self.store, &e.key, &e.deck.to_bytes()) {
                Ok(()) => e.dirty = false,
                Err(err) => {
                    log::error!("save failed: {:?}", err.kind());
                    self.status = "Not saved: storage is full or failing. Will try again.".into();
                }
            }
        }
    }

    /// Called before the app hands focus back: stop any listener and save.
    pub fn leaving(&mut self) {
        self.cancel_transfer();
        self.save();
    }

    // ------------------------------------------------------------------ input

    pub fn on_foreground(&mut self) {
        self.screen.refresh_size();
        self.draw();
    }

    pub fn on_key(&mut self, key: Key) -> Action {
        if self.help {
            self.help = false; // any key closes help
            return Action::Stay;
        }
        if key == Key::F(1) {
            self.help = true;
            return Action::Stay;
        }
        self.status.clear();
        match self.view {
            View::List => return self.list_key(key),
            View::Browse => self.browse_key(key),
            View::Study => self.study_key(key),
            View::Summary => self.close_deck(),
            View::DeckMenu { confirm_delete } => self.menu_key(key, confirm_delete),
            View::Transfer => self.transfer_key(key),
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
                if len > 0 {
                    self.open = Some(Open { idx: self.list.selected, order: vec![], pos: 0, flipped: false, session: None });
                    self.view = View::DeckMenu { confirm_delete: false };
                }
            }
            _ => {}
        }
        Action::Stay
    }

    fn open_deck(&mut self, study: bool) {
        let idx = self.list.selected;
        let Some(e) = self.decks.get(idx) else { return };
        if e.deck.cards.is_empty() {
            self.status = "This deck has no cards".into();
            return;
        }
        let n = e.deck.cards.len();
        let order = (0..n).collect();
        self.open = Some(Open { idx, order, pos: 0, flipped: false, session: None });
        if study {
            self.start_study();
        } else {
            self.view = View::Browse;
        }
    }

    fn close_deck(&mut self) {
        self.save();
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
            Key::Char('r') | Key::Char('R') => self.start_study(),
            _ => {}
        }
    }

    fn study_key(&mut self, key: Key) {
        if key.is_back() || key == Key::Char('q') {
            // end the session early; what was graded is kept, and summed up
            if self.open.as_ref().and_then(|o| o.session.as_ref()).is_some_and(|s| s.reviewed() > 0) {
                self.save();
                self.view = View::Summary;
                return;
            }
            return self.close_deck();
        }
        let Some(today) = self.today() else { return };
        let Some(o) = self.open.as_mut() else { return };
        let Some(session) = o.session.as_mut() else { return };
        if !o.flipped {
            if matches!(key, Key::Enter | Key::Char(' ') | Key::F(2)) {
                o.flipped = true;
            }
            return;
        }
        let grade = match key {
            Key::Char('1') => Grade::Again,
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
        if session.current().is_none() {
            self.save();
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
        let bottom = s.footer("Enter browse · R study · I import · M manage · F1 help");
        if self.decks.is_empty() {
            s.para(top, bottom, GlyphStyle::Regular, "No decks. Press I to import one over the network.");
        } else {
            let items: Vec<String> = self
                .decks
                .iter()
                .map(|e| match today {
                    Some(t) => format!("{} ({} due / {})", e.deck.name, e.deck.due_count(t), e.deck.cards.len()),
                    None => format!("{} ({} cards)", e.deck.name, e.deck.cards.len()),
                })
                .collect();
            self.visible_rows = s.list(top, bottom - 36, &items, &self.list).max(1);
        }
        if self.status.is_empty() {
            if let Some(t) = today {
                let due: usize = self.decks.iter().map(|e| e.deck.due_count(t)).sum();
                let text = if due == 0 { "All done for today.".into() } else { format!("{} to study today. R starts the chosen deck.", cards(due)) };
                s.para(bottom - 20, bottom, GlyphStyle::Small, &text);
            }
        }
        self.status_line(bottom);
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
            (true, false) => "Space show the answer · Backspace end",
            (true, true) => "1 2 3 how did it go? · Backspace end",
            (false, _) => "Space flip · ←→ card · S shuffle · R study · F4 back",
        });
        let Some(card) = deck.cards.get(card_idx) else { return };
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
            y += s.text_in(Point::new(left, y), Point::new(right, y + 9 * small), GlyphStyle::Small, &card.front) + 8;
            s.line(Point::new(left, y), Point::new(right, y));
            y += 8;
            say(y, &card.back, br.y - y - 6);
        } else {
            say(y, &card.front, br.y - y - 6);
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
                s.frame(Point::new(x, y), Point::new(x + each - 4, y + bold + small + 9), 1);
            }
        } else {
            self.status_line(bottom);
        }
    }

    fn draw_summary(&mut self) {
        let today = self.today().unwrap_or(0);
        let s = &self.screen;
        let Some(o) = self.open.as_ref() else { return };
        let Some(sess) = &o.session else { return };
        let states = self.decks[o.idx].deck.states();
        let top = s.header(if sess.current().is_none() { "Session complete" } else { "Session ended" });
        let bottom = s.footer("Any key: back to the decks");
        let w = s.size().x;
        let big = s.line_height(GlyphStyle::ExtraLarge);
        let first_time = sess.first_time;
        let mut y = top + 24;
        let line = |y: &mut isize, style: GlyphStyle, text: &str| {
            let h = s.line_height(style);
            s.text_centered(Point::new(8, *y), Point::new(w - 8, *y + h), style, text);
            *y += h + 6;
        };
        line(&mut y, GlyphStyle::Regular, &deck::clean_name(&self.decks[o.idx].deck.name));
        y += big / 2;
        let done = sess.total - sess.remaining();
        line(&mut y, GlyphStyle::ExtraLarge, &format!("{done} of {}", sess.total));
        line(&mut y, GlyphStyle::Regular, "cards done");
        y += big / 2;
        line(&mut y, GlyphStyle::Regular, &format!("{first_time} right first time"));
        line(&mut y, GlyphStyle::Regular, &format!("Again {}   Good {}   Easy {}", sess.again, sess.good, sess.easy));
        y += big / 2;
        let due = states.iter().filter(|c| c.is_due(today)).count();
        let next = match next_due_in(&states, today) {
            _ if due > 0 => format!("{} still to do today", cards(due)),
            Some(d) => format!("Next card due in {}", days(d)),
            None => "Nothing else is scheduled".into(),
        };
        line(&mut y, GlyphStyle::Bold, &next);
        self.status_line(bottom);
    }

    fn draw_menu(&self, confirm: bool) {
        let s = &self.screen;
        let Some(o) = self.open.as_ref() else { return };
        let d = &self.decks[o.idx].deck;
        let top = s.header("Manage deck");
        let bottom = s.footer(if confirm { "Y delete · any other key cancels" } else { "E export · D delete · Backspace back" });
        let y = s.para(top, bottom, GlyphStyle::Bold, &d.name);
        let y = s.para(y, bottom, GlyphStyle::Regular, &cards(d.cards.len()));
        if confirm {
            s.para(y, bottom, GlyphStyle::Bold, "Delete this deck permanently?");
        }
        self.status_line(bottom);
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
            View::List => "Up/Down choose a deck\nEnter browse it\nR study cards that are due\nI import over the network\nM manage (export, delete)\nBackspace or F4 leave the app",
            View::Browse => "Space or F2 flip\nLeft/Right or P/N previous/next\nF3 next\nS shuffle\nR study due cards\nBackspace or F4 back",
            View::Study => "Space show the answer\nthen 1 again, 2 or Enter good, 3 easy\nBackspace or F4 end the session\nCards you miss come round again.",
            View::Summary => "Any key returns to the list.",
            View::DeckMenu { .. } => "E export to a computer (needs a code)\nD delete the deck\nBackspace or F4 back",
            View::Transfer => "Run the command shown on a computer on the same network.\nBackspace or F4 cancels and stops listening.",
        };
        s.para(top, bottom, GlyphStyle::Regular, text);
    }
}
