//! The LAN transfer handshake. A transfer is started by the user on the device, which shows a
//! six-digit one-time code from the TRNG. A client must send that code as its first line.
//! This keeps a stray or hostile host on the network from injecting a deck or collecting an
//! export. It is NOT encryption: the code and the deck cross the network in plain text.

use crate::{Entropy, EntropyError};
use precursor_appkit_core::entropy::below;

pub const IMPORT_PORT: u16 = 7878;
pub const EXPORT_PORT: u16 = 7879;
/// Wrong codes tolerated before the transfer aborts.
pub const MAX_ATTEMPTS: usize = 3;
/// Whole-transfer deadline in seconds (waiting for a client plus receiving).
pub const TIMEOUT_SECS: u64 = 120;
/// Largest import body.
pub const MAX_IMPORT_BYTES: usize = 64 * 1024;
/// Longest first line (the code) a client may send before it is rejected.
pub const MAX_CODE_LINE: usize = 16;

/// Six random digits. Fails closed: a TRNG error is an error, never a code.
pub fn one_time_code<E: Entropy + ?Sized>(e: &mut E) -> Result<String, EntropyError> {
    Ok(format!("{:06}", below(e, 1_000_000)?))
}

/// Does `line` (without its newline) equal `code`, ignoring surrounding whitespace? Constant time
/// over the code length.
pub fn code_matches(line: &[u8], code: &str) -> bool {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let start = line.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(line.len());
    let end = line.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(start, |i| i + 1);
    let got = &line[start..end];
    let want = code.as_bytes();
    if got.len() != want.len() {
        return false;
    }
    got.iter().zip(want).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// What the bytes received so far say about the client.
#[derive(Debug, PartialEq, Eq)]
pub enum Handshake {
    /// No complete first line yet.
    Incomplete,
    /// The first line is not the code.
    Wrong,
    /// Correct code; the payload starts at this offset.
    Ok(usize),
}

/// Check the first line of an import stream.
pub fn handshake(received: &[u8], code: &str) -> Handshake {
    match received.iter().position(|&b| b == b'\n') {
        None if received.len() > MAX_CODE_LINE => Handshake::Wrong,
        None => Handshake::Incomplete,
        Some(nl) if nl > MAX_CODE_LINE => Handshake::Wrong,
        Some(nl) => {
            if code_matches(&received[..nl], code) {
                Handshake::Ok(nl + 1)
            } else {
                Handshake::Wrong
            }
        }
    }
}

/// Why a transfer ended, as reported to the UI (codes are carried in an IPC scalar).
pub fn failure_text(code: usize) -> &'static str {
    match code {
        1 => "couldn't open the port",
        2 => "cancelled",
        3 => "no client within 2 minutes",
        4 => "connection lost",
        5 => "too many wrong codes",
        6 => "nothing usable was received",
        _ => "unknown error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use precursor_appkit_core::entropy::testing::*;

    #[test]
    fn code_is_six_digits_unbiased_and_fails_closed() {
        let mut e = XorShift(1);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..200 {
            let c = one_time_code(&mut e).unwrap();
            assert_eq!(c.len(), 6);
            assert!(c.bytes().all(|b| b.is_ascii_digit()));
            seen.insert(c);
        }
        assert!(seen.len() > 190, "codes vary");
        assert!(one_time_code(&mut Broken).is_err());
    }

    #[test]
    fn matching_ignores_whitespace_only() {
        assert!(code_matches(b"123456", "123456"));
        assert!(code_matches(b"  123456 \r", "123456"));
        assert!(!code_matches(b"123457", "123456"));
        assert!(!code_matches(b"12345", "123456"));
        assert!(!code_matches(b"1234567", "123456"));
        assert!(!code_matches(b"", "123456"));
    }

    #[test]
    fn handshake_states() {
        assert_eq!(handshake(b"", "123456"), Handshake::Incomplete);
        assert_eq!(handshake(b"1234", "123456"), Handshake::Incomplete);
        assert_eq!(handshake(b"123456\nfront\tback\n", "123456"), Handshake::Ok(7));
        assert_eq!(handshake(b"123456\r\nx", "123456"), Handshake::Ok(8));
        assert_eq!(handshake(b"000000\nfront\tback\n", "123456"), Handshake::Wrong);
        // no newline but already too long: reject without reading more
        assert_eq!(handshake(&[b'1'; 40], "123456"), Handshake::Wrong);
        // a deck sent without the code is rejected, not stored
        assert_eq!(handshake(b"#name:Evil\nq\ta\n", "123456"), Handshake::Wrong);
        // a long first line that does end in a newline
        let mut long = vec![b'1'; 40];
        long.push(b'\n');
        assert_eq!(handshake(&long, "123456"), Handshake::Wrong);
    }

    #[test]
    fn failure_texts() {
        assert_eq!(failure_text(2), "cancelled");
        assert_eq!(failure_text(77), "unknown error");
        const { assert!(MAX_CODE_LINE >= 8) };
    }
}
