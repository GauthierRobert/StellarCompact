//! JWT verification (HS256 with a shared secret, or RS256 / ES256 / EdDSA with the public
//! key(s) of an external issuer) and HS256 minting for the dev login.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, RwLock},
    time::Duration,
};

use jsonwebtoken::{
    Algorithm, DecodingKey, EncodingKey, Header, Validation,
    jwk::{AlgorithmParameters, Jwk, PublicKeyUse},
};
use serde::{Deserialize, Serialize};

use crate::{
    clock::Clock,
    config::{AuthSettings, ConfigError, JwtAlgorithm, Secret},
};

/// The claims of a token before they are checked: external issuers add claims of their own.
type RawClaims = serde_json::Map<String, serde_json::Value>;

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

/// Largest token accepted (bounds the work an attacker can demand before any crypto).
const MAX_TOKEN_BYTES: usize = 8192;
/// Longest principal name accepted from a token.
pub const MAX_PRINCIPAL_BYTES: usize = 128;
/// Most keys tried for a token that names no `kid`.
const MAX_KEYS_TRIED: usize = 8;
/// Most keys kept from one JWKS document.
const MAX_JWKS_KEYS: usize = 32;
/// Clock skew tolerated on `nbf` (an external issuer's clock may run slightly ahead).
const NBF_LEEWAY_SECONDS: u64 = 60;

/// The public keys externally issued tokens are verified with.
#[derive(Default)]
struct KeySet {
    by_kid: HashMap<String, DecodingKey>,
    unnamed: Vec<DecodingKey>,
}

impl KeySet {
    fn len(&self) -> usize {
        self.by_kid.len() + self.unnamed.len()
    }
}

enum Verifier {
    /// HS256 with the shared secret: this server mints and verifies.
    Hmac {
        encoding: Box<EncodingKey>,
        decoding: Box<DecodingKey>,
    },
    /// An asymmetric algorithm: tokens are issued elsewhere and only verified here.
    Public { keys: RwLock<KeySet> },
}

/// Verifies access tokens — and, for HS256, mints them. The clock is injected so expiry is
/// testable.
///
/// The signature algorithm is fixed by configuration when the service is built. A token's own
/// `alg` header is only ever *compared* against it, never used to pick a key type or a
/// verification path, so an RS256 public key can never be replayed as an HS256 secret.
pub struct JwtService {
    verifier: Verifier,
    algorithm: Algorithm,
    validation: Validation,
    issuer: String,
    principal_claim: String,
    ttl: Duration,
    clock: Arc<dyn Clock>,
    /// Signalled when a token names a key id the key set does not hold (JWKS rotation).
    unknown_kid: tokio::sync::Notify,
}

impl fmt::Debug for JwtService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JwtService")
            .field("algorithm", &self.algorithm)
            .field("issuer", &self.issuer)
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

/// Whether `name` is acceptable as a principal: non-blank, no surrounding whitespace, no
/// control characters, at most [`MAX_PRINCIPAL_BYTES`] bytes.
#[must_use]
pub fn is_valid_principal(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PRINCIPAL_BYTES
        && name.trim() == name
        && !name.chars().any(char::is_control)
}

impl JwtService {
    /// An HS256 service signing and verifying with `secret`. `issuer` is minted into `iss` and
    /// required on verification.
    #[must_use]
    pub fn new(
        secret: &Secret,
        issuer: impl Into<String>,
        ttl: Duration,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let bytes = secret.expose().as_bytes();
        Self::build(
            Verifier::Hmac {
                encoding: Box::new(EncodingKey::from_secret(bytes)),
                decoding: Box::new(DecodingKey::from_secret(bytes)),
            },
            Algorithm::HS256,
            issuer.into(),
            None,
            "sub",
            ttl,
            clock,
        )
    }

