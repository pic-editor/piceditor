//! System clipboard with fallbacks.
//!
//! Uses the OS clipboard when available. Where it isn't (SSH sessions, Linux
//! without a display), copies are also sent to the terminal via OSC 52 so they
//! reach the local machine's clipboard, and an internal register serves pastes.

use std::io::{self, Write};

use crate::config::ClipboardMode;

pub struct Clipboard {
    mode: ClipboardMode,
    system: Option<arboard::Clipboard>,
    internal: String,
}

impl Clipboard {
    pub fn new(mode: ClipboardMode) -> Self {
        let system = if mode == ClipboardMode::System { arboard::Clipboard::new().ok() } else { None };
        Clipboard { mode, system, internal: String::new() }
    }

    pub fn set(&mut self, text: String) {
        let stored = self.system.as_mut().is_some_and(|c| c.set_text(text.clone()).is_ok());
        if !stored && self.mode != ClipboardMode::Internal {
            let _ = write_osc52(&text);
        }
        self.internal = text;
    }

    pub fn get(&mut self) -> String {
        self.system.as_mut().and_then(|c| c.get_text().ok()).unwrap_or_else(|| self.internal.clone())
    }
}

fn write_osc52(text: &str) -> io::Result<()> {
    let mut out = io::stdout();
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    out.flush()
}

pub fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    }
    let bytes = input.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        if chunk.len() == 1 {
            return None;
        }
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{base64, base64_decode};

    #[test]
    fn base64_round_trips() {
        for s in [&b""[..], b"f", b"fo", b"foo", b"foob", b"\x00\xff\x10 binary"] {
            assert_eq!(base64_decode(&base64(s)).unwrap(), s);
        }
        assert!(base64_decode("@@@@").is_none());
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
