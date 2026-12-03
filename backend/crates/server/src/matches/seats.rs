//! Seat types and how a seat becomes a live [`SeatHandle`].

use std::sync::Arc;

use stellar_agent::{
    chat::{AgentConfig, ChatModelRegistry, ModelTier},
    parse::AgentResponseParser,
    prompt::{PromptAssembler, SovereignConfig},
    validate::{ActionValidationLoop, LoopOptions},
};
use stellar_engine::state::FactionId;
use stellar_orchestrator::{AggressiveScriptedSovereign, LlmSeat, ScriptedSovereign, SeatHandle};
use tokio::sync::Semaphore;

use super::store::FactionConfig;
use crate::config::{AgentSettings, ConfigError};

/// Who plays a seat. A closed whitelist: nothing else can be requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SeatType {
    /// The deterministic builder bot (the default for every seat).
    Scripted,
    /// The deterministic warmonger bot.
    Aggressive,
    /// A language model behind the provider-neutral agent runtime.
    Llm,
}

impl SeatType {
    /// Every seat type, in documentation order.
    pub const ALL: [Self; 3] = [Self::Scripted, Self::Aggressive, Self::Llm];

    /// The wire name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Scripted => "SCRIPTED",
            Self::Aggressive => "AGGRESSIVE",
            Self::Llm => "LLM",
        }
    }

    /// Parses a wire name (case-insensitive, surrounding whitespace ignored).
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL
            .into_iter()
            .find(|seat| seat.name().eq_ignore_ascii_case(name))
    }
}

/// Validates a requested seat list against the (clamped) faction count.
///
/// An empty list means "unspecified": every seat is [`SeatType::Scripted`].
///
/// # Errors
/// A client-facing message naming the allowed values, or the length mismatch.
pub fn parse_seats(requested: &[String], faction_count: usize) -> Result<Vec<SeatType>, String> {
    if requested.is_empty() {
        return Ok(vec![SeatType::Scripted; faction_count]);
    }
    if requested.len() != faction_count {
        return Err(format!(
            "seats length ({}) must equal the (clamped) factionCount ({faction_count})",
            requested.len()
        ));
    }
    requested
        .iter()
        .map(|raw| {
            SeatType::from_name(raw).ok_or_else(|| {
                // Echo at most a short, printable excerpt of the client's value.
                let shown: String = raw.chars().filter(|c| !c.is_control()).take(32).collect();
                format!("unknown seat type: {shown} (allowed: [SCRIPTED, AGGRESSIVE, LLM])")
            })
        })
        .collect()
}

/// The shared model runtime of every LLM seat: one connection pool, one concurrency limit.
#[derive(Debug, Clone)]
pub struct AgentRuntime {
    models: Arc<ChatModelRegistry>,
    assembler: Arc<PromptAssembler>,
    validation: Arc<ActionValidationLoop>,
    config: Arc<AgentConfig>,
}

impl AgentRuntime {
    /// Builds the runtime from `agent.*` settings. No network I/O happens here: an
    /// unreachable provider only makes its seats Hold.
    ///
    /// # Errors
    /// [`ConfigError::Invalid`] when the agent configuration is unusable.
    pub fn from_settings(settings: &AgentSettings) -> Result<Self, ConfigError> {
        let config = settings.agent_config()?;
        let models = ChatModelRegistry::from_config(&config)
            .map_err(|e| ConfigError::Invalid(format!("agent: {e}")))?;
        Ok(Self::with_models(Arc::new(models), config))
    }

    /// A runtime over an explicit registry (tests, custom providers); `config` supplies the
    /// prompt budget and loop options.
    #[must_use]
    pub fn with_models(models: Arc<ChatModelRegistry>, config: AgentConfig) -> Self {
        Self {
            models,
            assembler: Arc::new(PromptAssembler::from_config(&config)),
            validation: Arc::new(
                ActionValidationLoop::new(AgentResponseParser::new())
                    .with_options(LoopOptions::from_config(&config)),
            ),
            config: Arc::new(config),
        }
    }

    /// The model registry.
    #[must_use]
    pub fn models(&self) -> &Arc<ChatModelRegistry> {
        &self.models
    }

    /// The configuration the runtime was built from.
    #[must_use]
    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    /// Stops queued model calls (graceful shutdown).
    pub fn shutdown(&self) {
        self.models.shutdown();
    }
}

/// The Sovereign configuration stored for a seat (defaults when it has none).
#[must_use]
pub fn sovereign_config(
    stored: Option<&FactionConfig>,
    default_tier: ModelTier,
) -> SovereignConfig {
    let Some(stored) = stored else {
        return SovereignConfig::default().with_model_tier(default_tier);
    };
    let strings = |value: &serde_json::Value| -> Vec<String> {
        value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    SovereignConfig::new(
        &stored.persona,
        strings(&stored.goals),
        strings(&stored.hard_constraints),
    )
    .with_model_tier(stored.model_tier.parse().unwrap_or(default_tier))
}

/// Builds the live seat for `faction`. `match_gate` is the match's model-call budget
/// (`agent.max_concurrency_per_match`), shared by all its model seats.
#[must_use]
pub fn build_seat(
    faction: &FactionId,
    seat_type: SeatType,
    stored: Option<&FactionConfig>,
    runtime: &AgentRuntime,
    match_gate: &Arc<Semaphore>,
) -> SeatHandle {
    match seat_type {
        SeatType::Scripted => SeatHandle::scripted(ScriptedSovereign::new(faction.clone())),
        SeatType::Aggressive => {
            SeatHandle::scripted(AggressiveScriptedSovereign::new(faction.clone()))
        }
        SeatType::Llm => {
            let config = sovereign_config(stored, runtime.models.default_tier());
            SeatHandle::new(
                LlmSeat::new(
                    faction.clone(),
                    config,
                    None,
                    Arc::clone(&runtime.models),
                    Arc::clone(&runtime.assembler),
                    Arc::clone(&runtime.validation),
                )
                .with_match_gate(Arc::clone(match_gate)),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn empty_means_all_scripted() {
        assert_eq!(parse_seats(&[], 3), Ok(vec![SeatType::Scripted; 3]));
    }

    #[test]
    fn names_are_case_insensitive_and_closed() {
        assert_eq!(
            parse_seats(&strings(&["scripted", " Aggressive ", "LLM"]), 3),
            Ok(vec![
                SeatType::Scripted,
                SeatType::Aggressive,
                SeatType::Llm
            ])
        );
        assert_eq!(
            parse_seats(&strings(&["SCRIPTED", "HUMAN"]), 2),
            Err("unknown seat type: HUMAN (allowed: [SCRIPTED, AGGRESSIVE, LLM])".to_owned())
        );
    }

    #[test]
    fn length_must_match_the_clamped_faction_count() {
        assert_eq!(
            parse_seats(&strings(&["SCRIPTED"]), 2),
            Err("seats length (1) must equal the (clamped) factionCount (2)".to_owned())
        );
    }

    #[test]
    fn an_unreachable_provider_does_not_fail_runtime_construction() {
        let settings = AgentSettings {
            base_url: "http://127.0.0.1:9".to_owned(),
            ..AgentSettings::default()
        };
        let runtime = AgentRuntime::from_settings(&settings).expect("no I/O at build time");
        assert_eq!(runtime.models().default_tier(), ModelTier::Small);
    }
}
