//! Balance-profile files.
//!
//! The engine crate is pure (no I/O): it parses a profile from text or bytes
//! ([`BalanceProfile::from_json`], [`BalanceProfile::from_bytes`]). Reading a profile *file* is
//! a host concern and lives here.

use std::path::Path;

use stellar_engine::config::{BalanceError, BalanceProfile};

/// Largest profile file read (a profile is a few kilobytes of JSON).
pub const MAX_PROFILE_FILE_BYTES: u64 = 1024 * 1024;

/// A profile file could not be used.
#[derive(Debug, thiserror::Error)]
pub enum ProfileFileError {
    /// The file could not be read.
    #[error("could not read balance profile {path}: {message}")]
    Io {
        /// The path that was read.
        path: String,
        /// The I/O error text.
        message: String,
    },
    /// The file is larger than [`MAX_PROFILE_FILE_BYTES`].
    #[error("balance profile {path} is larger than {MAX_PROFILE_FILE_BYTES} bytes")]
    TooLarge {
        /// The path that was read.
        path: String,
    },
    /// The content is not a valid profile.
    #[error(transparent)]
    Invalid(#[from] BalanceError),
}

/// Reads, parses and validates a balance-profile file.
///
/// # Errors
/// [`ProfileFileError`].
pub fn load_from_path(path: impl AsRef<Path>) -> Result<BalanceProfile, ProfileFileError> {
    let path = path.as_ref();
    let shown = || path.display().to_string();
    let io = |e: std::io::Error| ProfileFileError::Io {
        path: shown(),
        message: e.to_string(),
    };
    let size = std::fs::metadata(path).map_err(io)?.len();
    if size > MAX_PROFILE_FILE_BYTES {
        return Err(ProfileFileError::TooLarge { path: shown() });
    }
    let bytes = std::fs::read(path).map_err(io)?;
    Ok(BalanceProfile::from_bytes(&bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_file_loads_and_equals_the_embedded_profile() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../engine/balance/small-default.json"
        );
        let loaded = load_from_path(path).expect("loads");
        assert_eq!(
            loaded,
            BalanceProfile::embedded("small-default").expect("embedded")
        );
    }

    #[test]
    fn a_missing_or_invalid_file_is_an_error() {
        let missing = load_from_path(concat!(env!("CARGO_MANIFEST_DIR"), "/no-such-profile.json"));
        assert!(matches!(missing, Err(ProfileFileError::Io { .. })));
        // A file that exists but is not a profile.
        let not_a_profile = load_from_path(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        assert!(matches!(not_a_profile, Err(ProfileFileError::Invalid(_))));
    }
}
