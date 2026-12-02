//! The guarded match-lifecycle state machine.
//!
//! ```text
//! CREATED -> LOBBY -> RUNNING -> (PAUSED <-> RUNNING) -> CONCLUDED -> ARCHIVED
//! ```
//!
//! This module is the single authority on which [`GameStatus`] moves are legal.
//! The orchestrator drives most of them; the engine itself only ever fires
//! `RUNNING -> CONCLUDED` (victory / tick limit). Every move goes through
//! [`transition`] so an illegal jump is rejected, never silently applied.

use super::{GameState, GameStatus, StateError};

/// The statuses a match may move to directly from `from`.
///
/// `PAUSED` may resume or be concluded outright (an admin ending an abandoned
/// match); `ARCHIVED` is terminal.
#[must_use]
pub const fn allowed_from(from: GameStatus) -> &'static [GameStatus] {
    match from {
        GameStatus::Created => &[GameStatus::Lobby],
        GameStatus::Lobby => &[GameStatus::Running],
        GameStatus::Running => &[GameStatus::Paused, GameStatus::Concluded],
        GameStatus::Paused => &[GameStatus::Running, GameStatus::Concluded],
        GameStatus::Concluded => &[GameStatus::Archived],
        GameStatus::Archived => &[],
    }
}

/// True iff a match may move directly from `from` to `to`. A self-transition is
/// never legal (a no-op move is a caller bug, surfaced rather than swallowed).
#[must_use]
pub fn can_transition(from: GameStatus, to: GameStatus) -> bool {
    allowed_from(from).contains(&to)
}

/// Applies a guarded lifecycle transition, returning the snapshot in status `to`.
///
/// # Errors
/// [`StateError::IllegalTransition`] if `state.status -> to` is not a legal edge.
pub fn transition(mut state: GameState, to: GameStatus) -> Result<GameState, StateError> {
    apply_transition(&mut state, to)?;
    Ok(state)
}

/// In-place form of [`transition`]; `state` is untouched on error.
///
/// # Errors
/// [`StateError::IllegalTransition`] if `state.status -> to` is not a legal edge.
pub fn apply_transition(state: &mut GameState, to: GameStatus) -> Result<(), StateError> {
    let from = state.status;
    if !can_transition(from, to) {
        return Err(StateError::IllegalTransition { from, to });
    }
    state.status = to;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The complete legal-edge set, authored independently of the production table.
    fn legal(from: GameStatus) -> &'static [GameStatus] {
        use GameStatus::{Archived, Concluded, Created, Lobby, Paused, Running};
        match from {
            Created => &[Lobby],
            Lobby => &[Running],
            Running => &[Paused, Concluded],
            Paused => &[Running, Concluded],
            Concluded => &[Archived],
            Archived => &[],
        }
    }

    fn state_with(status: GameStatus) -> GameState {
        GameState::new(7, 1, status, "small-default", 1)
    }

    #[test]
    fn every_legal_transition_is_allowed_and_every_illegal_one_rejected() {
        for &from in GameStatus::ALL {
            for &to in GameStatus::ALL {
                assert_eq!(
                    can_transition(from, to),
                    legal(from).contains(&to),
                    "{from} -> {to} legality"
                );
            }
        }
    }

    #[test]
    fn self_transition_is_not_legal() {
        for &s in GameStatus::ALL {
            assert!(!can_transition(s, s), "{s} -> {s} self");
        }
    }

    #[test]
    fn happy_path_walks_the_whole_lifecycle() {
        let mut s = state_with(GameStatus::Created);
        s = transition(s, GameStatus::Lobby).unwrap();
        assert_eq!(s.status, GameStatus::Lobby);
        s = transition(s, GameStatus::Running).unwrap();
        s = transition(s, GameStatus::Paused).unwrap();
        s = transition(s, GameStatus::Running).unwrap(); // resume
        s = transition(s, GameStatus::Concluded).unwrap();
        s = transition(s, GameStatus::Archived).unwrap();
        assert_eq!(s.status, GameStatus::Archived);
    }

    #[test]
    fn illegal_transition_is_an_error_and_leaves_state_untouched() {
        let err = transition(state_with(GameStatus::Concluded), GameStatus::Running).unwrap_err();
        assert_eq!(
            err.to_string(),
            "illegal lifecycle transition: CONCLUDED -> RUNNING"
        );
        // Skipping LOBBY is illegal too.
        let mut created = state_with(GameStatus::Created);
        assert!(apply_transition(&mut created, GameStatus::Running).is_err());
        assert_eq!(created.status, GameStatus::Created);
    }

    #[test]
    fn archived_is_terminal() {
        for &to in GameStatus::ALL {
            assert!(!can_transition(GameStatus::Archived, to));
        }
        assert!(
            GameStatus::ALL.len() >= 6,
            "all six lifecycle states present"
        );
    }
}
