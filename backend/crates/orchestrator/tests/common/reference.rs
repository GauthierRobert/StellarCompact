//! Loader for the JVM reference matches (`fixtures/*.jsonl.gz`), produced by
//! `fixtures/OrchestratorReferenceDump.java` from the original Java orchestrator.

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