    /// A verify-only service for tokens an external issuer signs with `algorithm` (which must
    /// be asymmetric). It starts with no key: add them with [`Self::set_public_key_pem`] or
    /// [`Self::set_jwks`].
    ///
    /// # Errors
    /// A message when `algorithm` is `HS256`.
    pub fn external(
        algorithm: JwtAlgorithm,
        issuer: impl Into<String>,
        audience: Option<&str>,
        principal_claim: &str,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, String> {
        let algorithm = match algorithm {
            JwtAlgorithm::Hs256 => {
                return Err("an external token verifier needs an asymmetric algorithm".to_owned());
            }
            JwtAlgorithm::Rs256 => Algorithm::RS256,
            JwtAlgorithm::Es256 => Algorithm::ES256,
            JwtAlgorithm::EdDsa => Algorithm::EdDSA,
        };
        Ok(Self::build(
            Verifier::Public {
                keys: RwLock::new(KeySet::default()),
            },
            algorithm,
            issuer.into(),
            audience,
            principal_claim,
            Duration::ZERO,
            clock,
        ))
    }

    /// Builds the service `auth.*` describes, reading a configured key file. A `jwks_url` is
    /// not fetched here (see [`super::jwks`]): until its first fetch every token is invalid.
    ///
    /// # Errors
    /// [`ConfigError::Invalid`] when the key material is missing or unusable.
    pub fn from_settings(auth: &AuthSettings, clock: Arc<dyn Clock>) -> Result<Self, ConfigError> {
        let invalid = |message: String| ConfigError::Invalid(message);
        if !auth.algorithm.is_asymmetric() {
            let secret = auth
                .effective_secret()
                .ok_or_else(|| invalid("auth.jwt_secret is required".to_owned()))?;
            return Ok(Self::new(&secret, auth.issuer.clone(), auth.ttl, clock));
        }
        let service = Self::external(
            auth.algorithm,
            auth.issuer.clone(),
            auth.audience.as_deref(),
            &auth.principal_claim,
            clock,
        )
        .map_err(invalid)?;
        let read = |path: &std::path::Path, what: &str| {
            std::fs::read_to_string(path).map_err(|e| {
                ConfigError::Invalid(format!(
                    "{what} '{}' could not be read: {e}",
                    path.display()
                ))
            })
        };
        if let Some(pem) = &auth.public_key_pem {
            service
                .set_public_key_pem(pem)
                .map_err(|e| invalid(format!("auth.public_key_pem: {e}")))?;
        } else if let Some(path) = &auth.public_key_file {
            service
                .set_public_key_pem(&read(path, "auth.public_key_file")?)
                .map_err(|e| invalid(format!("auth.public_key_file: {e}")))?;
        } else if let Some(path) = &auth.jwks_file {
            service
                .set_jwks(&read(path, "auth.jwks_file")?)
                .map_err(|e| invalid(format!("auth.jwks_file: {e}")))?;
        }
        Ok(service)
    }

    fn build(
        verifier: Verifier,
        algorithm: Algorithm,
        issuer: String,
        audience: Option<&str>,
        principal_claim: &str,
        ttl: Duration,
        clock: Arc<dyn Clock>,
    ) -> Self {
        // Exactly one algorithm, chosen by configuration.
        let mut validation = Validation::new(algorithm);
        // Expiry and not-before are checked against the injected clock below.
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.set_issuer(&[issuer.as_str()]);
        let mut required = vec!["exp", "iss"];
        match audience {
            Some(audience) => {
                validation.set_audience(&[audience]);
                required.push("aud");
            }
            None => validation.validate_aud = false,
        }
        if principal_claim == "sub" {
            required.push("sub");
        }
        validation.set_required_spec_claims(&required);
        Self {
            verifier,
            algorithm,
            validation,
            issuer,
            principal_claim: principal_claim.to_owned(),
            ttl,
            clock,
            unknown_kid: tokio::sync::Notify::new(),
        }
    }

    /// Token lifetime of minted tokens.
    #[must_use]
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Whether this service can mint tokens (HS256 only).
    #[must_use]
    pub fn can_mint(&self) -> bool {
        matches!(self.verifier, Verifier::Hmac { .. })
    }

    fn keys(&self) -> Option<std::sync::RwLockReadGuard<'_, KeySet>> {
        match &self.verifier {
            Verifier::Hmac { .. } => None,
            Verifier::Public { keys } => Some(keys.read().unwrap_or_else(|e| e.into_inner())),
        }
    }

