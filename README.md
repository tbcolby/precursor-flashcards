# Precursor Flashcards

Spaced-repetition flashcards for [Precursor](https://precursor.dev). Decks live in the PDDB (encrypted at rest under your PIN). Decks come in and go out as plain TSV text over your local network, with a one-time code; see "Network transfer" for exactly what that does and does not protect.

Version 0.2. Not yet run on Renode or hardware: `capture.py` is written but unrun. The screenshots in `screenshots/` are from the 0.1 build (they show the IME bar that 0.1's Chat registration caused) and are kept only as history.

## Features

- Multiple decks, up to 500 cards each, fronts and backs up to 300 characters. A demo deck ("Xous Basics") is added once on first run.
- Write decks on the device: make a deck, add, edit and delete cards, rename. An edited card keeps its schedule.
- Type your answers if you like. Capitals, accents and signs don't matter, the first part of an answer is enough ("Blue jay" for "Blue jay, pretending"), and a slip in the spelling says "Nearly". The grade stays yours.
- Ask with the backs instead of the fronts, remembered per deck.
- See how well each deck is known and what comes up when, on the deck list and in Manage.
- Browse: flip, next/previous, shuffle (unbiased, TRNG-seeded, without changing the stored order).
- Study with spaced repetition: Leitner boxes with intervals of 0, 1, 3, 7, 16 and 35 days. Cards that are due come up in random order; grade each as Again (back to box 0, comes round again this session), Good (up one box) or Easy (up two). The answer screen says when each grade brings the card back, and a summary (also when you stop early) shows how it went and what is next due. A due date further off than the longest interval means the clock was wrong when the card was graded, so the card is due now. The deck list shows `due / total` per deck.
- Import and export TSV over the LAN, started by you, with a one-time code, a two-minute limit and a cancel key.
- Manage: export, delete (a real delete: each deck is its own PDDB key).

## Keys

Every screen leaves with Backspace or F4 (the `∴` menu key belongs to the OS). F1 shows help on any screen.

| Screen | Keys |
|--------|------|
| Deck list | Up/Down (or J/K), Enter browse, R study due cards, N new deck, I import, M manage, Q / Backspace / F4 leave the app |
| Browse | Space / Enter / F2 flip, Right / N / F3 next, Left / P previous, S shuffle, A add cards, E edit, X delete (then Y), B backs or fronts first, R study, Q / Backspace / F4 back |
| Study | Space / Enter / F2 show the answer (so do 1, 2 and 3), then 1 again, 2 or Enter good, 3 easy; T or F3 type the answers (F3 stops; Enter checks, and then means again after a wrong answer); Q / Backspace / F4 end the session (graded cards are kept) |
| New or edited card | Type; Enter next side, then save; F2 save; Up/Down side; Backspace on an empty side goes back one; F4 back (twice if something was typed) |
| Manage | A add cards, N rename, B backs or fronts first, E export, D delete (then Y to confirm), Q / Backspace / F4 back |
| Transfer | Q / Backspace / F4 cancel and stop listening |

## Loading your own cards

Write a TSV file: an optional `#name:` line, then `front<TAB>back` per line. Lines starting with `#` are comments (put a space before the `#` for a card that starts with one, as exports do); blank lines and lines without both sides are skipped (the app tells you how many).

```
#name:Spanish Vocab
hola	hello
gato	cat
```

## Network transfer

Press I on the deck list (import) or E in a deck's Manage screen (export). Nothing listens until you do, and the listener stops when the transfer finishes, is cancelled, or after two minutes.

The device shows a six-digit code from the hardware TRNG and the command to run. A client must send the code as its first line:

```bash
(echo 123456; cat deck.tsv) | nc <device-ip> 7878      # import
echo 123456 | nc <device-ip> 7879 > deck.tsv            # export (add -q 5 for GNU netcat)
```

Three wrong codes end the transfer. Import accepts at most 64 KB, and that limit and the two-minute deadline cover the whole transfer, so a client that sends slowly is cut off. An import that hits the size cap drops its partial last line. An imported deck is added to the list only after it was written to the PDDB. Imported text is clipped (names to 48 characters, card sides to 300) and capped at 500 cards.

**This is not encrypted.** The code and the deck cross the network as plain text, so anyone who can watch your network traffic can read both. The code only stops other hosts from injecting or collecting a deck without it. Use it on a network you trust.

## Storage

Dictionary `flashcards`: one key per deck (`deck.` plus 16 random hex digits; a versioned JSON record holding the name, cards and each card's schedule) and a `meta` key that records that the demo deck was offered. A deck is rewritten (delete and recreate) only when its schedule changed: at the end of a study session, after each card written or changed, on leaving a deck, on losing focus. If a save fails (a full store) the last saved copy is put back and the save is tried again later. Decks are reloaded when the set of open PDDB bases changes. A damaged deck opens with every card that is still whole. One with none left, or from a newer version, is left alone and counted on screen.

Decks from 0.1 (a `_index` key plus binary `deck.<name>` keys) are converted to the new format on first start; an old key is deleted only after its replacement was written.

## Scheduling and the clock

Due dates are in whole days of the device's local time. If the clock has never been set, Study says so and Browse still works. Scheduling is a plain Leitner box scheme, not SM-2: there is no per-card ease factor.

## Layout

```
core/          flashcards-core: deck (records, limits, 0.1 reader), tsv, sched, xfer (handshake)
src/main.rs    registration and message routing (no pump)
src/app.rs     keys -> core, storage, drawing
src/net.rs     import/export worker threads
```

Building: `bin/integrate --xous-root <xous-core> --grade <this repo>` from [xous-dev-toolkit](https://github.com/tbcolby/xous-dev-toolkit). Host tests: `cd core && cargo test` (39 tests). Manifest: `manifest-fragment.json`, key `flashcards` (GAM app name `gam::APP_NAME_FLASHCARDS`).

## Fixed from the 0.1 audit

- Deleting a deck left a ghost entry or a duplicate (the index was rewritten without truncating): one PDDB key per deck, no index.
- Import and export blocked the whole app on `accept()` with no way out: they run on worker threads with a cancel key, a deadline and a status screen.
- The listeners were bound to the whole network with no authentication and an unbounded slow-sender window: they start only on request and need a TRNG one-time code (plain text on the wire, as above).
- Shuffle used the low bits of an LCG seeded from a server ID: now an unbiased Fisher-Yates from the TRNG.
- `UxType::Chat` (IME bar, key echo): framebuffer app sized from the canvas.
- A damaged card count aborted on the 32-bit device (`with_capacity`), over-long names broke the PDDB key name, an empty `#name:` hid the deck, card text over 3072 bytes could panic the text box: all validated or clipped, with tests.
- Every GAM call used `.expect`: the shared screen helpers ignore transient errors.
- `try_mount()` at boot (PIN prompt race): the store waits for the PDDB to be mounted.
- Quit terminated the process: it now leaves via `relinquish_focus`.

## Limitations

- Transfers are plain text on the LAN (see above).
- Card text is clipped at 300 characters per side and is not paged.
- No per-card ease factor and no long-term statistics beyond the chart per deck.

## Author

Made by Tyler Colby, [Colby's Data Movers, LLC](https://colbysdatamovers.com). Apache-2.0, see [LICENSE](LICENSE).
