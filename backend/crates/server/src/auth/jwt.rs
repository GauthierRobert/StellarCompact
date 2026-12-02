//! HS256 JWT mint + verify.

use std::{fmt, sync::Arc, time::Duration};

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

use crate::{clock::Clock, config::Secret};

/// The registered claims this server mints and requires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    /// Subject — the principal name.
    pub sub: String,
    /// Issuer.
    pub iss: String,
    /// Issued-at (Unix seconds).
    pub iat: u64,
    /// Expiry (Unix seconds).
    pub exp: u64,
}

/// Why a token was not accepted. Deliberately coarse: callers answer 401 either way and the
/// distinction is only useful in logs/metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JwtError {
    /// Bad signature, wrong algorithm, wrong issuer, missing claims, not a JWT at all.
    #[error("invalid token")]
    Invalid,
    /// Signature fine, but `exp` has passed.
    #[error("token expired")]
    Expired,
    /// The token could not be signed (never expected with an HMAC key).
    #[error("token could not be signed")]
    Signing,
}

/// A freshly minted token.
#[derive(Clone, PartialEq, Eq)]
pub struct MintedToken {
    /// The compact JWS.
    pub token: String,
    /// The claims it carries.
    pub claims: Claims,
}

impl fmt::Debug for MintedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MintedToken")
            .field("token", &"[REDACTED]")
            .field("claims", &self.claims)
            .finish()
    }
}

/// Mints and verifies HS256 tokens. Cheap to share behind an `Arc`.
pub struct JwtService {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
    issuer: String,
    ttl: Duration,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for JwtService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JwtService")
            .field("issuer", &self.issuer)
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

impl JwtService {
    /// Builds the service. `secret` strength is enforced by `Settings::validate`.
    #[must_use]
    pub fn new(
        secret: &Secret,
        issuer: impl Into<String>,
        ttl: Duration,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let issuer = issuer.into();
        let mut validation = Validation::new(Algorithm::HS256);
        // Expiry is checked against the injected clock below, not the process clock.
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.validate_aud = false;
        validation.set_issuer(&[issuer.as_str()]);
        validation.set_required_spec_claims(&["exp", "iss", "sub"]);
        let bytes = secret.expose().as_bytes();
        Self {
            encoding: EncodingKey::from_secret(bytes),
            decoding: DecodingKey::from_secret(bytes),
            validation,
            issuer,
            ttl,
            clock,
        }
    }

    /// The configured token lifetime.
    #[must_use]
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Mints a token for `subject` valid from now for the configured TTL.
    ///
    /// # Errors
    /// [`JwtError::Signing`] if the signature cannot be produced.
    pub fn mint(&self, subject: &str) -> Result<MintedToken, JwtError> {
        let iat = self.clock.unix_seconds();
        let claims = Claims {
            sub: subject.to_owned(),
            iss: self.issuer.clone(),
            iat,
            exp: iat.saturating_add(self.ttl.as_secs()),
        };
        let token = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)
            .map_err(|_| JwtError::Signing)?;
        Ok(MintedToken { token, claims })
    }