    /// Verification keys currently held (`1` for HS256).
    #[must_use]
    pub fn key_count(&self) -> usize {
        self.keys().map_or(1, |keys| keys.len())
    }

    /// Resolves when a token named a key id this service does not hold — the cue for an
    /// early JWKS refresh.
    pub async fn unknown_key_seen(&self) {
        self.unknown_kid.notified().await;
    }

    /// Replaces the key set with one PEM public key (SPKI, `-----BEGIN PUBLIC KEY-----`) of
    /// the configured algorithm.
    ///
    /// # Errors
    /// A message (never the key) when the PEM is not a public key of that algorithm.
    pub fn set_public_key_pem(&self, pem: &str) -> Result<(), String> {
        let Verifier::Public { keys } = &self.verifier else {
            return Err("HS256 verifies with auth.jwt_secret, not a public key".to_owned());
        };
        let bytes = pem.trim().as_bytes();
        let key = match self.algorithm {
            Algorithm::RS256 => DecodingKey::from_rsa_pem(bytes),
            Algorithm::ES256 => DecodingKey::from_ec_pem(bytes),
            Algorithm::EdDSA => DecodingKey::from_ed_pem(bytes),
            _ => return Err("unsupported algorithm".to_owned()),
        }
        .map_err(|_| {
            format!(
                "not a PEM public key usable with {:?} (expected -----BEGIN PUBLIC KEY-----)",
                self.algorithm
            )
        })?;
        *keys.write().unwrap_or_else(|e| e.into_inner()) = KeySet {
            by_kid: HashMap::new(),
            unnamed: vec![key],
        };
        Ok(())
    }

