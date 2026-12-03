//! The shared fixtures started as, byte for byte, the fixtures of the original
//! JVM engine's test suite; their canonical hashes were recorded there (see
//! `tests/fixtures/java_reference.txt`, lines `FIX_*`). The *state* fixtures
//! still hash to those JVM values. The *profile* fixtures do not: a balance
//! profile's canonical record has since grown the groups and knobs of the
//! mechanics the Java engine never had (`shipyard`, `trade`, `routes`,
//! `colonisation`, capture strength, militia, hold timers, ...), so their
//! pins below are Rust-golden — they change only when a profile field does.

use std::collections::BTreeMap;

use stellar_engine::hash::sha256_hex;
use stellar_engine::state::{BuildingType, ResourceBundle, TechProgress, TechStatus, TreatyType};
use stellar_engine::testkit::{resolve, validation};

#[test]
fn validation_fixtures_match_the_reference() {
    use validation::{alpha, beta};

    assert_eq!(
        sha256_hex(&validation::base_state()),
        "daf3859bab9b5209816d160c9b230a9ce7b36d64305de16ee304d676f84def3e"
    );
    assert_eq!(
        sha256_hex(&validation::base_state_at_war(beta(), alpha())),
        "a1f2bc1d39c44cc7dfdcaffdebe417e24ed5db52e5b8a43b3f4a3958ff55d63f"
    );
    assert_eq!(
        sha256_hex(&validation::base_state_with_explored(
            validation::sys_neutral()
        )),
        "9294f889b32486dfd15d9807f61141b56f53078cfb5f2ee727a7f7ecaa3da0ea"
    );
    let offer = validation::offer_to(validation::offer_1(), beta(), beta(), 3);
    assert_eq!(
        sha256_hex(&validation::base_state_with_offer(offer)),
        "e1ed9113c9959b8b1ec7756254f5d1405fe4dd72209e51715daec4c010501637"
    );
    let drive = validation::tech_drive();
    let custom = validation::base_state_with(
        vec![validation::active_treaty(
            TreatyType::NonAggression,
            alpha(),
            beta(),
        )],
        ResourceBundle::new(1.0, 2.0, 3.0, 4.0, 5.0),
        BTreeMap::from([(
            drive.clone(),
            TechProgress::new(drive, TechStatus::Unlocked, 0),
        )]),
        vec![validation::active_building(0, BuildingType::Mine)],
    );
    assert_eq!(
        sha256_hex(&custom),
        "14d54912b6da671c1c0d731dbc92e49382c47cbed019d1bca6ea03996af3e955"
    );
    assert_eq!(
        sha256_hex(&validation::proposed_treaty(
            TreatyType::Alliance,
            alpha(),
            beta()
        )),
        "4708470fb02aafcab4199abf8995d4e2d75f8749ada9de6426f3ffc0cea6c396"
    );
    assert_eq!(
        sha256_hex(&validation::profile()),
        "5258eba3d110eb8a9d4b54b86b6814295dd0a5868898f9f1b89602134c2386b0"
    );
}

#[test]
fn resolve_fixtures_match_the_reference() {
    assert_eq!(
        sha256_hex(&resolve::base_state()),
        "e3c2e9112d8a2b33a16312a715ac40b0a4f8060b9012dac07fe60d90b99de7a8"
    );
    assert_eq!(
        sha256_hex(&resolve::profile()),
        "07026370a1339921c8de6a8c57cabc20b45d63e970fce4ddcdd40a2af6e359f2"
    );
    assert_eq!(
        sha256_hex(&resolve::combat_profile()),
        "2b15d988fa0a1bd883d824753341117b12c62b9a02f20271e57c4106d419b9f2"
    );
    assert_eq!(
        sha256_hex(&resolve::diplomacy_profile()),
        "83619fc830d634b12cfbe7b4aba117c8df1d544ccf9d289422abfb16d1d225cb"
    );
}

#[test]
fn fixture_states_satisfy_their_invariants() {
    assert_eq!(validation::base_state().validate(), Ok(()));
    assert_eq!(resolve::base_state().validate(), Ok(()));
    assert_eq!(
        stellar_engine::testkit::samples::game_state().validate(),
        Ok(())
    );
}
