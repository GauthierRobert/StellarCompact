//! The request principal and its axum extractors.

use std::sync::Arc;

use axum::extract::{FromRef, FromRequestParts};
use http::{HeaderMap, header, request::Parts};

use super::jwt::{JwtError, JwtService};
use crate::{config::Settings, error::ApiError};

/// The documented dev stand-in header: its value is taken as the principal name when dev
/// login is enabled and no bearer token is present.
pub const OWNER_TOKEN_HEADER: &str = "x-owner-token";

const OWNER_TOKEN_MAX_LEN: usize = 128;

/// How a principal was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrincipalSource {
    /// A verified bearer JWT.
    Jwt,
    /// The unverified `X-Owner-Token` dev stand-in (only when `auth.dev_login` is on).
    OwnerToken,
}

/// The identity a request acts as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// The principal name (JWT `sub`).
    pub name: String,
    /// How it was established.
    pub source: PrincipalSource,
}

/// Extracts the token from `Authorization: Bearer <token>`.
///
/// Returns `Ok(None)` when there is no `Authorization` header at all.
///
/// # Errors
/// [`ApiError::Unauthorized`] when the header is present but is not a bearer credential.
pub fn bearer_token(headers: &HeaderMap) -> Result<Option<&str>, ApiError> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Ok(None);
    };
    let malformed = || ApiError::unauthorized("malformed Authorization header");
    let value = value.to_str().map_err(|_| malformed())?;
    let (scheme, token) = value.split_once(' ').ok_or_else(malformed)?;
    let token = token.trim();
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return Err(malformed());
    }
    Ok(Some(token))
}

pub(crate) fn unauthorized_for(error: JwtError) -> ApiError {
    match error {
        JwtError::Expired => ApiError::unauthorized("the access token has expired"),
        JwtError::Invalid | JwtError::Signing => {
            ApiError::unauthorized("the access token is invalid")
        }
    }
}

fn resolve(
    headers: &HeaderMap,
    jwt: &JwtService,
    dev_login: bool,
) -> Result<Option<Principal>, ApiError> {
    if let Some(token) = bearer_token(headers)? {
        // A presented token must verify: a bad token is never silently downgraded.
        let claims = jwt.verify(token).map_err(unauthorized_for)?;
        return Ok(Some(Principal {
            name: claims.sub,
            source: PrincipalSource::Jwt,
        }));
    }
    if dev_login {
        let stand_in = headers
            .get(OWNER_TOKEN_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty() && v.len() <= OWNER_TOKEN_MAX_LEN);
        if let Some(name) = stand_in {
            return Ok(Some(Principal {
                name: name.to_owned(),
                source: PrincipalSource::OwnerToken,
            }));
        }
    }
    Ok(None)
}

/// Optional principal.
///
/// * valid `Authorization: Bearer <jwt>` → `Some` (source [`PrincipalSource::Jwt`]);
/// * present but invalid/expired/malformed bearer → the request is rejected with 401;
/// * no bearer, dev login on, `X-Owner-Token: <name>` → `Some` (source
///   [`PrincipalSource::OwnerToken`]);
/// * otherwise `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaybePrincipal(pub Option<Principal>);

/// Mandatory principal: as [`MaybePrincipal`], but absent ⇒ 401.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirePrincipal(pub Principal);

impl<S> FromRequestParts<S> for MaybePrincipal
where
    S: Send + Sync,
    Arc<JwtService>: FromRef<S>,
    Arc<Settings>: FromRef<S>,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let jwt = Arc::<JwtService>::from_ref(state);
        let settings = Arc::<Settings>::from_ref(state);
        resolve(&parts.headers, &jwt, settings.auth.dev_login).map(Self)
    }
}

impl<S> FromRequestParts<S> for RequirePrincipal
where
    S: Send + Sync,
    Arc<JwtService>: FromRef<S>,
    Arc<Settings>: FromRef<S>,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let MaybePrincipal(principal) = MaybePrincipal::from_request_parts(parts, state).await?;
        principal
            .map(Self)
            .ok_or_else(|| ApiError::unauthorized("authentication is required"))
    }
}

/// Operator principal: as [`RequirePrincipal`], and the name must be listed in
/// `auth.admin_principals` (else 403). With no admin configured nobody passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequireAdmin(pub Principal);

impl<S> FromRequestParts<S> for RequireAdmin
where
    S: Send + Sync,
    Arc<JwtService>: FromRef<S>,
    Arc<Settings>: FromRef<S>,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let RequirePrincipal(principal) =
            RequirePrincipal::from_request_parts(parts, state).await?;
        if Arc::<Settings>::from_ref(state)
            .auth
            .is_admin(&principal.name)
        {
            Ok(Self(principal))
        } else {
            Err(ApiError::forbidden("this operation requires an operator"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use http::HeaderValue;

    use super::*;
    use crate::{clock::ManualClock, config::Secret};

    fn jwt() -> JwtService {
        JwtService::new(
            &Secret::new("unit-test-secret-unit-test-secret-0123456789"),
            "iss",
            Duration::from_secs(60),
            Arc::new(ManualClock::at_unix_seconds(1_800_000_000)),
        )
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        map
    }

    #[test]
    fn bearer_parsing() {
        assert_eq!(bearer_token(&headers(&[])).unwrap(), None);
        assert_eq!(
            bearer_token(&headers(&[("authorization", "Bearer abc")])).unwrap(),
            Some("abc")
        );
        assert_eq!(
            bearer_token(&headers(&[("authorization", "bearer   abc ")])).unwrap(),
            Some("abc")
        );
        for bad in ["Basic abc", "Bearer", "Bearer ", "abc"] {
            assert!(
                bearer_token(&headers(&[("authorization", bad)])).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn valid_bearer_wins_over_owner_token() {
        let jwt = jwt();
        let token = jwt.mint("alice").unwrap().token;
        let h = headers(&[
            ("authorization", &format!("Bearer {token}")),
            ("x-owner-token", "mallory"),
        ]);
        let p = resolve(&h, &jwt, true).unwrap().unwrap();
        assert_eq!((p.name.as_str(), p.source), ("alice", PrincipalSource::Jwt));
    }

    #[test]
    fn invalid_bearer_is_401_even_with_an_owner_token() {
        let jwt = jwt();
        let h = headers(&[("authorization", "Bearer nope"), ("x-owner-token", "alice")]);
        let err = resolve(&h, &jwt, true).unwrap_err();
        assert_eq!(err.status(), http::StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn owner_token_only_counts_in_dev_mode() {
        let jwt = jwt();
        let h = headers(&[("x-owner-token", " alice ")]);
        let p = resolve(&h, &jwt, true).unwrap().unwrap();
        assert_eq!(
            (p.name.as_str(), p.source),
            ("alice", PrincipalSource::OwnerToken)
        );
        assert_eq!(resolve(&h, &jwt, false).unwrap(), None);
        assert_eq!(
            resolve(&headers(&[("x-owner-token", "  ")]), &jwt, true).unwrap(),
            None
        );
        assert_eq!(resolve(&headers(&[]), &jwt, true).unwrap(), None);
    }
}
