//! Season aggregation: a deterministic leaderboard folded from per-match
//! standings, feeding the same seat gate as single-match progression.

use stellar_engine::config::{self, BalanceProfile, Progression};
use stellar_engine::progression::{self, GalaxySizeClass, StandingRecord};
use stellar_engine::season::{self, Season, SeasonStanding};
use stellar_engine::state::{FactionId, ResourceBundle};
use stellar_engine::testkit::resolve::{alpha, beta, gamma, profile as base_profile};

// ---- profile builder (season + progression blocks are what matter) ----------

fn profile(
    name: &str,
    size_class: &str,
    seat_threshold: f64,
    win_grants_seat: bool,
    season: config::Season,
) -> BalanceProfile {
    let mut profile = base_profile();
    profile.name = name.to_owned();
    profile.progression = Progression::new(
        size_class,
        seat_threshold,
        win_grants_seat,
        0.5,
        ResourceBundle::new(100.0, 100.0, 50.0, 10.0, 0.0),
    );
    profile.season = season;
    profile
}

/// A SMALL funnel profile whose season sums raw match scores (default weights).
fn small_sum_profile() -> BalanceProfile {
    profile("small-sum", "SMALL", 0.0, false, config::Season::default())
}

/// A LARGE profile gating entry at `threshold` under the given season block.
fn large_profile(threshold: f64, win_grants_seat: bool, season: config::Season) -> BalanceProfile {
    profile("large-test", "LARGE", threshold, win_grants_seat, season)
}

