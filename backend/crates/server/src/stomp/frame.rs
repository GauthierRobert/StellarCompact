//! STOMP 1.2 frame codec.
//!
//! The decoder is a pure function over a byte slice with explicit limits. It never panics and
//! never allocates more than the input it was handed, whatever the input is (see the fuzz-style
//! tests at the bottom).
//!
//! Wire format:
//!
//! ```text
//! COMMAND\n
//! header:value\n
//! \n
//! body\0
//! ```
//!
//! * lines end with `\n` or `\r\n`;
//! * header names/values use the 1.2 escapes `\\`, `\n`, `\r`, `\c` — except on
//!   CONNECT/STOMP/CONNECTED frames, which are never escaped (spec, backwards compatibility);
//! * when a header repeats, the first occurrence wins;
//! * with `content-length` the body is exactly that many bytes (it may contain NUL) followed by
//!   NUL; without it the body runs to the first NUL;
//! * a bare end-of-line between frames is a heart-beat.

use std::fmt;

use bytes::Bytes;

/// The STOMP commands this server understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    /// Client: open the STOMP session.
    Connect,
    /// Client: 1.1+ alias of CONNECT.
    Stomp,
    /// Server: session accepted.
    Connected,
    /// Client: application message.
    Send,
    /// Client: subscribe to a destination.
    Subscribe,
    /// Client: drop a subscription.
    Unsubscribe,
    /// Client: acknowledge (tolerated, no-op: every subscription is `ack:auto`).
    Ack,
    /// Client: negative acknowledge (tolerated, no-op).
    Nack,
    /// Client: graceful goodbye.
    Disconnect,
    /// Server: a message for a subscription.
    Message,
    /// Server: acknowledges a client frame that carried `receipt`.
    Receipt,
    /// Server: something went wrong.
    Error,
}

impl Command {
    /// The wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "CONNECT",
            Self::Stomp => "STOMP",
            Self::Connected => "CONNECTED",
            Self::Send => "SEND",
            Self::Subscribe => "SUBSCRIBE",
            Self::Unsubscribe => "UNSUBSCRIBE",
            Self::Ack => "ACK",
            Self::Nack => "NACK",
            Self::Disconnect => "DISCONNECT",
            Self::Message => "MESSAGE",
            Self::Receipt => "RECEIPT",
            Self::Error => "ERROR",
        }
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        Some(match bytes {
            b"CONNECT" => Self::Connect,
            b"STOMP" => Self::Stomp,
            b"CONNECTED" => Self::Connected,
            b"SEND" => Self::Send,
            b"SUBSCRIBE" => Self::Subscribe,
            b"UNSUBSCRIBE" => Self::Unsubscribe,
            b"ACK" => Self::Ack,
            b"NACK" => Self::Nack,
            b"DISCONNECT" => Self::Disconnect,
            b"MESSAGE" => Self::Message,
            b"RECEIPT" => Self::Receipt,
            b"ERROR" => Self::Error,
            _ => return None,
        })
    }

    /// CONNECT/STOMP/CONNECTED headers are transmitted without escaping.
    const fn escapes_headers(self) -> bool {
        !matches!(self, Self::Connect | Self::Stomp | Self::Connected)
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One STOMP frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The command.
    pub command: Command,
    /// Headers in wire order (unescaped).
    pub headers: Vec<(String, String)>,
    /// The body (may be empty).
    pub body: Bytes,
}

impl Frame {
    /// A frame with no headers and no body.
    #[must_use]
    pub fn new(command: Command) -> Self {
        Self {
            command,
            headers: Vec::new(),
            body: Bytes::new(),
        }
    }

