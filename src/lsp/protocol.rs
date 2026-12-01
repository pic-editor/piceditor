//! JSON-RPC framing (`Content-Length` headers) and `file://` URIs.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// Encodes one JSON-RPC message with its `Content-Length` header.
pub(crate) fn encode(msg: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(msg).expect("JSON values always serialize");
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    out
}

/// Accumulates bytes read from a server and splits them into message bodies,
/// however the reads happen to be cut.
#[derive(Default)]
pub(crate) struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete message body, `Ok(None)` if more bytes are needed,
    /// or an error if the header is malformed (the stream can't be resynced).
    pub(crate) fn next_message(&mut self) -> Result<Option<Vec<u8>>, String> {
        let Some(header_end) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            if self.buf.len() > 8192 {
                return Err("header too long".into());
            }
            return Ok(None);
        };
        let header = std::str::from_utf8(&self.buf[..header_end]).map_err(|_| "header is not UTF-8".to_string())?;
        let mut length = None;
        for line in header.split("\r\n") {
            let Some((name, value)) = line.split_once(':') else {
                return Err(format!("malformed header line {line:?}"));
            };
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().map_err(|_| format!("bad Content-Length {value:?}"))?);
            }
        }
        let length = length.ok_or_else(|| "missing Content-Length".to_string())?;
        let body_start = header_end + 4;
        if self.buf.len() < body_start + length {
            return Ok(None);
        }
        let body = self.buf[body_start..body_start + length].to_vec();
        self.buf.drain(..body_start + length);
        Ok(Some(body))
    }
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
}

/// `file://` URI of an absolute path.
pub(crate) fn path_to_uri(path: &Path) -> String {
    let bytes = path_bytes(path);
    let mut uri = String::from("file://");
    if !bytes.starts_with(b"/") {
        uri.push('/');
    }
    for &b in bytes.iter() {
        if is_unreserved(b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// Path of a `file://` URI; `None` for other schemes.
pub(crate) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // Skip an authority such as `localhost`.
    let rest = &rest[rest.find('/')?..];
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 2 < raw.len()
            && let (Some(hi), Some(lo)) = (hex_value(raw[i + 1]), hex_value(raw[i + 2]))
        {
            bytes.push((hi << 4) | lo);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    Some(bytes_to_path(bytes))
}

fn hex_value(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().replace('\\', "/").into_bytes()
}

#[cfg(unix)]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    let s = String::from_utf8_lossy(&bytes).into_owned();
    // `/C:/x` -> `C:/x`
    let s = match s.as_bytes() {
        [b'/', _, b':', ..] => s[1..].to_string(),
        _ => s,
    };
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encodes_with_content_length() {
        let out = encode(&json!({"a": "é"}));
        let text = String::from_utf8(out).unwrap();
        // `{"a":"é"}` is 10 bytes (é is 2).
        assert_eq!(text, "Content-Length: 10\r\n\r\n{\"a\":\"é\"}");
    }

    #[test]
    fn decodes_split_reads() {
        let frame = encode(&json!({"id": 1, "result": null}));
        let mut dec = FrameDecoder::default();
        for chunk in frame.chunks(3) {
            assert_eq!(dec.next_message().unwrap(), None);
            dec.push(chunk);
        }
        let body = dec.next_message().unwrap().unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({"id": 1, "result": null}));
        assert_eq!(dec.next_message().unwrap(), None);
    }

    #[test]
    fn decodes_multiple_messages_in_one_read() {
        let mut bytes = encode(&json!(1));
        bytes.extend(b"content-length: 3\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n[2]");
        bytes.extend(&encode(&json!("three"))[..5]);
        let mut dec = FrameDecoder::default();
        dec.push(&bytes);
        assert_eq!(dec.next_message().unwrap().unwrap(), b"1");
        assert_eq!(dec.next_message().unwrap().unwrap(), b"[2]");
        assert_eq!(dec.next_message().unwrap(), None);
        dec.push(&encode(&json!("three"))[5..]);
        assert_eq!(dec.next_message().unwrap().unwrap(), b"\"three\"");
    }

    #[test]
    fn rejects_bad_headers() {
        let mut dec = FrameDecoder::default();
        dec.push(b"Content-Type: x\r\n\r\n{}");
        assert!(dec.next_message().is_err());
    }

    #[test]
    fn uris_round_trip() {
        let p = Path::new("/home/me/my project/naïve#1.rs");
        let uri = path_to_uri(p);
        assert_eq!(uri, "file:///home/me/my%20project/na%C3%AFve%231.rs");
        assert_eq!(uri_to_path(&uri).unwrap(), p);
        assert_eq!(uri_to_path("file://localhost/tmp/a.rs").unwrap(), Path::new("/tmp/a.rs"));
        assert_eq!(uri_to_path("file:///tmp/a%3a.rs").unwrap(), Path::new("/tmp/a:.rs"));
        assert!(uri_to_path("untitled:1").is_none());
    }
}
