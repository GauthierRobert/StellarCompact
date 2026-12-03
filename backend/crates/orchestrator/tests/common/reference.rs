//! Loader for the JVM reference matches (`fixtures/*.jsonl.gz`), produced by
//! `fixtures/OrchestratorReferenceDump.java` from the original Java orchestrator,
//! and for the Rust-golden sidecars (`fixtures/*.rust_golden.txt`) that pin what
//! the same recorded inputs produce now. See `fixtures/README.md`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::SubmittedAction;
use stellar_engine::state::{FactionId, GameState, SystemId};
use stellar_orchestrator::sovereign::{
    AggressiveScriptedSovereign, PlanMemory, ScriptedSovereign, Sovereign,
};
use stellar_orchestrator::view::SystemAdjacency;

/// Every reference scenario, by file stem.
pub const SCENARIOS: [&str; 7] = [
    "galaxy2_scripted",
    "galaxy2_scripted_vs_aggressive",
    "galaxy3_scripted",
    "frontier3_scripted",
    "frontier4_mixed",
    "frontier3_mixed",
    "duel_aggressive",
];

#[derive(Debug, Deserialize)]
pub struct BotSpec {
    pub faction: FactionId,
    pub kind: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Header {
    pub name: String,
    pub profile: String,
    pub max_ticks: usize,
    pub bots: Vec<BotSpec>,
    /// The `addLane(a, b, lengthTicks)` calls, in order.
    pub lanes: Vec<(SystemId, SystemId, i32)>,
    pub adjacency: BTreeMap<SystemId, Vec<SystemId>>,
    pub initial_state: GameState,
}

#[derive(Debug, Deserialize)]
pub struct SeatLine {
    pub faction: FactionId,
    pub view: Value,
    pub response: Value,
    pub plan: Option<PlanMemory>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TickLine {
    pub tick: i64,
    /// The pre-tick snapshot the bots perceived.
    pub state: GameState,
    pub seats: Vec<SeatLine>,
    pub batch: Vec<SubmittedAction>,
    pub state_hash: String,
    pub events: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct End {
    pub outcome: String,
    pub tick_count: usize,
    pub final_state: GameState,
    pub final_state_hash: String,
}

#[derive(Debug)]
pub struct Reference {
    pub header: Header,
    pub ticks: Vec<TickLine>,
    pub end: End,
}

impl Reference {
    pub fn load(name: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(format!("{name}.jsonl.gz"));
        let file = std::fs::File::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let mut text = String::new();
        flate2::read::GzDecoder::new(file)
            .read_to_string(&mut text)
            .expect("gunzip reference");
        let mut lines = text.lines();
        let header: Header = parse(lines.next().expect("header line"));
        let mut ticks = Vec::new();
        let mut end = None;
        for line in lines {
            let value: Value = serde_json::from_str(line).expect("reference line is JSON");
            match value["kind"].as_str() {
                Some("tick") => ticks.push(serde_json::from_value(value).expect("tick line")),
                Some("end") => end = Some(serde_json::from_value(value).expect("end line")),
                other => panic!("unexpected reference line kind {other:?}"),
            }
        }
        assert_eq!(header.name, name);
        Self {
            header,
            ticks,
            end: end.expect("end line"),
        }
    }

    pub fn profile(&self) -> BalanceProfile {
        BalanceProfile::embedded(&self.header.profile).expect("embedded profile")
    }

    /// The lane network, rebuilt with the same `add_lane` calls in the same order.
    pub fn network(&self) -> LaneNetwork {
        self.header
            .lanes
            .iter()
            .fold(LaneNetwork::builder(), |builder, (a, b, len)| {
                builder
                    .add_lane(a.clone(), b.clone(), *len)
                    .expect("reference lane is valid")
            })
            .build()
    }

    pub fn adjacency(&self) -> SystemAdjacency {
        SystemAdjacency::of(self.header.adjacency.clone())
    }

    /// Fresh bots, in header (seat) order.
    pub fn bots(&self) -> Vec<Box<dyn Sovereign>> {
        self.header.bots.iter().map(bot).collect()
    }
}

pub fn bot(spec: &BotSpec) -> Box<dyn Sovereign> {
    match spec.kind.as_str() {
        "scripted" => Box::new(ScriptedSovereign::new(spec.faction.clone())),
        "aggressive" => Box::new(AggressiveScriptedSovereign::new(spec.faction.clone())),
        other => panic!("unknown bot kind {other}"),
    }
}

fn parse<T: serde::de::DeserializeOwned>(line: &str) -> T {
    let value: Value = serde_json::from_str(line).expect("reference line is JSON");
    serde_json::from_value(value).expect("reference line has the expected shape")
}

// ------------------------------------------------------------- Rust golden

/// One resolved tick, as pinned in a Rust-golden sidecar (and as computed from
/// a JVM reference line, for comparison).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoldenTick {
    pub tick: i64,
    /// Canonical SHA-256 of the resolved state.
    pub state_hash: String,
    /// Digest of the validated batch.
    pub batch: String,
    /// Digest of the tick's public events.
    pub events: String,
}

/// What a recorded scenario's inputs (initial state, lanes, bots, tick budget)
/// produce with the current bots, validator and resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustGolden {
    pub ticks: Vec<GoldenTick>,
    pub outcome: String,
    pub final_state_hash: String,
}

/// A short digest of anything serialisable (batches and event lists).
pub fn digest<T: serde::Serialize + ?Sized>(value: &T) -> String {
    let json = serde_json::to_string(value).expect("serialisable");
    let mut hex = stellar_engine::hash::sha256_hex(&json);
    hex.truncate(16);
    hex
}

pub fn bless_requested() -> bool {
    std::env::var_os("BLESS").is_some_and(|v| !v.is_empty() && v != "0")
}

impl RustGolden {
    fn path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(format!("{name}.rust_golden.txt"))
    }