    /// Appends a header.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sets the body and the matching `content-length` header.
    #[must_use]
    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        let body = body.into();
        self.headers.retain(|(name, _)| name != "content-length");
        self.headers
            .push(("content-length".to_owned(), body.len().to_string()));
        self.body = body;
        self
    }

    /// The first value of header `name` (first occurrence wins, per the spec).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Serialises the frame, NUL terminator included.
    ///
    /// A body that contains NUL must carry `content-length` (use [`Frame::body`]).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let escape = self.command.escapes_headers();
        let mut out = Vec::with_capacity(64 + self.body.len());
        out.extend_from_slice(self.command.as_str().as_bytes());
        out.push(b'\n');
        for (name, value) in &self.headers {
            push_header_part(&mut out, name, escape);
            out.push(b':');
            push_header_part(&mut out, value, escape);
            out.push(b'\n');
        }
        out.push(b'\n');
        out.extend_from_slice(&self.body);
        out.push(0);
        out
    }
}

fn push_header_part(out: &mut Vec<u8>, text: &str, escape: bool) {
    if !escape {
        // CONNECT/CONNECTED cannot represent these octets at all; drop them rather than emit a
        // frame that would be parsed as something else.
        out.extend(text.bytes().filter(|b| !matches!(b, b'\n' | b'\r')));
        return;
    }
    for b in text.bytes() {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b':' => out.extend_from_slice(b"\\c"),
            other => out.push(other),
        }
    }
}

/// Escapes a header value into a `String` (for hand-assembled server frames).
pub(crate) fn escape_header(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len() + 8);
    push_header_part(&mut out, text, true);
    // Escaping only inserts ASCII into valid UTF-8, so this cannot fail.
    String::from_utf8(out).unwrap_or_default()
}

/// Decoder bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Maximum total encoded size of one frame.
    pub max_frame_bytes: usize,
    /// Maximum number of headers.
    pub max_headers: usize,
    /// Maximum length of the command line or of one header line.
    pub max_line_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_bytes: 64 * 1024,
            max_headers: 32,
            max_line_bytes: 4096,
        }
    }
}

/// Why a byte sequence is not a valid frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// The frame (or what has been seen of it) exceeds `max_frame_bytes`.
    #[error("frame exceeds the maximum size")]
    TooLarge,
    /// More headers than `max_headers`.
    #[error("too many headers")]
    TooManyHeaders,
    /// A command or header line exceeds `max_line_bytes`.
    #[error("header line too long")]
    LineTooLong,
    /// The command line is not a known STOMP command.
    #[error("unknown command")]
    UnknownCommand,
    /// A header line has no `:` separator or an empty name.
    #[error("malformed header")]
    MalformedHeader,
    /// An undefined `\x` escape sequence in a header.
    #[error("invalid header escape sequence")]
    InvalidEscape,
    /// Header bytes are not UTF-8.
    #[error("headers are not valid UTF-8")]
    InvalidUtf8,
    /// `content-length` is not a non-negative integer.
    #[error("invalid content-length")]
    InvalidContentLength,
    /// The octet after a `content-length` body is not NUL.
    #[error("frame is not NUL-terminated")]
    MissingTerminator,
}

/// The outcome of one decode step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    /// More bytes are needed (the input is a valid prefix of a frame within the limits).
    Incomplete,
    /// A heart-beat end-of-line was consumed.
    Heartbeat {
        /// Bytes consumed (1 or 2).
        consumed: usize,
    },
    /// A full frame was consumed.
    Frame {
        /// The frame.
        frame: Frame,
        /// Bytes consumed, NUL terminator included. Always `> 0` and `<= input.len()`.
        consumed: usize,
    },
}

/// Finds the next line in `buf[start..]`: returns `(line_without_eol, index_after_eol)`.
fn next_line(buf: &[u8], start: usize) -> Option<(&[u8], usize)> {
    let rest = buf.get(start..)?;
    let nl = rest.iter().position(|&b| b == b'\n')?;
    let mut line = &rest[..nl];
    if let [head @ .., b'\r'] = line {
        line = head;
    }
    Some((line, start + nl + 1))
}

