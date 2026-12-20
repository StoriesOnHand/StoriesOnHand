use hmac::Mac;
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use scrypt::{Params as ScryptParams, scrypt};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::error::{Error, Result};

type HmacSha256 = hmac::Hmac<Sha256>;

/// Verify a password against a Werkzeug hash string
/// (`scrypt:N:r:p$salt$hex` or `pbkdf2:sha256:iterations$salt$hex`).
///
/// Constant-time comparison; malformed hashes verify false rather than error.
pub fn verify_password(stored: &str, password: &str) -> bool {
    let mut parts = stored.splitn(3, '$');
    let (Some(method), Some(salt), Some(expected_hex)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if expected_hex.is_empty() || expected_hex.len() % 2 != 0 {
        return false;
    }
    let Some(expected) = decode_hex(expected_hex) else {
        return false;
    };
    let derived = match hash_with(method, salt, password, expected.len()) {
        Some(bytes) => bytes,
        None => return false,
    };
    expected.len() == derived.len() && bool::from(expected.ct_eq(&derived))
}

/// Generate a Werkzeug-compatible `scrypt:32768:8:1$salt$hex` hash.
pub fn hash_password(password: &str) -> Result<String> {
    let mut salt_bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut salt_bytes);
    let salt: String = salt_bytes
        .iter()
        .map(|b| {
            const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
            ALPHABET[(*b as usize) % ALPHABET.len()] as char
        })
        .collect();
    let method = "scrypt:32768:8:1";
    let derived = hash_with(method, &salt, password, 64)
        .ok_or_else(|| Error::Crypto("scrypt derivation failed".into()))?;
    Ok(format!("{method}${salt}${}", encode_hex(&derived)))
}

fn hash_with(method: &str, salt: &str, password: &str, dklen: usize) -> Option<Vec<u8>> {
    let mut pieces = method.split(':');
    let kind = pieces.next()?;
    match kind {
        "scrypt" => {
            let args: Vec<&str> = pieces.collect();
            let (n, r, p) = if args.is_empty() {
                (32768u64, 8u32, 1u32)
            } else if args.len() == 3 {
                (
                    args[0].parse().ok()?,
                    args[1].parse().ok()?,
                    args[2].parse().ok()?,
                )
            } else {
                return None;
            };
            let log_n = n.checked_ilog2()?;
            if (1u64 << log_n) != n || log_n == 0 || log_n > 20 {
                return None;
            }
            let params = ScryptParams::new(log_n as u8, r, p, dklen).ok()?;
            let mut out = vec![0u8; dklen];
            scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut out).ok()?;
            Some(out)
        }
        "pbkdf2" => {
            let hash_name = pieces.next().unwrap_or("sha256");
            if hash_name != "sha256" {
                return None;
            }
            let iterations: u32 = match pieces.next() {
                Some(value) => value.parse().ok()?,
                None => 1_000_000,
            };
            if iterations == 0 || iterations > 10_000_000 {
                return None;
            }
            let mut out = vec![0u8; dklen];
            pbkdf2_hmac::<Sha256>(password.as_bytes(), salt.as_bytes(), iterations, &mut out);
            Some(out)
        }
        _ => None,
    }
}

/// Generate a random URL-safe CSRF token (32 bytes of entropy, hex encoded).
pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    encode_hex(&bytes)
}

/// Constant-time string equality for tokens and secrets.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// HMAC-SHA256 hex digest helper used for signed internal links.
pub fn hmac_sha256_hex(key: &str, data: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC accepts any key length");
    mac.update(data);
    encode_hex(&mac.finalize().into_bytes())
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if value.len() % 2 != 0 {
        return None;
    }
    (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "correct horse battery staple";

    #[test]
    fn verifies_werkzeug_scrypt_hash() {
        let hash = "scrypt:32768:8:1$7Pk1xTkGifAQEQbX$a638c69128081a790e0dd1a53a627d995ac6111f2868a2d4a25efad6a6d9c41b62213c5fd929a35b1ac4907d87ffc58a05fe2049409c27bf9541a400c83c1bee";
        assert!(verify_password(hash, PASSWORD));
        assert!(!verify_password(hash, "wrong password"));
    }

    #[test]
    fn verifies_werkzeug_scrypt_nondefault_params() {
        let hash = "scrypt:16384:8:1$AIBBrpVqA0WhoC78$a4a7d7386905475a138a22cabf48feb233a2623b549e105672fae9a7020d8c065dd4ceeb83d36fae7228a79369dde1850dd260093fb4da2b7fee4bee168387f7";
        assert!(verify_password(hash, PASSWORD));
        assert!(!verify_password(hash, "Correct horse battery staple"));
    }

    #[test]
    fn verifies_werkzeug_pbkdf2_hash() {
        let hash = "pbkdf2:sha256:600000$oGssiZtBlE98w1Ib$28d410d1e5623db01b2a33065098f1e55bdc2e5399f880e99209b54bc5d1ef1d";
        assert!(verify_password(hash, PASSWORD));
        assert!(!verify_password(hash, "wrong password"));
        // Werkzeug's implicit PBKDF2 iteration count is 1_000_000, so a hash
        // made with 600_000 iterations must not verify without the parameter.
        assert!(!verify_password("pbkdf2:sha256$oGssiZtBlE98w1Ib$28d410d1e5623db01b2a33065098f1e55bdc2e5399f880e99209b54bc5d1ef1d", PASSWORD));
        assert!(!verify_password("pbkdf2:sha512:600000$oGssiZtBlE98w1Ib$28d410d1e5623db01b2a33065098f1e55bdc2e5399f880e99209b54bc5d1ef1d", PASSWORD));
    }

    #[test]
    fn malformed_hashes_never_verify() {
        for bad in ["", "plain", "scrypt:1:2$salt$zz", "scrypt:32768:8:1$salt$", "md5$x$y"] {
            assert!(!verify_password(bad, PASSWORD), "{bad}");
        }
    }

    #[test]
    fn hashes_round_trip_and_have_expected_shape() {
        let hash = hash_password(PASSWORD).unwrap();
        let mut parts = hash.split('$');
        assert_eq!(parts.next(), Some("scrypt:32768:8:1"));
        assert_eq!(parts.next().unwrap().len(), 16);
        assert_eq!(parts.next().unwrap().len(), 128);
        assert!(verify_password(&hash, PASSWORD));
        assert!(!verify_password(&hash, "other"));
    }

    #[test]
    fn tokens_are_unique_hex() {
        let a = random_token();
        let b = random_token();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
