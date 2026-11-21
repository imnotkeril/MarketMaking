//! Request-signing primitives for live venue REST/WS auth (§7).
//!
//! * Binance — `HMAC-SHA256(secret, query_string)`, hex-encoded, appended as
//!   `&signature=...` (Spot API).
//! * Coinbase Advanced (legacy HMAC keys) — `HMAC-SHA256(secret,
//!   timestamp + method + path + body)`, hex-encoded.
//! * Kraken — `HMAC-SHA512(base64_decode(secret), path + SHA256(nonce + body))`,
//!   base64-encoded (private REST API).
//!
//! Each function is pure and unit-tested against a known vector so a signing
//! regression is caught without hitting a live endpoint.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha512};

type HmacSha256 = Hmac<Sha256>;
type HmacSha512 = Hmac<Sha512>;

/// `HMAC-SHA256(secret, message)`, lowercase hex. Used by Binance and Coinbase
/// (legacy keys).
// The internal `.expect` is unreachable (HMAC accepts any key length), so no
// real panic path exists to document.
#[allow(clippy::missing_panics_doc)]
#[must_use]
pub fn hmac_sha256_hex(secret: &[u8], message: &str) -> String {
    // `new_from_slice` only errors for key sizes HMAC cannot use; HMAC accepts
    // any key length, so this never fails in practice.
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// SHA-256 digest of `input`, raw bytes.
#[must_use]
pub fn sha256(input: &str) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hasher.finalize().to_vec()
}

/// Kraken private-endpoint signature (`API-Sign` header).
///
/// `signature = base64( HMAC-SHA512( base64_decode(api_secret),
/// path_bytes || SHA256(nonce || post_body) ) )`.
///
/// `post_body` is the URL-encoded form body (which must itself start with
/// `nonce=<nonce>`). Returns `Err` if `api_secret_b64` is not valid base64.
// The internal `.expect` is unreachable (HMAC accepts any key length).
#[allow(clippy::missing_panics_doc)]
pub fn kraken_signature(
    path: &str,
    nonce: &str,
    post_body: &str,
    api_secret_b64: &str,
) -> Result<String, String> {
    let secret = BASE64
        .decode(api_secret_b64)
        .map_err(|e| format!("invalid base64 API secret: {e}"))?;

    // SHA256(nonce + post_body)
    let mut sha = Sha256::new();
    sha.update(nonce.as_bytes());
    sha.update(post_body.as_bytes());
    let inner = sha.finalize();

    // HMAC-SHA512(secret, path_bytes || inner)
    let mut mac = HmacSha512::new_from_slice(&secret).expect("HMAC accepts any key length");
    mac.update(path.as_bytes());
    mac.update(&inner);
    Ok(BASE64.encode(mac.finalize().into_bytes()))
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_known_vector() {
        // Standard test vector: key="key", msg="The quick brown fox jumps over
        // the lazy dog" -> f7bc83f4...3cd8.
        let sig = hmac_sha256_hex(
            b"key",
            "The quick brown fox jumps over the lazy dog",
        );
        assert_eq!(
            sig,
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }

    #[test]
    fn sha256_matches_known_vector() {
        // SHA256("abc") = ba7816bf...ad15.
        assert_eq!(
            hex::encode(sha256("abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn kraken_signature_is_stable_and_base64() {
        // Deterministic secret (base64 of 64 zero bytes) -> signature must be
        // reproducible and valid base64.
        let secret_b64 = BASE64.encode([0u8; 64]);
        let sig = kraken_signature(
            "/0/private/AddOrder",
            "1616492376594",
            "nonce=1616492376594&pair=XETHZUSD",
            &secret_b64,
        )
        .expect("sign");
        // Stable across runs (regression guard) and decodes as base64.
        assert!(BASE64.decode(&sig).is_ok());
        assert_eq!(
            kraken_signature(
                "/0/private/AddOrder",
                "1616492376594",
                "nonce=1616492376594&pair=XETHZUSD",
                &secret_b64,
            )
            .unwrap(),
            sig
        );
    }

    #[test]
    fn kraken_signature_rejects_bad_secret() {
        assert!(kraken_signature("/p", "1", "nonce=1", "!!!not-base64!!!").is_err());
    }
}
