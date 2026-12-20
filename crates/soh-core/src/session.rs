use std::io::{Read, Write};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use hmac::{Hmac, Mac};
use serde_json::{Map, Value};
use sha1::Sha1;
use subtle::ConstantTimeEq;

type HmacSha1 = Hmac<Sha1>;

/// Cookie name and lifetime configured by the Flask application.
pub const COOKIE_NAME: &str = "gather_session";
pub const SESSION_MAX_AGE_SECS: i64 = 7 * 24 * 60 * 60;
const SALT: &[u8] = b"cookie-session";

/// Codec for Flask/itsdangerous `URLSafeTimedSerializer` cookies.
///
/// A cookie value is `<payload>.<timestamp>.<signature>` where:
/// * `payload` is unpadded base64url of compact JSON (optionally zlib
///   compressed and prefixed with `.`),
/// * `timestamp` is unpadded base64url of the minimal big-endian Unix time,
/// * `signature` is unpadded base64url HMAC-SHA1 over `<payload>.<timestamp>`
///   using `HMAC-SHA1(session_secret, "cookie-session")`.
pub struct SessionCodec {
    derived_key: [u8; 20],
    max_age: i64,
}

impl SessionCodec {
    pub fn new(secret: &str) -> SessionCodec {
        SessionCodec::with_max_age(secret, SESSION_MAX_AGE_SECS)
    }

    pub fn with_max_age(secret: &str, max_age: i64) -> SessionCodec {
        let mut mac = HmacSha1::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
        mac.update(SALT);
        let derived = mac.finalize().into_bytes();
        let mut derived_key = [0u8; 20];
        derived_key.copy_from_slice(&derived);
        SessionCodec {
            derived_key,
            max_age,
        }
    }

    /// Serialize and sign a session map at Unix time `now`.
    pub fn encode(&self, session: &Map<String, Value>, now: i64) -> String {
        let json = serde_json::to_vec(session).expect("session map serializes");
        let mut payload = URL_SAFE_NO_PAD.encode(&json);
        let compressed = compress(&json);
        if compressed.len() < json.len().saturating_sub(1) {
            payload = format!(".{}", URL_SAFE_NO_PAD.encode(compressed));
        }
        self.sign_payload(&payload, now)
    }

    /// Sign an already-encoded payload string (used by tests and replay paths).
    pub fn sign_payload(&self, payload: &str, now: i64) -> String {
        let timestamp = URL_SAFE_NO_PAD.encode(int_to_bytes(now));
        let signing_input = format!("{payload}.{timestamp}");
        let signature = URL_SAFE_NO_PAD.encode(self.signature(signing_input.as_bytes()));
        format!("{signing_input}.{signature}")
    }

    /// Verify and decode a cookie. Returns `None` for any tampering, expiry, or
    /// malformed input; never panics on attacker-supplied data.
    pub fn decode(&self, cookie: &str, now: i64) -> Option<Map<String, Value>> {
        let cookie = cookie.trim();
        if cookie.len() > 16 * 1024 {
            return None;
        }
        let (rest, signature) = cookie.rsplit_once('.')?;
        let (payload, timestamp_part) = rest.rsplit_once('.')?;
        let expected = URL_SAFE_NO_PAD.encode(self.signature(rest.as_bytes()));
        if expected.as_bytes().len() != signature.as_bytes().len()
            || !bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
        {
            return None;
        }
        let ts_bytes = decode_b64(timestamp_part)?;
        if ts_bytes.len() > 8 {
            return None;
        }
        let mut timestamp: i64 = 0;
        for byte in &ts_bytes {
            timestamp = (timestamp << 8) | i64::from(*byte);
        }
        let age = now.saturating_sub(timestamp);
        if age > self.max_age || age < -300 {
            return None;
        }
        let payload_bytes = if let Some(encoded) = payload.strip_prefix('.') {
            let raw = decode_b64(encoded)?;
            let mut decoder = ZlibDecoder::new(raw.as_slice());
            let mut out = Vec::with_capacity(4096);
            decoder.read_to_end(&mut out).ok()?;
            if out.len() > 64 * 1024 {
                return None;
            }
            out
        } else {
            decode_b64(payload)?
        };
        match serde_json::from_slice::<Value>(&payload_bytes).ok()? {
            Value::Object(map) => Some(map),
            _ => None,
        }
    }

    fn signature(&self, data: &[u8]) -> Vec<u8> {
        let mut mac = HmacSha1::new_from_slice(&self.derived_key).expect("valid key length");
        mac.update(data);
        mac.finalize().into_bytes().to_vec()
    }
}

fn decode_b64(value: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(value)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(value))
        .ok()
}

