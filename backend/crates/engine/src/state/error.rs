//! Errors raised when a state value violates one of its invariants.

use std::borrow::Cow;

use super::GameStatus;

/// A state value (or a transition between values) is not legal.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StateError {
    /// A field violates the value type's invariant (blank id, negative count, ...).
    #[error("{0}")]
    Invalid(Cow<'static, str>),
    /// The match lifecycle does not allow moving `from` -> `to`.
    #[error("illegal lifecycle transition: {from} -> {to}")]
    IllegalTransition {
        /// Status the match is currently in.
        from: GameStatus,
        /// Status that was requested.
        to: GameStatus,
    },
}

impl StateError {
    pub(crate) fn invalid(message: impl Into<Cow<'static, str>>) -> Self {
        Self::Invalid(message.into())
    }
}

/// Returns `Err(StateError::Invalid(message))` unless `ok`.
pub(crate) fn ensure(ok: bool, message: &'static str) -> Result<(), StateError> {
    if ok {
        Ok(())
    } else {
        Err(StateError::invalid(message))
    }
}

/// True iff `v` is strictly negative. NaN is *not* negative: the original
/// records reject only `v < 0`, and that exact acceptance set is kept.
pub(crate) fn is_negative(v: f64) -> bool {
    v < 0.0
}
