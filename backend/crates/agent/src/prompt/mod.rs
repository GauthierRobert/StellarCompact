//! Prompt assembly: what one Sovereign is told for one call.
//!
//! ```text
//! system = persona + goals + hard constraints
//!        + compact rules summary + untrusted-data notice
//!        + strict output schema (the closed Action set)
//!        + one worked example
//! user   = the fog-filtered world view, as delimited JSON data
//! ```

mod assembler;
mod catalog;
mod sovereign;

use crate::chat::ChatRequest;

pub use assembler::PromptAssembler;
pub use catalog::{ActionSchemaCatalog, WORLD_VIEW_CLOSE, WORLD_VIEW_OPEN};
pub use sovereign::{
    MAX_ENTRY_CHARS, MAX_LIST_ENTRIES, MAX_PERSONA_CHARS, MAX_PRESET_CHARS, SovereignConfig,
    SovereignConfigError, SovereignDraft, preset_persona,
};

/// The prompt-size budget, in *estimated* tokens.
///
/// Token counting is model-specific and this crate is provider-neutral, so the
/// estimate is a deterministic character count divided by `chars_per_token`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptBudget {
    /// Maximum estimated tokens for the whole prompt (system + user). `0`
    /// disables the check.
    pub max_tokens: u32,
    /// Characters per token for the estimator (`0` is treated as the default).
    pub chars_per_token: u32,
}

impl PromptBudget {
    /// Default budget: generous enough for a compact world view on a small model.
    pub const DEFAULT_MAX_TOKENS: u32 = 8192;
    /// Default estimator: ~4 characters per token.
    pub const DEFAULT_CHARS_PER_TOKEN: u32 = 4;

    /// A budget that never rejects.
    pub const DISABLED: Self = Self {
        max_tokens: 0,
        chars_per_token: Self::DEFAULT_CHARS_PER_TOKEN,
    };

    /// A budget of `max_tokens` with the default estimator.
    #[must_use]
    pub const fn of(max_tokens: u32) -> Self {
        Self {
            max_tokens,
            chars_per_token: Self::DEFAULT_CHARS_PER_TOKEN,
        }
    }

    /// True iff the budget is enforced (`max_tokens > 0`).
    #[must_use]
    pub const fn enforced(&self) -> bool {
        self.max_tokens > 0
    }

    /// The estimated token count of `text`: its character count divided by
    /// `chars_per_token`, rounded up. Pure and deterministic.
    #[must_use]
    pub fn estimate_tokens(&self, text: &str) -> u32 {
        let per_token = match self.chars_per_token {
            0 => Self::DEFAULT_CHARS_PER_TOKEN,
            n => n,
        } as usize;
        let tokens = text.chars().count().div_ceil(per_token);
        u32::try_from(tokens).unwrap_or(u32::MAX)
    }
}

impl Default for PromptBudget {
    fn default() -> Self {
        Self::of(Self::DEFAULT_MAX_TOKENS)
    }
}

/// The fully assembled system + user text for one Sovereign call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledPrompt {
    /// Persona, goals, constraints, rules, schema and worked example.
    pub system_message: String,
    /// The delimited world view.
    pub user_message: String,
    /// The estimate the budget was checked against (system + user).
    pub estimated_tokens: u32,
}

impl AssembledPrompt {
    /// A prompt from raw text (the estimate is the caller's to supply).
    #[must_use]
    pub fn new(
        system_message: impl Into<String>,
        user_message: impl Into<String>,
        estimated_tokens: u32,
    ) -> Self {
        Self {
            system_message: system_message.into(),
            user_message: user_message.into(),
            estimated_tokens,
        }
    }

    /// A provider-neutral request of `[system, user]`, every knob at its default.
    #[must_use]
    pub fn to_chat_request(&self) -> ChatRequest {
        ChatRequest::new(self.system_message.clone(), self.user_message.clone())
    }
}

/// A prompt could not be assembled. The orchestrator treats either case like any
/// other failed agent call: that faction Holds this tick.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromptError {
    /// The estimate exceeds the budget. The assembler fails fast rather than
    /// truncating: a clipped world view would mislead the model, a clipped schema
    /// would make it emit invalid output. Raising the budget is a config change.
    #[error(
        "assembled prompt is over the token budget: estimated {estimated_tokens} tokens > max \
         {max_tokens}; raise the agent prompt budget or shrink the world view"
    )]
    BudgetExceeded {
        /// The estimate that tripped the budget.
        estimated_tokens: u32,
        /// The configured maximum.
        max_tokens: u32,
    },
    /// The world view could not be serialised to JSON.
    #[error("world view is not serialisable to JSON: {0}")]
    ViewNotSerialisable(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimator_rounds_up_and_counts_characters() {
        let budget = PromptBudget::default();
        assert_eq!(budget.estimate_tokens(""), 0);
        assert_eq!(budget.estimate_tokens("a"), 1);
        assert_eq!(budget.estimate_tokens("abcd"), 1);
        assert_eq!(budget.estimate_tokens("abcde"), 2);
        // Characters, not bytes.
        assert_eq!(budget.estimate_tokens("éééé"), 1);
        let odd = PromptBudget {
            max_tokens: 1,
            chars_per_token: 0,
        };
        assert_eq!(odd.estimate_tokens("abcde"), 2);
    }

    #[test]
    fn zero_disables_the_budget() {
        assert!(PromptBudget::default().enforced());
        assert_eq!(PromptBudget::default().max_tokens, 8192);
        assert!(!PromptBudget::DISABLED.enforced());
        assert!(!PromptBudget::of(0).enforced());
    }
}
