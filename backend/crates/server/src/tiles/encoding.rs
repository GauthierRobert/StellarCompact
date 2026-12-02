//! Content codings for the pre-compressed tile bodies: negotiation and the compressors.

use std::io::{self, Write};

use http::{HeaderMap, HeaderValue, header};

/// gzip level: the usual size/CPU balance.
const GZIP_LEVEL: u32 = 6;
/// Brotli quality. Bodies are compressed once and then served for a year, but the first
/// request for a cold tile pays for it, so stay below the very slow 10–11 range.
const BROTLI_QUALITY: u32 = 5;
/// Brotli window (log2 bytes); tiles are far smaller than 4 MiB.
const BROTLI_LGWIN: u32 = 22;

/// A content coding the tile endpoint can answer with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// No coding.
    Identity,
    /// `gzip`
    Gzip,
    /// `br`
    Brotli,
}

impl Encoding {
    /// Every coding, in server preference order.
    pub const ALL: [Self; 3] = [Self::Brotli, Self::Gzip, Self::Identity];

    /// The `Content-Encoding` value (`None` for identity: the header is omitted).
    #[must_use]
    pub const fn header_value(self) -> Option<HeaderValue> {
        match self {
            Self::Identity => None,
            Self::Gzip => Some(HeaderValue::from_static("gzip")),
            Self::Brotli => Some(HeaderValue::from_static("br")),
        }
    }

    /// Bounded metrics label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Gzip => "gzip",
            Self::Brotli => "br",
        }
    }

    /// What this coding appends to the resource's entity tag.
    pub(crate) const fn etag_suffix(self) -> &'static str {
        match self {
            Self::Identity => "",
            Self::Gzip => "-gzip",
            Self::Brotli => "-br",
        }
    }

    /// Picks the coding for a request from its `Accept-Encoding` (RFC 9110 §12.5.3): the
    /// acceptable one of `br`/`gzip` with the highest q-value (ties go to `br`), otherwise
    /// identity. A `*` entry stands in for a coding that is not listed.
    #[must_use]
    pub fn negotiate(headers: &HeaderMap) -> Self {
        let (mut brotli, mut gzip, mut wildcard) = (None, None, None);
        for entry in headers
            .get_all(header::ACCEPT_ENCODING)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|line| line.split(','))
        {
            let mut parts = entry.split(';');
            let coding = parts.next().unwrap_or_default().trim();
            let q = parts
                .find_map(|param| {
                    let (name, value) = param.split_once('=')?;
                    name.trim().eq_ignore_ascii_case("q").then_some(value)
                })
                .map_or(Some(1.0), |value| value.trim().parse::<f32>().ok())
                .filter(|q| (0.0..=1.0).contains(q))
                .unwrap_or(0.0);
            if coding.eq_ignore_ascii_case("br") {
                brotli = Some(q);
            } else if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
                gzip = Some(q);
            } else if coding == "*" {
                wildcard = Some(q);
            }
        }
        let brotli = brotli.or(wildcard).unwrap_or(0.0);
        let gzip = gzip.or(wildcard).unwrap_or(0.0);
        if brotli > 0.0 && brotli >= gzip {
            Self::Brotli
        } else if gzip > 0.0 {
            Self::Gzip
        } else {
            Self::Identity
        }
    }
}

/// gzip-compresses `bytes`. Deterministic: no timestamp or file name goes in the header.
pub(crate) fn gzip(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(
        Vec::with_capacity(bytes.len() / 3 + 32),
        flate2::Compression::new(GZIP_LEVEL),
    );
    encoder.write_all(bytes)?;
    encoder.finish()
}

/// Brotli-compresses `bytes` (deterministic).
pub(crate) fn brotli(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = brotli::CompressorWriter::new(
        Vec::with_capacity(bytes.len() / 3 + 32),
        4096,
        BROTLI_QUALITY,
        BROTLI_LGWIN,
    );
    encoder.write_all(bytes)?;
    encoder.flush()?;
    Ok(encoder.into_inner())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn negotiate(lines: &[&str]) -> Encoding {
        let mut headers = HeaderMap::new();
        for line in lines {
            headers.append(
                header::ACCEPT_ENCODING,
                HeaderValue::from_str(line).expect("header value"),
            );
        }
        Encoding::negotiate(&headers)
    }

    #[test]
    fn negotiation() {
        assert_eq!(negotiate(&[]), Encoding::Identity);
        assert_eq!(negotiate(&[""]), Encoding::Identity);
        assert_eq!(negotiate(&["identity"]), Encoding::Identity);
        assert_eq!(negotiate(&["deflate, zstd"]), Encoding::Identity);
        assert_eq!(negotiate(&["gzip"]), Encoding::Gzip);
        assert_eq!(negotiate(&["GZIP"]), Encoding::Gzip);
        assert_eq!(negotiate(&["br"]), Encoding::Brotli);
        assert_eq!(negotiate(&["gzip, deflate, br, zstd"]), Encoding::Brotli);
        assert_eq!(negotiate(&["gzip", "br"]), Encoding::Brotli);
        assert_eq!(negotiate(&["br;q=0.5, gzip;q=0.9"]), Encoding::Gzip);
        assert_eq!(negotiate(&["br ; Q=0.9 , gzip;q=0.5"]), Encoding::Brotli);
        assert_eq!(negotiate(&["br;q=0, gzip"]), Encoding::Gzip);
        assert_eq!(negotiate(&["br;q=0, gzip;q=0"]), Encoding::Identity);
        assert_eq!(negotiate(&["*"]), Encoding::Brotli);
        assert_eq!(negotiate(&["*;q=0"]), Encoding::Identity);
        assert_eq!(negotiate(&["br;q=0, *"]), Encoding::Gzip);
        assert_eq!(negotiate(&["gzip;q=0, *;q=0.3"]), Encoding::Brotli);
        // Unparseable or out-of-range weights are treated as "not acceptable".
        assert_eq!(negotiate(&["br;q=abc, gzip;q=7"]), Encoding::Identity);
    }

    #[test]
    fn compressors_round_trip_and_are_deterministic() {
        let body = br#"{"kind":"starlist","stars":[{"localId":"1"},{"localId":"2"}]}"#.repeat(40);

        let zipped = gzip(&body).expect("gzip");
        assert_eq!(zipped, gzip(&body).expect("gzip"));
        assert!(zipped.len() < body.len());
        let mut unzipped = Vec::new();
        flate2::read::GzDecoder::new(zipped.as_slice())
            .read_to_end(&mut unzipped)
            .expect("gunzip");
        assert_eq!(unzipped, body);

        let compressed = brotli(&body).expect("brotli");
        assert_eq!(compressed, brotli(&body).expect("brotli"));
        assert!(compressed.len() < body.len());
        let mut decompressed = Vec::new();
        brotli::Decompressor::new(compressed.as_slice(), 4096)
            .read_to_end(&mut decompressed)
            .expect("brotli decode");
        assert_eq!(decompressed, body);
    }
}