    /// Replaces the key set with the usable keys of a JWKS document (RFC 7517): keys of the
    /// configured algorithm's family that are not marked for encryption. Keys of other types
    /// are skipped. On error the current key set is kept.
    ///
    /// # Errors
    /// A message when the document is not a JWKS or holds no usable key.
    pub fn set_jwks(&self, document: &str) -> Result<usize, String> {
        let Verifier::Public { keys } = &self.verifier else {
            return Err("HS256 verifies with auth.jwt_secret, not a JWKS".to_owned());
        };
        let root: serde_json::Value =
            serde_json::from_str(document).map_err(|e| format!("not JSON: {e}"))?;
        let entries = root
            .get("keys")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "not a JWKS document (no \"keys\" array)".to_owned())?;
        let mut set = KeySet::default();
        for entry in entries.iter().take(MAX_JWKS_KEYS * 4) {
            // One by one: a key type this build does not know must not void the whole set.
            let Ok(jwk) = serde_json::from_value::<Jwk>(entry.clone()) else {
                continue;
            };
            if jwk.common.public_key_use == Some(PublicKeyUse::Encryption) {
                continue;
            }
            let family_matches = matches!(
                (&jwk.algorithm, self.algorithm),
                (AlgorithmParameters::RSA(_), Algorithm::RS256)
                    | (AlgorithmParameters::EllipticCurve(_), Algorithm::ES256)
                    | (AlgorithmParameters::OctetKeyPair(_), Algorithm::EdDSA)
            );
            if !family_matches {
                continue;
            }
            let Ok(key) = DecodingKey::from_jwk(&jwk) else {
                continue;
            };
            match jwk
                .common
                .key_id
                .filter(|kid| !kid.is_empty() && kid.len() <= 256)
            {
                Some(kid) => {
                    set.by_kid.insert(kid, key);
                }
                None => set.unnamed.push(key),
            }
            if set.len() >= MAX_JWKS_KEYS {
                break;
            }
        }
        if set.len() == 0 {
            return Err(format!(
                "the JWKS holds no key usable with {:?}",
                self.algorithm
            ));
        }
        let count = set.len();
        *keys.write().unwrap_or_else(|e| e.into_inner()) = set;
        Ok(count)
    }

    /// Mints a token for `subject` (expected to be an already-validated username).
    ///
    /// # Errors
    /// [`JwtError::Signing`] if encoding fails, or when this service only verifies (an
    /// asymmetric algorithm: tokens come from the external issuer).
    pub fn mint(&self, subject: &str) -> Result<MintedToken, JwtError> {
        let Verifier::Hmac { encoding, .. } = &self.verifier else {
            return Err(JwtError::Signing);
        };
        let iat = self.clock.unix_seconds();
        let claims = Claims {
            sub: subject.to_owned(),
            iss: self.issuer.clone(),
            iat,
            exp: iat.saturating_add(self.ttl.as_secs()),
        };
        let token = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, encoding)
            .map_err(|_| JwtError::Signing)?;
        Ok(MintedToken { token, claims })
    }

    fn decode_with(&self, token: &str, key: &DecodingKey) -> Option<RawClaims> {
        jsonwebtoken::decode::<RawClaims>(token, key, &self.validation)
            .ok()
            .map(|data| data.claims)
    }

    fn decode(&self, token: &str) -> Result<RawClaims, JwtError> {
        match &self.verifier {
            Verifier::Hmac { decoding, .. } => {
                self.decode_with(token, decoding).ok_or(JwtError::Invalid)
            }
            Verifier::Public { keys } => {
                // The header is read only for its key id. Its `alg` is *checked* by
                // `decode` against the configured algorithm, never obeyed.
                let header = jsonwebtoken::decode_header(token).map_err(|_| JwtError::Invalid)?;
                let keys = keys.read().unwrap_or_else(|e| e.into_inner());
                if let Some(kid) = header.kid.as_deref().filter(|_| !keys.by_kid.is_empty()) {
                    let Some(key) = keys.by_kid.get(kid) else {
                        self.unknown_kid.notify_one();
                        return Err(JwtError::Invalid);
                    };
                    return self.decode_with(token, key).ok_or(JwtError::Invalid);
                }
                keys.unnamed
                    .iter()
                    .chain(keys.by_kid.values())
                    .take(MAX_KEYS_TRIED)
                    .find_map(|key| self.decode_with(token, key))
                    .ok_or(JwtError::Invalid)
            }
        }
    }

    /// Verifies signature, algorithm, issuer, audience (when configured), not-before and
    /// expiry, and returns the claims with `sub` set to the principal (the configured
    /// principal claim).
    ///
    /// # Errors
    /// [`JwtError::Expired`] for a well-signed but expired token; [`JwtError::Invalid`] for
    /// everything else (bad signature, wrong issuer/audience/algorithm, malformed, no usable
    /// principal).
    pub fn verify(&self, token: &str) -> Result<Claims, JwtError> {
        if token.len() > MAX_TOKEN_BYTES {
            return Err(JwtError::Invalid);
        }
        let raw = self.decode(token)?;
        let seconds = |name: &str| -> Option<u64> {
            let value = raw.get(name)?;
            value.as_u64().or_else(|| {
                value
                    .as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0)
                    .map(|f| f as u64)
            })
        };
        let principal = raw
            .get(&self.principal_claim)
            .and_then(serde_json::Value::as_str)
            .filter(|name| is_valid_principal(name))
            .ok_or(JwtError::Invalid)?;
        let exp = seconds("exp").ok_or(JwtError::Invalid)?;
        let now = self.clock.unix_seconds();
        if seconds("nbf").is_some_and(|nbf| nbf > now.saturating_add(NBF_LEEWAY_SECONDS)) {
            return Err(JwtError::Invalid);
        }
        if exp <= now {
            return Err(JwtError::Expired);
        }
        Ok(Claims {
            sub: principal.to_owned(),
            iss: self.issuer.clone(),
            iat: seconds("iat").unwrap_or(0),
            exp,
        })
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

    // ---- externally issued tokens (RS256 / ES256 / EdDSA) ----------------------------

    const RSA_PRIVATE: &str = include_str!("../../tests/fixtures/jwt/rsa.pem");
    const RSA_PUBLIC: &str = include_str!("../../tests/fixtures/jwt/rsa.pub.pem");
    const EC_PRIVATE: &str = include_str!("../../tests/fixtures/jwt/ec.pem");
    const EC_PUBLIC: &str = include_str!("../../tests/fixtures/jwt/ec.pub.pem");
    const ED_PRIVATE: &str = include_str!("../../tests/fixtures/jwt/ed.pem");
    const ED_PUBLIC: &str = include_str!("../../tests/fixtures/jwt/ed.pub.pem");
    const ED_OTHER_PRIVATE: &str = include_str!("../../tests/fixtures/jwt/ed2.pem");
    /// The `x` of `ed.pub.pem` and the `n` of `rsa.pub.pem`, as an issuer's JWKS publishes them.
    const ED_JWK_X: &str = "CDQUZ5gPGy55XsACXJwtImTaKxOQP7UkplqlOR_HU_w";
    const RSA_JWK_N: &str = "3n4xxUFk45FJSWuuKCKUrc2q-H4To2nB7WyK-ggPQ6B0_EWBDW8uaS__MdpAP8lR097f8Y--T2YusCtwhNi-mA6SY3WQGqWCPQ3XEV_zpEo7DHKp38d-wniKON2jBNI1TiYXvwmDhEIx8FBFBMD7NqdAihbWSC2BqAHrx-mpXnW7eXlXkKLHNalwhX5KMoW7l5DMO92DJ9LX_46R0qHsFvZLovCIbpZ8YqHWNIG4lvznCTo8MmCjApkarRm3f8bMKqW8zHNOQL3vVP1w9DXXhrUDDb1l5J-aUIlRxA8BMdfTss4vZcSXaE3jXyBXtqhjZhWT3L4ahn9wAFTd_bDaqw";

    fn external(algorithm: JwtAlgorithm, audience: Option<&str>, claim: &str) -> JwtService {
        JwtService::external(
            algorithm,
            "https://issuer.example",
            audience,
            claim,
            Arc::new(ManualClock::at_unix_seconds(NOW)),
        )
        .unwrap()
    }

    fn sign(
        algorithm: Algorithm,
        key: &EncodingKey,
        kid: Option<&str>,
        claims: serde_json::Value,
    ) -> String {
        let mut header = Header::new(algorithm);
        header.kid = kid.map(str::to_owned);
        jsonwebtoken::encode(&header, &claims, key).unwrap()
    }

    fn claims(sub: &str) -> serde_json::Value {
        serde_json::json!({
            "sub": sub, "iss": "https://issuer.example", "aud": "stellar",
            "iat": NOW - 5, "exp": NOW + 600, "email": "a@example.com"
        })
    }

    #[test]
    fn rs256_es256_and_eddsa_tokens_verify_with_a_configured_pem_public_key() {
        let cases = [
            (
                JwtAlgorithm::Rs256,
                Algorithm::RS256,
                EncodingKey::from_rsa_pem(RSA_PRIVATE.as_bytes()).unwrap(),
                RSA_PUBLIC,
            ),
            (
                JwtAlgorithm::Es256,
                Algorithm::ES256,
                EncodingKey::from_ec_pem(EC_PRIVATE.as_bytes()).unwrap(),
                EC_PUBLIC,
            ),
            (
                JwtAlgorithm::EdDsa,
                Algorithm::EdDSA,
                EncodingKey::from_ed_pem(ED_PRIVATE.as_bytes()).unwrap(),
                ED_PUBLIC,
            ),
        ];
        for (configured, algorithm, private, public) in cases {
            let jwt = external(configured, Some("stellar"), "sub");
            assert_eq!(jwt.key_count(), 0);
            let token = sign(algorithm, &private, None, claims("alice"));
            assert_eq!(
                jwt.verify(&token),
                Err(JwtError::Invalid),
                "no key loaded yet"
            );
            jwt.set_public_key_pem(public).unwrap();
            let verified = jwt.verify(&token).unwrap();
            assert_eq!((verified.sub.as_str(), verified.exp), ("alice", NOW + 600));
            assert!(!jwt.can_mint());
            assert_eq!(jwt.mint("alice"), Err(JwtError::Signing), "verify-only");
        }
    }

    #[test]
    fn a_pem_of_the_wrong_kind_is_refused_without_echoing_it() {
        let jwt = external(JwtAlgorithm::Rs256, None, "sub");
        let error = jwt.set_public_key_pem(ED_PUBLIC).unwrap_err();
        assert!(!error.contains("MCowBQYDK2Vw"));
        assert!(jwt.set_public_key_pem("not a pem").is_err());
        assert_eq!(jwt.key_count(), 0);
    }

    #[test]
    fn the_algorithm_comes_from_configuration_never_from_the_token() {
        // Classic confusion: sign an HS256 token using the *public* key bytes as the secret.
        let jwt = external(JwtAlgorithm::Rs256, None, "sub");
        jwt.set_public_key_pem(RSA_PUBLIC).unwrap();
        let forged = sign(
            Algorithm::HS256,
            &EncodingKey::from_secret(RSA_PUBLIC.trim().as_bytes()),
            None,
            claims("mallory"),
        );
        assert_eq!(jwt.verify(&forged), Err(JwtError::Invalid));
        // An EdDSA token offered to an RS256 verifier, and the reverse.
        let ed = sign(
            Algorithm::EdDSA,
            &EncodingKey::from_ed_pem(ED_PRIVATE.as_bytes()).unwrap(),
            None,
            claims("mallory"),
        );
        assert_eq!(jwt.verify(&ed), Err(JwtError::Invalid));
        // An HS256 service never accepts an asymmetric token.
        let hs = service(
            SECRET,
            "https://issuer.example",
            Arc::new(ManualClock::at_unix_seconds(NOW)),
        );
        let rs = sign(
            Algorithm::RS256,
            &EncodingKey::from_rsa_pem(RSA_PRIVATE.as_bytes()).unwrap(),
            None,
            claims("mallory"),
        );
        assert_eq!(hs.verify(&rs), Err(JwtError::Invalid));
        // alg:none stays rejected.
        let none = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.eyJzdWIiOiJhbGljZSIsImlzcyI6Imh0dHBzOi8vaXNzdWVyLmV4YW1wbGUiLCJleHAiOjk5OTk5OTk5OTl9.";
        assert_eq!(jwt.verify(none), Err(JwtError::Invalid));
    }

    #[test]
    fn issuer_audience_expiry_not_before_and_the_signing_key_are_all_enforced() {
        let jwt = external(JwtAlgorithm::EdDsa, Some("stellar"), "sub");
        jwt.set_public_key_pem(ED_PUBLIC).unwrap();
        let key = EncodingKey::from_ed_pem(ED_PRIVATE.as_bytes()).unwrap();
        let with = |patch: serde_json::Value| {
            let mut base = claims("alice");
            for (k, v) in patch.as_object().unwrap() {
                if v.is_null() {
                    base.as_object_mut().unwrap().remove(k);
                } else {
                    base[k] = v.clone();
                }
            }
            sign(Algorithm::EdDSA, &key, None, base)
        };
        assert!(jwt.verify(&with(serde_json::json!({}))).is_ok());
        assert!(
            jwt.verify(&with(serde_json::json!({"aud": ["other", "stellar"]})))
                .is_ok()
        );
        for (what, bad) in [
            ("issuer", serde_json::json!({"iss": "https://evil.example"})),
            ("audience", serde_json::json!({"aud": "another-app"})),
            ("no audience", serde_json::json!({"aud": null})),
            ("no exp", serde_json::json!({"exp": null})),
            ("not yet valid", serde_json::json!({"nbf": NOW + 3600})),
            ("no subject", serde_json::json!({"sub": null})),
            ("blank subject", serde_json::json!({"sub": "  "})),
            ("control characters", serde_json::json!({"sub": "al\nice"})),
            (
                "over-long subject",
                serde_json::json!({"sub": "x".repeat(MAX_PRINCIPAL_BYTES + 1)}),
            ),
        ] {
            assert_eq!(jwt.verify(&with(bad)), Err(JwtError::Invalid), "{what}");
        }
        assert_eq!(
            jwt.verify(&with(serde_json::json!({"exp": NOW}))),
            Err(JwtError::Expired)
        );
        let other = EncodingKey::from_ed_pem(ED_OTHER_PRIVATE.as_bytes()).unwrap();
        let wrong_key = sign(Algorithm::EdDSA, &other, None, claims("alice"));
        assert_eq!(jwt.verify(&wrong_key), Err(JwtError::Invalid));
    }

    #[test]
    fn a_jwks_selects_the_key_by_kid_and_skips_keys_it_cannot_use() {
        let jwt = external(JwtAlgorithm::EdDsa, None, "preferred_username");
        let jwks = serde_json::json!({ "keys": [
            { "kty": "RSA", "kid": "rsa-1", "use": "sig", "alg": "RS256", "n": RSA_JWK_N, "e": "AQAB" },
            { "kty": "OKP", "kid": "enc-1", "use": "enc", "crv": "Ed25519", "x": ED_JWK_X },
            { "kty": "quantum", "kid": "future" },
            { "kty": "OKP", "kid": "ed-1", "use": "sig", "alg": "EdDSA", "crv": "Ed25519", "x": ED_JWK_X },
        ]});
        assert_eq!(
            jwt.set_jwks(&jwks.to_string()),
            Ok(1),
            "only the usable EdDSA signing key"
        );
        let key = EncodingKey::from_ed_pem(ED_PRIVATE.as_bytes()).unwrap();
        let mut body = claims("ignored-subject");
        body["preferred_username"] = serde_json::json!("alice");
        let token = sign(Algorithm::EdDSA, &key, Some("ed-1"), body.clone());
        assert_eq!(
            jwt.verify(&token).unwrap().sub,
            "alice",
            "the configured principal claim"
        );
        let unknown_kid = sign(Algorithm::EdDSA, &key, Some("rotated"), body.clone());
        assert_eq!(jwt.verify(&unknown_kid), Err(JwtError::Invalid));
        let no_kid = sign(Algorithm::EdDSA, &key, None, body);
        assert!(
            jwt.verify(&no_kid).is_ok(),
            "a token without kid is tried against the set"
        );

        // A bad document keeps the keys already loaded.
        assert!(jwt.set_jwks("{}").is_err());
        assert!(jwt.set_jwks(r#"{"keys":[]}"#).is_err());
        assert!(jwt.verify(&token).is_ok());

        let rs = external(JwtAlgorithm::Rs256, None, "sub");
        assert_eq!(rs.set_jwks(&jwks.to_string()), Ok(1));
        let rs_token = sign(
            Algorithm::RS256,
            &EncodingKey::from_rsa_pem(RSA_PRIVATE.as_bytes()).unwrap(),
            Some("rsa-1"),
            claims("bob"),
        );
        assert_eq!(rs.verify(&rs_token).unwrap().sub, "bob");
    }

    #[test]
    fn settings_build_the_configured_verifier() {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::at_unix_seconds(NOW));
        let mut auth = AuthSettings {
            algorithm: JwtAlgorithm::EdDsa,
            issuer: "https://issuer.example".to_owned(),
            public_key_file: Some(
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/jwt/ed.pub.pem").into(),
            ),
            ..AuthSettings::default()
        };
        let jwt = JwtService::from_settings(&auth, clock.clone()).unwrap();
        let token = sign(
            Algorithm::EdDSA,
            &EncodingKey::from_ed_pem(ED_PRIVATE.as_bytes()).unwrap(),
            None,
            claims("alice"),
        );
        assert_eq!(jwt.verify(&token).unwrap().sub, "alice");

        auth.public_key_file = Some("/no/such/key.pem".into());
        assert!(JwtService::from_settings(&auth, clock.clone()).is_err());
        auth.public_key_file = None;
        auth.public_key_pem = Some(RSA_PUBLIC.to_owned());
        assert!(
            JwtService::from_settings(&auth, clock).is_err(),
            "an RSA key for EdDSA"
        );
    }
}