    /// What the JVM recorded for the same scenario, in the sidecar's terms.
    pub fn of_jvm(reference: &Reference) -> Self {
        Self {
            ticks: reference
                .ticks
                .iter()
                .map(|line| GoldenTick {
                    tick: line.tick,
                    state_hash: line.state_hash.clone(),
                    batch: digest(&line.batch),
                    events: digest(&line.events),
                })
                .collect(),
            outcome: reference.end.outcome.clone(),
            final_state_hash: reference.end.final_state_hash.clone(),
        }
    }

    pub fn load(name: &str) -> Self {
        let path = Self::path(name);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "{}: {e} (run the jvm_parity tests with BLESS=1 to create it)",
                path.display()
            )
        });
        let mut ticks = Vec::new();
        let mut end = None;
        for line in text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
        {
            let fields: Vec<&str> = line.split(' ').collect();
            match fields.as_slice() {
                ["tick", tick, state_hash, batch, events] => ticks.push(GoldenTick {
                    tick: tick.parse().expect("tick number"),
                    state_hash: (*state_hash).to_owned(),
                    batch: (*batch).to_owned(),
                    events: (*events).to_owned(),
                }),
                ["end", outcome, final_state_hash] => {
                    end = Some(((*outcome).to_owned(), (*final_state_hash).to_owned()));
                }
                other => panic!("{}: unexpected line {other:?}", path.display()),
            }
        }
        let (outcome, final_state_hash) = end.expect("end line");
        Self {
            ticks,
            outcome,
            final_state_hash,
        }
    }

    /// Writes the sidecar and returns the one-line parity summary against the
    /// JVM recording.
    pub fn bless(&self, name: &str, reference: &Reference) -> String {
        let jvm = Self::of_jvm(reference);
        let summary = self.parity_summary(&jvm);
        let mut text = format!(
            "# Rust-golden results of the recorded inputs of {name}.jsonl.gz (see README.md).\n\
             # Re-bless with: BLESS=1 cargo test -p stellar-orchestrator --test jvm_parity\n\
             # vs JVM: {summary}\n\
             # tick <n> <state sha256> <batch digest> <events digest>\n"
        );
        for t in &self.ticks {
            text.push_str(&format!(
                "tick {} {} {} {}\n",
                t.tick, t.state_hash, t.batch, t.events
            ));
        }
        text.push_str(&format!("end {} {}\n", self.outcome, self.final_state_hash));
        std::fs::write(Self::path(name), text).expect("write sidecar");
        summary
    }

    /// "N of M ticks JVM-exact; first divergence at tick T in [...]".
    pub fn parity_summary(&self, jvm: &Self) -> String {
        let exact = self
            .ticks
            .iter()
            .zip(&jvm.ticks)
            .take_while(|(ours, theirs)| ours == theirs)
            .count();
        let first = self.ticks.iter().zip(&jvm.ticks).nth(exact).map_or_else(
            || "none within the common ticks".to_owned(),
            |(ours, theirs)| {
                let mut what = Vec::new();
                if ours.batch != theirs.batch {
                    what.push("batch");
                }
                if ours.events != theirs.events {
                    what.push("events");
                }
                if ours.state_hash != theirs.state_hash {
                    what.push("state hash");
                }
                format!("tick {} in [{}]", ours.tick, what.join(", "))
            },
        );
        format!(
            "{exact} of {} JVM ticks reproduced exactly; first divergence: {first}; \
             JVM ran {} ticks to {}, Rust runs {} ticks to {}",
            jvm.ticks.len(),
            jvm.ticks.len(),
            jvm.outcome,
            self.ticks.len(),
            self.outcome
        )
    }
}