    /// Verifies signature (HS256 only), issuer, required claims and expiry.
    ///
    /// # Errors
    /// [`JwtError::Invalid`] or [`JwtError::Expired`].
    pub fn verify(&self, token: &str) -> Result<Claims, JwtError> {
        // Bound the work an attacker can demand before any crypto happens.
        if token.len() > 4096 {
            return Err(JwtError::Invalid);
        }
        let data = jsonwebtoken::decode::<Claims>(token, &self.decoding, &self.validation)
            .map_err(|_| JwtError::Invalid)?;
        let claims = data.claims;
        if claims.sub.trim().is_empty() {
            return Err(JwtError::Invalid);
        }
        if claims.exp <= self.clock.unix_seconds() {
            return Err(JwtError::Expired);
        }
        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    const SECRET: &str = "unit-test-secret-unit-test-secret-0123456789";
    const NOW: u64 = 1_800_000_000;

    fn service(secret: &str, issuer: &str, clock: Arc<ManualClock>) -> JwtService {
        JwtService::new(
            &Secret::new(secret),
            issuer,
            Duration::from_secs(3600),
            clock,
        )
    }

    #[test]
    fn mint_then_verify_round_trips_claims() {
        let clock = Arc::new(ManualClock::at_unix_seconds(NOW));
        let jwt = service(SECRET, "iss-a", clock);
        let minted = jwt.mint("alice").unwrap();
        assert_eq!(minted.claims.sub, "alice");
        assert_eq!(minted.claims.iss, "iss-a");
        assert_eq!(minted.claims.iat, NOW);
        assert_eq!(minted.claims.exp, NOW + 3600);
        assert_eq!(minted.token.split('.').count(), 3);
        assert_eq!(jwt.verify(&minted.token).unwrap(), minted.claims);
    }

    #[test]
    fn header_is_hs256() {
        let jwt = service(SECRET, "iss-a", Arc::new(ManualClock::at_unix_seconds(NOW)));
        let token = jwt.mint("alice").unwrap().token;
        let header = jsonwebtoken::decode_header(&token).unwrap();
        assert_eq!(header.alg, Algorithm::HS256);
    }

    #[test]
    fn expiry_follows_the_injected_clock() {
        let clock = Arc::new(ManualClock::at_unix_seconds(NOW));
        let jwt = service(SECRET, "iss-a", clock.clone());
        let token = jwt.mint("alice").unwrap().token;
        clock.advance(Duration::from_secs(3599));
        assert!(jwt.verify(&token).is_ok());
        clock.advance(Duration::from_secs(1));
        assert_eq!(jwt.verify(&token), Err(JwtError::Expired));
    }

    #[test]
    fn wrong_secret_issuer_or_garbage_is_invalid() {
        let clock = Arc::new(ManualClock::at_unix_seconds(NOW));
        let jwt = service(SECRET, "iss-a", clock.clone());
        let token = jwt.mint("alice").unwrap().token;

        let other_key = service(
            "another-secret-another-secret-9876543210",
            "iss-a",
            clock.clone(),
        );
        assert_eq!(other_key.verify(&token), Err(JwtError::Invalid));

        let other_issuer = service(SECRET, "iss-b", clock);
        assert_eq!(other_issuer.verify(&token), Err(JwtError::Invalid));

        for garbage in ["", "abc", "a.b.c", "....", &"x".repeat(10_000)] {
            assert_eq!(jwt.verify(garbage), Err(JwtError::Invalid), "{garbage:.20}");
        }
    }

    #[test]
    fn tampered_payload_is_invalid() {
        let jwt = service(SECRET, "iss-a", Arc::new(ManualClock::at_unix_seconds(NOW)));
        let token = jwt.mint("alice").unwrap().token;
        let forged = jwt.mint("mallory").unwrap().token;
        let (head, rest) = token.split_once('.').unwrap();
        let (_, signature) = rest.split_once('.').unwrap();
        let forged_payload = forged.split('.').nth(1).unwrap();
        let spliced = format!("{head}.{forged_payload}.{signature}");
        assert_eq!(jwt.verify(&spliced), Err(JwtError::Invalid));
    }

    #[test]
    fn unsigned_alg_none_token_is_rejected() {
        let jwt = service(SECRET, "iss-a", Arc::new(ManualClock::at_unix_seconds(NOW)));
        // {"alg":"none","typ":"JWT"} . {"sub":"alice","iss":"iss-a","iat":1,"exp":9999999999} .
        let token = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.\
                     eyJzdWIiOiJhbGljZSIsImlzcyI6Imlzcy1hIiwiaWF0IjoxLCJleHAiOjk5OTk5OTk5OTl9.";
        assert_eq!(jwt.verify(token), Err(JwtError::Invalid));
    }

    #[test]
    fn blank_subject_is_rejected() {
        let jwt = service(SECRET, "iss-a", Arc::new(ManualClock::at_unix_seconds(NOW)));
        let token = jwt.mint("  ").unwrap().token;
        assert_eq!(jwt.verify(&token), Err(JwtError::Invalid));
    }

    #[test]
    fn debug_never_prints_the_token() {
        let jwt = service(SECRET, "iss-a", Arc::new(ManualClock::at_unix_seconds(NOW)));
        let minted = jwt.mint("alice").unwrap();
        assert!(!format!("{minted:?}").contains(&minted.token));
        assert!(!format!("{jwt:?}").contains(SECRET));
    }
}