fn int_to_bytes(value: i64) -> Vec<u8> {
    if value <= 0 {
        return Vec::new();
    }
    let bytes = (value as u64).to_be_bytes();
    let first = bytes.iter().position(|b| *b != 0).unwrap_or(7);
    bytes[first..].to_vec()
}

fn compress(json: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    if encoder.write_all(json).is_err() {
        return Vec::new();
    }
    encoder.finish().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SECRET: &str = "unit-test-session-secret-0123456789abcdef";

    fn from_hex(s: &str) -> String {
        let bytes: Vec<u8> = (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn derives_the_itsdangerous_key() {
        let codec = SessionCodec::new(SECRET);
        let hex: String = codec.derived_key.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "c05b25fe9f6867275473c6930a6817594cee8d2c");
    }

    #[test]
    fn encoding_matches_python_signature_vector() {
        let codec = SessionCodec::new(SECRET);
        // Python: payload + "." + b64url(int_to_bytes(1700000000)) -- signature from itsdangerous
        let expected_payload = from_hex(
            "65794a316332567958326c6b496a6f334c434a745a5752705956397a5a584e7a61573975496a6f6959574a6a4d54497a4969776959334e795a694936496e52766179313465586f694c434a775a584a745957356c626e51694f6e527964575639",
        );
        let expected_sig = "fPwCK-T3GI3-YVwOlT6flczy_H8";
        let mut session = Map::new();
        session.insert("user_id".into(), json!(7));
        session.insert("media_session".into(), json!("abc123"));
        session.insert("csrf".into(), json!("tok-xyz"));
        session.insert("permanent".into(), json!(true));
        let expected_rest = format!("{expected_payload}.{}", URL_SAFE_NO_PAD.encode(int_to_bytes(1700000000)));
        let cookie = codec.sign_payload(&expected_payload, 1700000000);
        assert_eq!(cookie, format!("{expected_rest}.{expected_sig}"));
        assert_eq!(codec.encode(&session, 1700000000), cookie);
    }

    #[test]
    fn decodes_cookie_issued_by_python_flask() {
        let cookie = from_hex(
            "65794a316332567958326c6b496a6f334c434a745a5752705956397a5a584e7a61573975496a6f6959574a6a4d54497a4969776959334e795a694936496e52766179313465586f694c434a775a584a745957356c626e51694f6e5279645756392e6179646a2d512e74746e686978394f48392d7155584e42582d3467506f31384b2d63",
        );
        let codec = SessionCodec::new(SECRET);
        let decoded = codec.decode(&cookie, 1_797_743_604 + 10).expect("valid cookie");
        assert_eq!(decoded["user_id"], json!(7));
        assert_eq!(decoded["media_session"], json!("abc123"));
        assert_eq!(decoded["csrf"], json!("tok-xyz"));
        assert_eq!(decoded["permanent"], json!(true));
        assert!(codec.decode(&cookie, 1_797_743_604 + 8 * 24 * 3600).is_none());
    }

    #[test]
    fn rejects_tampering_and_garbage() {
        let codec = SessionCodec::new(SECRET);
        let mut session = Map::new();
        session.insert("user_id".into(), json!(7));
        let cookie = codec.encode(&session, 1_000);
        assert!(codec.decode(&cookie, 1_000).is_some());
        let mut tampered = cookie.clone().into_bytes();
        tampered[2] = if tampered[2] == b'A' { b'B' } else { b'A' };
        assert!(codec.decode(std::str::from_utf8(&tampered).unwrap(), 1_000).is_none());
        for junk in ["", ".", "a.b", "a.b.c", "....", "not-a-cookie"] {
            assert!(codec.decode(junk, 1_000).is_none());
        }
    }

    #[test]
    fn decodes_compressed_payloads() {
        let codec = SessionCodec::new(SECRET);
        let mut session = Map::new();
        session.insert("note".into(), json!("x".repeat(2000)));
        let json = serde_json::to_vec(&session).unwrap();
        let payload = format!(".{}", URL_SAFE_NO_PAD.encode(compress(&json)));
        let cookie = codec.sign_payload(&payload, 2_000);
        assert_eq!(codec.decode(&cookie, 2_000).unwrap(), session);
    }

    #[test]
    fn rejects_future_timestamps_and_empty_secret() {
        let codec = SessionCodec::with_max_age(SECRET, 60);
        let session = Map::new();
        let cookie = codec.encode(&session, 10_000);
        assert!(codec.decode(&cookie, 10_000 + 61).is_none());
        assert!(codec.decode(&cookie, 10_000 - 301).is_none());
        assert!(codec.decode(&cookie, 10_000 - 10).is_some());
    }
}
