//! Authentication: HS256 JWT mint/verify, the request principal extractors and the dev login
//! endpoints (`docs/specs/rest-api.md` — "Authentication (dev)").
//!
//! Swapping the dev login for an external identity provider later only replaces the token
//! issuer/decoder ([`JwtService`]); the extractors and every ownership decision stay as they are.

mod handlers;
mod jwt;
mod principal;

pub use handlers::{LoginRequest, LoginResponse, MeResponse, routes};
pub use jwt::{Claims, JwtError, JwtService, MintedToken};
pub(crate) use principal::unauthorized_for;
pub use principal::{
    MaybePrincipal, OWNER_TOKEN_HEADER, Principal, PrincipalSource, RequirePrincipal, bearer_token,
};

/// Maximum username length.
pub const USERNAME_MAX_LEN: usize = 32;

/// The closed username rule `^[A-Za-z0-9_.-]{1,32}$`.
#[must_use]
pub fn is_valid_username(candidate: &str) -> bool {
    !candidate.is_empty()
        && candidate.len() <= USERNAME_MAX_LEN
        && candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::is_valid_username;

    #[test]
    fn username_rule() {
        for ok in ["a", "alice", "Bob_42", "a.b-c", &"x".repeat(32)] {
            assert!(is_valid_username(ok), "{ok}");
        }
        for bad in [
            "",
            " ",
            "a b",
            "a/b",
            "é",
            "a\n",
            "<script>",
            "a:b",
            &"x".repeat(33),
        ] {
            assert!(!is_valid_username(bad), "{bad:?}");
        }
    }
}