fn standing(
    faction: FactionId,
    name: &str,
    score: f64,
    reputation: f64,
    placement: i32,
    match_size: i32,
) -> StandingRecord {
    StandingRecord::new(
        faction,
        name,
        GalaxySizeClass::Small,
        score,
        reputation,
        placement,
        match_size,
    )
    .unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn size(board: &[SeasonStanding]) -> i32 {
    i32::try_from(board.len()).unwrap()
}

// ---- 1. aggregation produces a deterministic season ranking -----------------

#[test]
fn season_ranks_sovereigns_by_aggregate_score() {
    // alpha: 30 + 10 + 50 = 90 ; beta: 40 + 45 + 20 = 105 ; gamma: 5 + 60 = 65
    let standings = vec![
        standing(alpha(), "Alpha", 30.0, 10.0, 2, 3),
        standing(beta(), "Beta", 40.0, 12.0, 1, 3),
        standing(gamma(), "Gamma", 5.0, 3.0, 3, 3),
        standing(alpha(), "Alpha", 10.0, 8.0, 3, 3),
        standing(beta(), "Beta", 45.0, 20.0, 1, 3),
        standing(gamma(), "Gamma", 60.0, 30.0, 1, 2),
        standing(alpha(), "Alpha", 50.0, 15.0, 1, 2),
        standing(beta(), "Beta", 20.0, 5.0, 2, 2),
    ];

    let board = season::aggregate(&standings, &small_sum_profile()).unwrap();

    assert_eq!(board.len(), 3);
    assert_eq!(board[0].faction, beta());
    assert!(close(board[0].aggregate_score, 105.0));
    assert_eq!(board[0].season_rank, 1);

    assert_eq!(board[1].faction, alpha());
    assert!(close(board[1].aggregate_score, 90.0));
    assert_eq!(board[1].season_rank, 2);

    assert_eq!(board[2].faction, gamma());
    assert!(close(board[2].aggregate_score, 65.0));
    assert_eq!(board[2].season_rank, 3);

    let top = &board[0];
    assert_eq!(top.matches_played, 3);
    assert_eq!(top.wins, 2);
    assert_eq!(top.best_placement, 1);
    assert!(close(top.best_reputation, 20.0));
    assert!(top.won_any());
    assert!(board[2].won_any());
}

#[test]
fn ties_break_stably_by_faction_id() {
    let standings = vec![
        standing(beta(), "Beta", 50.0, 1.0, 1, 2),
        standing(alpha(), "Alpha", 50.0, 1.0, 1, 2),
    ];
    let board = season::aggregate(&standings, &small_sum_profile()).unwrap();
    assert!(close(board[0].aggregate_score, 50.0));
    assert!(close(board[1].aggregate_score, 50.0));
    assert_eq!(board[0].faction, alpha(), "tie -> faction id ascending");
    assert_eq!(board[1].faction, beta());
}

#[test]
fn aggregation_is_reproducible_regardless_of_input_order() {
    let base = vec![
        standing(alpha(), "Alpha", 30.0, 10.0, 2, 3),
        standing(beta(), "Beta", 40.0, 12.0, 1, 3),
        standing(gamma(), "Gamma", 5.0, 3.0, 3, 3),
        standing(alpha(), "Alpha", 60.0, 8.0, 1, 3),
        standing(beta(), "Beta", 45.0, 20.0, 1, 3),
    ];
    let p = small_sum_profile();
    let first = season::aggregate(&base, &p).unwrap();

    let mut shuffled = base;
    shuffled.reverse();
    let second = season::aggregate(&shuffled, &p).unwrap();

    assert_eq!(first, second);
}

#[test]
fn win_and_participation_bonuses_are_config_weighted() {
    let p = profile(
        "weighted",
        "SMALL",
        0.0,
        false,
        config::Season::new(0.5, 100.0, 5.0, 1),
    );

    // alpha: scores 10+10=20, 0 wins, 2 matches -> 0.5*20 + 0 + 5*2 = 20
    // beta : score 30, 1 win, 1 match           -> 0.5*30 + 100 + 5*1 = 120
    let standings = vec![
        standing(alpha(), "Alpha", 10.0, 1.0, 2, 3),
        standing(alpha(), "Alpha", 10.0, 1.0, 2, 3),
        standing(beta(), "Beta", 30.0, 1.0, 1, 3),
    ];

    let board = season::aggregate(&standings, &p).unwrap();
    assert_eq!(board[0].faction, beta());
    assert!(close(board[0].aggregate_score, 120.0));
    assert_eq!(board[1].faction, alpha());
    assert!(close(board[1].aggregate_score, 20.0));
}

// ---- 2. the season aggregate feeds the progression seat gate ----------------

#[test]
fn season_aggregate_gates_large_galaxy_entry() {
    let standings = vec![
        standing(alpha(), "Alpha", 60.0, 10.0, 1, 2),
        standing(beta(), "Beta", 20.0, 5.0, 2, 2),
    ];
    let board = season::aggregate(&standings, &small_sum_profile()).unwrap();
    let (first, second) = (&board[0], &board[1]);

    let large = large_profile(40.0, false, config::Season::default());

    assert!(
        season::admits(first, size(&board), &large).unwrap(),
        "Sovereign whose season aggregate clears the threshold is admitted"
    );
    assert!(
        !season::admits(second, size(&board), &large).unwrap(),
        "Sovereign below the season threshold is denied a large-galaxy seat"
    );

    let projected = season::to_standing_record(first, size(&board)).unwrap();
    assert!(close(projected.score, 60.0));
    assert!(
        progression::admits(&projected, &large),
        "season aggregate reuses the progression gate, not a fork"
    );
}

#[test]
fn min_matches_for_seat_holds_back_thin_campaigns() {
    let standings = vec![
        standing(beta(), "Beta", 1000.0, 10.0, 1, 4),
        standing(alpha(), "Alpha", 30.0, 5.0, 1, 4),
        standing(alpha(), "Alpha", 30.0, 5.0, 1, 4),
    ];
    let board = season::aggregate(&standings, &small_sum_profile()).unwrap();
    let thin = board.iter().find(|s| s.faction == beta()).unwrap();
    let steady = board.iter().find(|s| s.faction == alpha()).unwrap();

    let large = large_profile(0.0, false, config::Season::new(1.0, 0.0, 0.0, 2));
    assert_eq!(thin.matches_played, 1);
    assert_eq!(steady.matches_played, 2);
    assert!(
        !season::admits(thin, size(&board), &large).unwrap(),
        "a single-match Sovereign is held below the seat when the season demands >= 2"
    );
    assert!(
        season::admits(steady, size(&board), &large).unwrap(),
        "a Sovereign with enough plays clears the gate"
    );
}

#[test]
fn win_grants_seat_honours_season_winner_through_projection() {
    let standings = vec![
        standing(alpha(), "Alpha", 10.0, 2.0, 1, 3),
        standing(beta(), "Beta", 5.0, 1.0, 2, 3),
    ];
    let board = season::aggregate(&standings, &small_sum_profile()).unwrap();
    let winner = &board[0];

    let large = large_profile(1_000_000.0, true, config::Season::default());
    assert!(
        season::admits(winner, size(&board), &large).unwrap(),
        "season winner earns a seat regardless of the score threshold"
    );

    let strict = large_profile(1_000_000.0, false, config::Season::default());
    assert!(
        !season::admits(winner, size(&board), &strict).unwrap(),
        "without winGrantsSeat the impossible threshold denies even the winner"
    );
}

// ---- 3. the Season model ----------------------------------------------------

#[test]
fn season_model_accumulates_matches_and_derives_leaderboard() {
    let season = Season::open("season-2026-q2")
        .unwrap()
        .with_match([
            standing(alpha(), "Alpha", 30.0, 10.0, 1, 2),
            standing(beta(), "Beta", 20.0, 5.0, 2, 2),
        ])
        .with_match([
            standing(beta(), "Beta", 80.0, 9.0, 1, 2),
            standing(alpha(), "Alpha", 15.0, 4.0, 2, 2),
        ]);

    assert_eq!(season.match_standings.len(), 4);

    let board = season.leaderboard(&small_sum_profile()).unwrap();
    assert_eq!(board[0].faction, beta());
    assert!(close(board[0].aggregate_score, 100.0));
    assert_eq!(board[1].faction, alpha());
    assert!(close(board[1].aggregate_score, 45.0));

    assert!(Season::open("x").unwrap().match_standings.is_empty());
}

#[test]
fn season_owns_its_match_standings() {
    // Java pins defensive copying; in Rust the season owns its Vec by value, so
    // the source cannot alias it. A blank id is still rejected.
    let input = vec![standing(alpha(), "Alpha", 10.0, 1.0, 1, 1)];
    let season = Season::new("s", input.clone()).unwrap();
    drop(input);
    assert_eq!(season.match_standings.len(), 1);
    assert!(Season::open(" ").is_err());
}
