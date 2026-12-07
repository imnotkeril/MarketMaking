//! Dashboard auth (SPEC §3, ADR-008): single user, argon2 password hash
//! from `AUTH_PASSWORD_HASH`, HS256 JWT with 1h expiry (S-04). The
//! dashboard is read-only (S-05) except the PIN-gated control endpoints.

use argon2::password_hash::PasswordHash;
use argon2::{Argon2, PasswordVerifier};
use chrono::{Duration, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// JWT subject for the single dashboard user.
const JWT_SUBJECT: &str = "dashboard";

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("invalid or expired token")]
    InvalidToken,
    #[error("auth misconfigured: {0}")]
    Misconfigured(String),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub exp: i64,
    pub iat: i64,
}

/// Verifies `password` against the configured argon2 PHC-string hash.
///
/// # Errors
/// [`AuthError::Misconfigured`] when the stored hash is not a valid PHC
/// string; [`AuthError::InvalidCredentials`] when the password is wrong.
pub fn verify_password(password: &str, password_hash: &str) -> Result<(), AuthError> {
    let parsed = PasswordHash::new(password_hash)
        .map_err(|e| AuthError::Misconfigured(format!("AUTH_PASSWORD_HASH invalid: {e}")))?;
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .map_err(|_| AuthError::InvalidCredentials)
}

/// Issues an HS256 JWT valid for `expiry_secs` (returns token + expiry ts).
///
/// # Errors
/// [`AuthError::Misconfigured`] when encoding fails.
pub fn issue_token(jwt_secret: &str, expiry_secs: u64) -> Result<(String, chrono::DateTime<Utc>), AuthError> {
    let now = Utc::now();
    #[allow(clippy::cast_possible_wrap)]
    let expires_at = now + Duration::seconds(expiry_secs as i64);
    let claims = Claims {
        sub: JWT_SUBJECT.to_string(),
        exp: expires_at.timestamp(),
        iat: now.timestamp(),
    };
    let token = encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(jwt_secret.as_bytes()),
    )
    .map_err(|e| AuthError::Misconfigured(format!("jwt encode: {e}")))?;
    Ok((token, expires_at))
}

/// Validates a dashboard JWT (signature + expiry + dashboard subject).
/// Tokens signed with the same secret for another purpose (the terminal
/// trade token) are rejected here.
///
/// # Errors
/// [`AuthError::InvalidToken`] on any validation failure.
pub fn validate_token(token: &str, jwt_secret: &str) -> Result<Claims, AuthError> {
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(jwt_secret.as_bytes()),
        &Validation::default(),
    )
    .map(|data| data.claims)
    .map_err(|_| AuthError::InvalidToken)
    .and_then(|c| if c.sub == JWT_SUBJECT { Ok(c) } else { Err(AuthError::InvalidToken) })
}

/// Constant-time PIN comparison for control endpoints.
#[must_use]
pub fn pin_matches(submitted: &str, expected: &str) -> bool {
    let a = submitted.as_bytes();
    let b = expected.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Wrong PINs allowed per minute by [`check_pin_throttled`].
pub const MAX_PIN_FAILURES_PER_MIN: usize = 5;

static PIN_FAILURES: std::sync::Mutex<std::collections::VecDeque<i64>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

/// Outcome of a throttled PIN check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinCheck {
    Ok,
    Wrong,
    Throttled,
}

/// PIN check with a process-wide limit of [`MAX_PIN_FAILURES_PER_MIN`]
/// wrong PINs per rolling minute (F2-V02 S-02), so the 6-digit PIN cannot
/// be enumerated through an endpoint without its own limiter.
#[must_use]
pub fn check_pin_throttled(submitted: &str, expected: &str) -> PinCheck {
    let mut f = PIN_FAILURES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    pin_check_in(&mut f, Utc::now().timestamp_millis(), submitted, expected)
}

fn pin_check_in(f: &mut std::collections::VecDeque<i64>, now: i64, submitted: &str, expected: &str) -> PinCheck {
    while f.front().is_some_and(|t| *t < now - 60_000) {
        f.pop_front();
    }
    if f.len() >= MAX_PIN_FAILURES_PER_MIN {
        return PinCheck::Throttled;
    }
    if pin_matches(submitted, expected) {
        PinCheck::Ok
    } else {
        f.push_back(now);
        PinCheck::Wrong
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use argon2::password_hash::{rand_core::OsRng, SaltString};
    use argon2::PasswordHasher;

    use super::*;

    fn hash(password: &str) -> String {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .expect("hash")
            .to_string()
    }

    #[test]
    fn verify_password_accepts_correct_and_rejects_wrong() {
        let stored = hash("hunter2");
        assert!(verify_password("hunter2", &stored).is_ok());
        assert!(matches!(
            verify_password("wrong", &stored),
            Err(AuthError::InvalidCredentials)
        ));
    }

    #[test]
    fn token_roundtrip_validates() {
        let (token, _exp) = issue_token("secret", 3600).expect("issue");
        let claims = validate_token(&token, "secret").expect("validate");
        assert_eq!(claims.sub, "dashboard");
    }

    #[test]
    fn token_with_wrong_secret_rejected() {
        let (token, _exp) = issue_token("secret", 3600).expect("issue");
        assert!(validate_token(&token, "other").is_err());
    }

    #[test]
    fn pin_compare_is_exact() {
        assert!(pin_matches("123456", "123456"));
        assert!(!pin_matches("123457", "123456"));
        assert!(!pin_matches("12345", "123456"));
    }

    #[test]
    fn pin_throttle_blocks_after_five_wrong_per_minute() {
        let mut f = std::collections::VecDeque::new();
        for i in 0..MAX_PIN_FAILURES_PER_MIN {
            assert_eq!(pin_check_in(&mut f, i64::try_from(i).unwrap(), "111111", "000000"), PinCheck::Wrong);
        }
        // Even the right PIN is refused while throttled.
        assert_eq!(pin_check_in(&mut f, 10, "000000", "000000"), PinCheck::Throttled);
        // A minute later the window has rolled.
        assert_eq!(pin_check_in(&mut f, 60_010, "000000", "000000"), PinCheck::Ok);
    }
}