fn unescape(raw: &[u8], enabled: bool) -> Result<String, FrameError> {
    let bytes = if enabled && raw.contains(&b'\\') {
        let mut out = Vec::with_capacity(raw.len());
        let mut iter = raw.iter().copied();
        while let Some(b) = iter.next() {
            if b != b'\\' {
                out.push(b);
                continue;
            }
            out.push(match iter.next() {
                Some(b'\\') => b'\\',
                Some(b'n') => b'\n',
                Some(b'r') => b'\r',
                Some(b'c') => b':',
                _ => return Err(FrameError::InvalidEscape),
            });
        }
        out
    } else {
        raw.to_vec()
    };
    String::from_utf8(bytes).map_err(|_| FrameError::InvalidUtf8)
}

/// Decodes at most one frame (or one heart-beat) from the start of `buf`.
///
/// # Errors
/// A [`FrameError`] when `buf` cannot be the start of a valid frame within `limits`. The
/// connection must be failed; there is no resynchronisation.
pub fn decode(buf: &[u8], limits: &Limits) -> Result<Decoded, FrameError> {
    match buf {
        [] => return Ok(Decoded::Incomplete),
        [b'\n', ..] => return Ok(Decoded::Heartbeat { consumed: 1 }),
        [b'\r', b'\n', ..] => return Ok(Decoded::Heartbeat { consumed: 2 }),
        _ => {}
    }

    // What to answer when the input ends before the frame does.
    let incomplete = |line_start: usize| {
        if buf.len() > limits.max_frame_bytes {
            Err(FrameError::TooLarge)
        } else if buf.len().saturating_sub(line_start) > limits.max_line_bytes {
            Err(FrameError::LineTooLong)
        } else {
            Ok(Decoded::Incomplete)
        }
    };

    let Some((command_line, mut cursor)) = next_line(buf, 0) else {
        return incomplete(0);
    };
    if command_line.len() > limits.max_line_bytes {
        return Err(FrameError::LineTooLong);
    }
    let command = Command::parse(command_line).ok_or(FrameError::UnknownCommand)?;
    let escaped = command.escapes_headers();

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length: Option<usize> = None;
    loop {
        if cursor > limits.max_frame_bytes {
            return Err(FrameError::TooLarge);
        }
        let Some((line, after)) = next_line(buf, cursor) else {
            return incomplete(cursor);
        };
        cursor = after;
        if line.is_empty() {
            break;
        }
        if line.len() > limits.max_line_bytes {
            return Err(FrameError::LineTooLong);
        }
        if headers.len() >= limits.max_headers {
            return Err(FrameError::TooManyHeaders);
        }
        let colon = line
            .iter()
            .position(|&b| b == b':')
            .ok_or(FrameError::MalformedHeader)?;
        if colon == 0 {
            return Err(FrameError::MalformedHeader);
        }
        let name = unescape(&line[..colon], escaped)?;
        let value = unescape(&line[colon + 1..], escaped)?;
        if name == "content-length" && content_length.is_none() {
            let parsed = value
                .parse::<usize>()
                .map_err(|_| FrameError::InvalidContentLength)?;
            if parsed > limits.max_frame_bytes {
                return Err(FrameError::TooLarge);
            }
            content_length = Some(parsed);
        }
        headers.push((name, value));
    }

    let body_start = cursor;
    let body_end = match content_length {
        Some(len) => {
            // `len` and `body_start` are both bounded by max_frame_bytes: no overflow.
            let end = body_start + len;
            if end > limits.max_frame_bytes {
                return Err(FrameError::TooLarge);
            }
            match buf.get(end) {
                None => return incomplete(buf.len()),
                Some(0) => end,
                Some(_) => return Err(FrameError::MissingTerminator),
            }
        }
        None => match buf[body_start..].iter().position(|&b| b == 0) {
            Some(offset) => body_start + offset,
            None => return incomplete(buf.len()),
        },
    };
    let consumed = body_end + 1;
    if consumed > limits.max_frame_bytes {
        return Err(FrameError::TooLarge);
    }
    Ok(Decoded::Frame {
        frame: Frame {
            command,
            headers,
            body: Bytes::copy_from_slice(&buf[body_start..body_end]),
        },
        consumed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits::default()
    }

    fn one(buf: &[u8]) -> Frame {
        match decode(buf, &limits()).expect("decodes") {
            Decoded::Frame { frame, consumed } => {
                assert_eq!(consumed, buf.len(), "whole input consumed");
                frame
            }
            other => panic!("expected a frame, got {other:?}"),
        }
    }

    #[test]
    fn decodes_a_stompjs_connect_frame() {
        let f = one(b"CONNECT\naccept-version:1.2,1.1,1.0\nheart-beat:10000,10000\n\n\0");
        assert_eq!(f.command, Command::Connect);
        assert_eq!(f.get("accept-version"), Some("1.2,1.1,1.0"));
        assert_eq!(f.get("heart-beat"), Some("10000,10000"));
        assert!(f.body.is_empty());
    }

    #[test]
    fn decodes_crlf_line_endings() {
        let f = one(b"SUBSCRIBE\r\nid:sub-0\r\ndestination:/topic/games/g/ticks\r\n\r\n\0");
        assert_eq!(f.command, Command::Subscribe);
        assert_eq!(f.get("id"), Some("sub-0"));
        assert_eq!(f.get("destination"), Some("/topic/games/g/ticks"));
    }

    #[test]
    fn body_without_content_length_runs_to_nul() {
        let f = one(b"SEND\ndestination:/app/x\n\n{\"a\":1}\0");
        assert_eq!(&f.body[..], b"{\"a\":1}");
    }

    #[test]
    fn content_length_allows_nul_in_body() {
        let f = one(b"SEND\ndestination:/app/x\ncontent-length:3\n\na\0b\0");
        assert_eq!(&f.body[..], b"a\0b");
    }

    #[test]
    fn content_length_must_be_followed_by_nul() {
        assert_eq!(
            decode(b"SEND\ncontent-length:1\n\nabc\0", &limits()),
            Err(FrameError::MissingTerminator)
        );
        for bad in ["-1", "abc", "1.5", "", "99999999999999999999999999"] {
            let raw = format!("SEND\ncontent-length:{bad}\n\n\0");
            assert_eq!(
                decode(raw.as_bytes(), &limits()),
                Err(FrameError::InvalidContentLength),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn header_escapes_round_trip() {
        let f = one(b"SEND\ndestination:/a\\cb\nk\\ney:v\\\\\\r\n\n\0");
        assert_eq!(f.get("destination"), Some("/a:b"));
        assert_eq!(f.get("k\ney"), Some("v\\\r"));
        assert_eq!(one(&f.encode()), f);
    }

    #[test]
    fn invalid_escape_is_rejected() {
        assert_eq!(
            decode(b"SEND\ndestination:/a\\tb\n\n\0", &limits()),
            Err(FrameError::InvalidEscape)
        );
        assert_eq!(
            decode(b"SEND\ndestination:trailing\\\n\n\0", &limits()),
            Err(FrameError::InvalidEscape)
        );
    }

    #[test]
    fn connect_headers_are_not_unescaped() {
        let f = one(b"CONNECT\nlogin:a\\cb\n\n\0");
        assert_eq!(f.get("login"), Some("a\\cb"));
        assert_eq!(f.encode(), b"CONNECT\nlogin:a\\cb\n\n\0");
    }

    #[test]
    fn header_value_may_contain_colons_and_first_occurrence_wins() {
        let f = one(b"SEND\ndestination:a:b:c\nfoo:1\nfoo:2\n\n\0");
        assert_eq!(f.get("destination"), Some("a:b:c"));
        assert_eq!(f.get("foo"), Some("1"));
        assert_eq!(f.headers.len(), 3);
    }

    #[test]
    fn heartbeats_and_multiple_frames_in_one_buffer() {
        let buf = b"\n\r\nDISCONNECT\nreceipt:r1\n\n\0\nACK\nid:1\n\n\0";
        let mut offset = 0;
        let mut seen = Vec::new();
        while offset < buf.len() {
            match decode(&buf[offset..], &limits()).unwrap() {
                Decoded::Heartbeat { consumed } => {
                    seen.push("hb".to_owned());
                    offset += consumed;
                }
                Decoded::Frame { frame, consumed } => {
                    seen.push(frame.command.to_string());
                    offset += consumed;
                }
                Decoded::Incomplete => panic!("unexpected incomplete"),
            }
        }
        assert_eq!(seen, ["hb", "hb", "DISCONNECT", "hb", "ACK"]);
    }

    #[test]
    fn every_strict_prefix_of_a_valid_frame_is_incomplete() {
        let full = b"SEND\ndestination:/app/x\ncontent-length:5\n\nhello\0";
        for cut in 0..full.len() {
            assert_eq!(
                decode(&full[..cut], &limits()),
                Ok(Decoded::Incomplete),
                "prefix of length {cut}"
            );
        }
        assert!(matches!(decode(full, &limits()), Ok(Decoded::Frame { .. })));
    }

    #[test]
    fn malformed_input_is_rejected() {
        assert_eq!(
            decode(b"BOGUS\n\n\0", &limits()),
            Err(FrameError::UnknownCommand)
        );
        assert_eq!(
            decode(b"connect\n\n\0", &limits()),
            Err(FrameError::UnknownCommand)
        );
        assert_eq!(
            decode(b"SEND\nno-colon\n\n\0", &limits()),
            Err(FrameError::MalformedHeader)
        );
        assert_eq!(
            decode(b"SEND\n:empty-name\n\n\0", &limits()),
            Err(FrameError::MalformedHeader)
        );
        assert_eq!(
            decode(b"SEND\nk:\xff\xfe\n\n\0", &limits()),
            Err(FrameError::InvalidUtf8)
        );
    }

    #[test]
    fn limits_are_enforced() {
        let small = Limits {
            max_frame_bytes: 64,
            max_headers: 2,
            max_line_bytes: 20,
        };
        assert_eq!(
            decode(b"SEND\na:1\nb:2\nc:3\n\n\0", &small),
            Err(FrameError::TooManyHeaders)
        );
        assert_eq!(
            decode(b"SEND\nk:0123456789abcdefXYZ\n\n\0", &small),
            Err(FrameError::LineTooLong)
        );
        // An unterminated line longer than the limit is rejected before its end arrives.
        assert_eq!(
            decode(b"SEND\nk:0123456789abcdefXYZ", &small),
            Err(FrameError::LineTooLong)
        );
        assert_eq!(decode(&[b'A'; 40], &small), Err(FrameError::LineTooLong));
        let mut big = b"SEND\n\n".to_vec();
        big.extend(std::iter::repeat_n(b'x', 100));
        assert_eq!(
            decode(&big, &small),
            Err(FrameError::TooLarge),
            "unterminated body"
        );
        big.push(0);
        assert_eq!(
            decode(&big, &small),
            Err(FrameError::TooLarge),
            "terminated body"
        );
        assert_eq!(
            decode(b"SEND\ncontent-length:65\n\n", &small),
            Err(FrameError::TooLarge),
            "declared length alone is enough to refuse"
        );
        assert_eq!(
            decode(b"SEND\ncontent-length:60\n\n", &small),
            Err(FrameError::TooLarge),
            "headers + declared body exceed the limit"
        );
    }

    #[test]
    fn encode_builder_sets_content_length() {
        let f = Frame::new(Command::Message)
            .header("destination", "/topic/x")
            .body("héllo");
        assert_eq!(f.get("content-length"), Some("6"));
        assert_eq!(
            f.encode(),
            "MESSAGE\ndestination:/topic/x\ncontent-length:6\n\nhéllo\0".as_bytes()
        );
        assert_eq!(one(&f.encode()), f);
    }

    #[test]
    fn connected_frame_cannot_be_split_by_injected_newlines() {
        let f = Frame::new(Command::Connected).header("user-name", "a\nversion:9");
        let decoded = one(&f.encode());
        assert_eq!(decoded.headers.len(), 1);
    }

    /// Tiny deterministic PRNG (xorshift64*), so the fuzz-style tests need no dependency and
    /// are reproducible.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Drains `buf` through the decoder the way the session does, checking the decoder's
    /// structural guarantees on every step.
    fn drain(buf: &[u8], limits: &Limits) {
        let mut offset = 0;
        while offset < buf.len() {
            match decode(&buf[offset..], limits) {
                Ok(Decoded::Heartbeat { consumed }) => {
                    assert!((1..=2).contains(&consumed));
                    offset += consumed;
                }
                Ok(Decoded::Frame { frame, consumed }) => {
                    assert!(consumed > 0 && offset + consumed <= buf.len());
                    assert!(consumed <= limits.max_frame_bytes);
                    assert!(frame.headers.len() <= limits.max_headers);
                    assert!(frame.body.len() <= consumed);
                    offset += consumed;
                }
                Ok(Decoded::Incomplete) | Err(_) => break,
            }
        }
        assert!(offset <= buf.len());
    }

    #[test]
    fn fuzz_random_bytes_never_panic() {
        let limits = Limits {
            max_frame_bytes: 512,
            max_headers: 8,
            max_line_bytes: 64,
        };
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        // Bias towards the bytes that matter to the grammar.
        let alphabet: &[u8] = b"\n\r\0:\\cnrSENDCOTUBIAKMG-0123456789content-length ";
        for _ in 0..20_000 {
            let len = rng.below(700);
            let buf: Vec<u8> = (0..len)
                .map(|_| {
                    if rng.below(4) == 0 {
                        (rng.next() & 0xff) as u8
                    } else {
                        alphabet[rng.below(alphabet.len())]
                    }
                })
                .collect();
            drain(&buf, &limits);
        }
    }

    #[test]
    fn fuzz_mutated_valid_frames_never_panic() {
        let limits = limits();
        let seeds: [&[u8]; 4] = [
            b"CONNECT\naccept-version:1.2\nheart-beat:10000,10000\n\n\0",
            b"SUBSCRIBE\nid:sub-0\ndestination:/user/queue/faction/f\\c1/view\nreceipt:r-1\n\n\0",
            b"SEND\ndestination:/app/games/g/spectate\ncontent-length:9\n\n{\"a\":\0 1}\0",
            b"\nUNSUBSCRIBE\r\nid:sub-0\r\n\r\n\0\nDISCONNECT\n\n\0",
        ];
        let mut rng = Rng(0xDEAD_BEEF_CAFE_F00D);
        for round in 0..20_000 {
            let mut buf = seeds[round % seeds.len()].to_vec();
            for _ in 0..=rng.below(4) {
                match rng.below(4) {
                    0 if !buf.is_empty() => {
                        let i = rng.below(buf.len());
                        buf[i] = (rng.next() & 0xff) as u8;
                    }
                    1 if !buf.is_empty() => {
                        let i = rng.below(buf.len());
                        buf.remove(i);
                    }
                    2 => {
                        let i = rng.below(buf.len() + 1);
                        buf.insert(i, b"\n\0:\\\r9"[rng.below(6)]);
                    }
                    _ => {
                        let cut = rng.below(buf.len() + 1);
                        buf.truncate(cut);
                    }
                }
            }
            drain(&buf, &limits);
        }
    }

    #[test]
    fn fuzz_encode_decode_round_trip() {
        let mut rng = Rng(42);
        let commands = [
            Command::Send,
            Command::Subscribe,
            Command::Message,
            Command::Error,
            Command::Receipt,
        ];
        let chars: Vec<char> = "ab:\\\n\rc/é☃ ".chars().collect();
        for _ in 0..2_000 {
            let text = |rng: &mut Rng, min: usize| -> String {
                (0..min + rng.below(8))
                    .map(|_| chars[rng.below(chars.len())])
                    .collect()
            };
            let mut frame = Frame::new(commands[rng.below(commands.len())]);
            for _ in 0..rng.below(5) {
                let name = format!("h{}", text(&mut rng, 0));
                // `content-length` is owned by `body()`.
                frame = frame.header(name, text(&mut rng, 0));
            }
            let body: Vec<u8> = (0..rng.below(40))
                .map(|_| (rng.next() & 0xff) as u8)
                .collect();
            frame = frame.body(body);
            assert_eq!(one(&frame.encode()), frame);
        }
    }
}
