use std::io::{Read, Write};

use base64::Engine;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

use super::BuildSpecError;

/// Encode a PoB2 XML string into a desktop-compatible PoB2 share code:
/// XML -> zlib deflate -> base64url (`+` -> `-`, `/` -> `_`, with `=` padding),
/// matching `vendor/PathOfBuilding-PoE2/src/Classes/ImportTab.lua:136`.
pub fn encode_share_code(xml: &str) -> Result<String, BuildSpecError> {
    let mut encoder = ZlibEncoder::new(
        Vec::with_capacity(xml.len() / 3 + 64),
        Compression::default(),
    );
    encoder
        .write_all(xml.as_bytes())
        .map_err(|e| BuildSpecError::ShareCodeEncode(format!("zlib deflate failed: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| BuildSpecError::ShareCodeEncode(format!("zlib finish failed: {e}")))?;
    Ok(URL_SAFE.encode(compressed))
}

/// Decode a PoB2 share code back into the exact XML string.
/// Accepts URL-safe (`-`/`_`) or standard (`+`/`/`) base64, padded or unpadded,
/// with optional surrounding/embedded whitespace.
pub fn decode_share_code(code: &str) -> Result<String, BuildSpecError> {
    let mut owned = String::new();
    let normalized: &str = if code
        .bytes()
        .all(|b| !b.is_ascii_whitespace() && b != b'+' && b != b'/')
    {
        code
    } else {
        owned.reserve(code.len());
        for ch in code.chars() {
            if !ch.is_ascii_whitespace() {
                owned.push(match ch {
                    '+' => '-',
                    '/' => '_',
                    other => other,
                });
            }
        }
        owned.as_str()
    };

    if normalized.is_empty() {
        return Err(BuildSpecError::ShareCodeDecode(
            "share code is empty".to_string(),
        ));
    }

    let unpadded = normalized.trim_end_matches('=');
    let pad_len = normalized.len() - unpadded.len();
    if pad_len > 2 || unpadded.contains('=') || (pad_len > 0 && !normalized.len().is_multiple_of(4))
    {
        return Err(BuildSpecError::ShareCodeDecode(
            "invalid base64 padding in share code".to_string(),
        ));
    }

    let compressed = URL_SAFE_NO_PAD
        .decode(unpadded)
        .map_err(|e| BuildSpecError::ShareCodeDecode(format!("base64 decode failed: {e}")))?;

    let mut decoder = ZlibDecoder::new(compressed.as_slice());
    let mut xml_bytes = Vec::with_capacity(compressed.len().saturating_mul(4).max(256));
    decoder
        .read_to_end(&mut xml_bytes)
        .map_err(|e| BuildSpecError::ShareCodeDecode(format!("zlib inflate failed: {e}")))?;

    String::from_utf8(xml_bytes).map_err(|e| {
        BuildSpecError::ShareCodeDecode(format!("decoded XML is not valid UTF-8: {e}"))
    })
}
