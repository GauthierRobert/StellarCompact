//! Promotion / demotion and system addressing: ports of the Java
//! `PromotionServiceTest` and `SystemAddressTest`.

use std::collections::BTreeSet;

use stellar_engine::state::{FactionId, GameState, GameStatus, SystemId};
use stellar_galaxy::star::{GameSeed, StarId};
use stellar_orchestrator::promotion::{AddressError, PromotionService, SystemAddress};

const SEED: i64 = 0xC0_FFEE;

fn owner() -> FactionId {
    FactionId::new("alpha")
}

fn sys_for(star: i64) -> SystemId {
    SystemAddress::to_system_id(StarId::new(star))
}

fn empty_state() -> GameState {
    GameState::new(SEED, 0, GameStatus::Running, "small-default", 1)
}

fn service() -> PromotionService {
    PromotionService::new()
}

// --------------------------------------------------------- SystemAddressTest

#[test]
fn round_trips_across_the_full_64_bit_range() {
    for star in [
        0,
        1,
        -1,
        i64::MAX,
        i64::MIN,
        42,
        123_456_789,
        0x0123_4567_89AB_CDEF,
        -987_654_321,
    ] {
        let id = sys_for(star);
        assert_eq!(
            SystemAddress::to_star_id(&id),
            Ok(StarId::new(star)),
            "{star}"
        );
    }
}

#[test]
fn encoding_is_stable_and_prefixed() {
    assert_eq!(sys_for(42).as_str(), "sys-42");
    assert_eq!(SystemAddress::PREFIX, "sys-");
    assert_eq!(sys_for(42), sys_for(42));
    // The id is the star's unsigned 64-bit value, as the client prints it.
    assert_eq!(sys_for(-1).as_str(), "sys-18446744073709551615");
}

#[test]
fn rejects_foreign_ids() {
    let reject = |text: &str| SystemAddress::to_star_id(&SystemId::new(text));
    assert_eq!(
        reject("sysOwn"),
        Err(AddressError::MissingPrefix(SystemId::new("sysOwn")))
    );
    for body in [
        "sys-notanumber",
        "sys-",
        "sys--1",
        "sys-1.5",
        "sys- 1",
        "sys-18446744073709551616",
    ] {
        assert_eq!(
            reject(body),
            Err(AddressError::NotAStarId(SystemId::new(body))),
            "{body}"
        );
    }
    assert!(
        service()
            .promote(SEED, &SystemId::new("neutral-near-alpha"), &owner())
            .is_err()
    );
    assert!(
        service()
            .promote_into(empty_state(), &SystemId::new("home"), &owner())
            .is_err()
    );
}

// ------------------------------------------------------ PromotionServiceTest

#[test]
fn promote_is_deterministic_per_seed_and_id() {
    let id = sys_for(987_654_321);
    let a = service().promote(SEED, &id, &owner()).unwrap();
    assert_eq!(a, service().promote(SEED, &id, &owner()).unwrap());
    let roster_depends_on_seed = (SEED + 1..=SEED + 8)
        .any(|seed| service().promote(seed, &id, &owner()).unwrap().planets != a.planets);
    assert!(roster_depends_on_seed);
}

#[test]
fn materialisation_matches_the_galaxy_generator() {
    let star = StarId::new(123_456_789);
    let active = service()
        .promote(SEED, &SystemAddress::to_system_id(star), &owner())
        .unwrap();
    let source = stellar_galaxy::system::generate(GameSeed::new(SEED), star);

    assert_eq!(active.planets.len(), source.planet_count());
    assert_eq!(active.owner, Some(owner()));
    assert_eq!(active.loyalty, PromotionService::FOUNDING_LOYALTY);
    assert_eq!(active.population, 0);
    assert!(active.validate().is_ok());
    for (src, mat) in source.planets.iter().zip(&active.planets) {
        assert_eq!(
            mat.biome.name(),
            src.biome().name(),
            "biomes map one-to-one by name"
        );
        assert_eq!(i64::from(mat.slots_total), i64::from(src.total_slots()));
        assert!(mat.buildings.is_empty(), "promotion places no buildings");
        assert_eq!(mat.population, 0);
    }
}

#[test]
fn every_galaxy_biome_has_an_engine_counterpart() {
    // Sweep enough stars to meet every biome the generator can produce.
    let mut seen = BTreeSet::new();
    for star in 0..400 {
        let source = stellar_galaxy::system::generate(GameSeed::new(SEED), StarId::new(star));
        let active = service().promote(SEED, &sys_for(star), &owner()).unwrap();
        for (src, mat) in source.planets.iter().zip(&active.planets) {
            assert_eq!(mat.biome.name(), src.biome().name());
            seen.insert(src.biome().name());
        }
    }
    assert_eq!(
        seen.len(),
        stellar_galaxy::system::Biome::ALL.len(),
        "{seen:?}"
    );
}

#[test]
fn promote_into_inserts_the_system() {
    let id = sys_for(42);
    let before = empty_state();
    let after = service()
        .promote_into(before.clone(), &id, &owner())
        .unwrap();
    assert!(!before.systems.contains_key(&id));
    assert_eq!(
        after.systems.get(&id),
        Some(&service().promote(SEED, &id, &owner()).unwrap())
    );
}

#[test]
fn demote_removes_cleanly_and_round_trips_to_identical() {
    let id = sys_for(0x0123_4567_89AB_CDEF);
    let promoted = service()
        .promote_into(empty_state(), &id, &owner())
        .unwrap();
    let first = promoted.systems[&id].clone();
    let demoted = service().demote(promoted, &id);
    assert!(demoted.systems.is_empty(), "no orphan rows remain");
    let again = service().promote_into(demoted, &id, &owner()).unwrap();
    assert_eq!(again.systems[&id], first, "regenerable from the seed alone");
}

#[test]
fn demote_of_absent_system_is_a_no_op() {
    let state = empty_state();
    assert_eq!(service().demote(state.clone(), &sys_for(7)), state);
}

#[test]
fn demote_leaves_other_active_systems_untouched() {
    let (keep, drop) = (sys_for(11), sys_for(22));
    let state = service()
        .promote_into(empty_state(), &keep, &owner())
        .unwrap();
    let state = service().promote_into(state, &drop, &owner()).unwrap();
    assert_eq!(state.systems.len(), 2);
    let kept = state.systems[&keep].clone();
    let after = service().demote(state, &drop);
    assert_eq!(after.systems.len(), 1);
    assert_eq!(after.systems[&keep], kept);
}

#[test]
fn promoted_system_preserves_planet_orbit_order() {
    let star = StarId::new(555);
    let id = SystemAddress::to_system_id(star);
    let active = service().promote(SEED, &id, &owner()).unwrap();
    let source = stellar_galaxy::system::generate(GameSeed::new(SEED), star);
    for (src, mat) in source.planets.iter().zip(&active.planets) {
        assert_eq!(mat.id.as_str(), format!("{id}-p{}", src.orbit_index()));
    }
    let unique: BTreeSet<_> = active.planets.iter().map(|p| &p.id).collect();
    assert_eq!(unique.len(), active.planets.len());
    assert_eq!(active.id, id);
    assert_eq!(active.name, "System 555");
}
