//! LAN import and export workers. Each runs on its own thread, so the main loop never blocks,
//! and reports back with an `XferDone` message. A worker only exists while the user has started
//! a transfer: nothing listens otherwise. Every transfer needs the one-time code on the
//! device's screen, ends after `TIMEOUT_SECS`, and can be cancelled at any moment.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flashcards_core::xfer::{
    handshake, Handshake, EXPORT_PORT, IMPORT_PORT, MAX_ATTEMPTS, MAX_IMPORT_BYTES, TIMEOUT_SECS,
};

const RUNNING: usize = 0;
const CANCELLED: usize = 2;
const TIMED_OUT: usize = 3;
/// Waiting for a client looks this often for a cancel or the deadline...
const POLL: Duration = Duration::from_millis(200);
/// ... and reading from one this often.
const READ_POLL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Import,
    Export,
}

pub struct Transfer {
    pub kind: Kind,
    pub id: usize,
    pub code: String,
    stop: Arc<AtomicUsize>,
    payload: Arc<Mutex<Option<Vec<u8>>>>,
}

impl Transfer {
    pub fn port(kind: Kind) -> u16 {
        match kind {
            Kind::Import => IMPORT_PORT,
            Kind::Export => EXPORT_PORT,
        }
    }

    /// Start a transfer. `content` is the text to send for an export. When it ends, `opcode` is
    /// sent to `cid` with `(id, ok, value)`; `value` is the byte count or a failure code.
    pub fn start(kind: Kind, id: usize, code: String, content: String, cid: xous::CID, opcode: usize) -> Transfer {
        let stop = Arc::new(AtomicUsize::new(RUNNING));
        let payload = Arc::new(Mutex::new(None));
        let (flag, slot, c) = (stop.clone(), payload.clone(), code.clone());
        std::thread::spawn(move || {
            let result = serve(kind, &c, &content, &flag, &slot);
            let (ok, value) = match result {
                Ok(n) => (1, n),
                Err(code) => (0, code),
            };
            xous::send_message(cid, xous::Message::new_scalar(opcode, id, ok, value, 0)).ok();
        });
        Transfer { kind, id, code, stop, payload }
    }

    /// Stop listening. The worker sees it within a moment, network or not.
    pub fn cancel(&self) { self.stop.store(CANCELLED, Ordering::SeqCst); }

    /// The received bytes of a finished import.
    pub fn take_payload(&self) -> Option<Vec<u8>> { self.payload.lock().ok().and_then(|mut p| p.take()) }
}

/// Returns bytes transferred, or a failure code for `xfer::failure_text`.
fn serve(
    kind: Kind,
    code: &str,
    content: &str,
    stop: &AtomicUsize,
    slot: &Mutex<Option<Vec<u8>>>,
) -> Result<usize, usize> {
    let end = Instant::now() + Duration::from_secs(TIMEOUT_SECS);
    let stopped = || match stop.load(Ordering::SeqCst) {
        RUNNING if Instant::now() >= end => Some(TIMED_OUT),
        RUNNING => None,
        reason => Some(reason),
    };
    let bind = || TcpListener::bind(("0.0.0.0", Transfer::port(kind)));
    // The transfer before this one may need a moment to let go of the port.
    let listener = bind()
        .or_else(|_| {
            std::thread::sleep(3 * POLL);
            bind()
        })
        .map_err(|e| {
            log::warn!("transfer: bind failed: {:?}", e);
            1usize
        })?;
    listener.set_nonblocking(true).map_err(|_| 1usize)?;
    let mut attempts = 0;
    loop {
        if let Some(reason) = stopped() {
            return Err(reason);
        }
        let (mut stream, peer) = match listener.accept() {
            Ok(client) => client,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(POLL);
                continue;
            }
            Err(_) => return Err(4),
        };
        stream.set_read_timeout(Some(READ_POLL)).ok();
        let mut buf: Vec<u8> = Vec::new();
        let mut body_start = None;
        let mut chunk = [0u8; 1024];
        loop {
            if let Some(reason) = stopped() {
                return Err(reason);
            }
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
                Err(_) => break,
            }
            if body_start.is_none() {
                match handshake(&buf, code) {
                    Handshake::Incomplete => continue,
                    Handshake::Wrong => break,
                    Handshake::Ok(off) => body_start = Some(off),
                }
            }
            // An export client sends only the code line; an import client goes on with the deck.
            if kind == Kind::Export || buf.len() >= body_start.unwrap_or(0) + MAX_IMPORT_BYTES {
                break;
            }
        }
        let Some(off) = body_start else {
            stream.write_all(b"wrong code\n").ok();
            attempts += 1;
            log::warn!("transfer: rejected a client ({attempts}/{MAX_ATTEMPTS})");
            if attempts >= MAX_ATTEMPTS {
                return Err(5);
            }
            continue;
        };
        log::info!("transfer: accepted {:?}", peer);
        return match kind {
            Kind::Export => stream.write_all(content.as_bytes()).map(|_| content.len()).map_err(|_| 4),
            Kind::Import => {
                let mut body = buf.split_off(off);
                body.truncate(MAX_IMPORT_BYTES);
                if body.is_empty() {
                    return Err(6);
                }
                let n = body.len();
                if let Ok(mut s) = slot.lock() {
                    *s = Some(body);
                }
                stream.write_all(b"ok\n").ok();
                Ok(n)
            }
        };
    }
}
