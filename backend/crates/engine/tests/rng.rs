//! Seeded RNG: golden sequences shared with the original JVM engine, plus the
//! statistical/shape properties the rules rely on.

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use stellar_engine::compat::double_to_string;
use stellar_engine::rng::{self, DeterministicRng, RngError, SaltDomain};

const SEED: i64 = 0x0123_4567_89AB_CDEF;
const TICK: i64 = 7;
const BATTLE: i64 = 42;

const PROPERTY_SEED: i64 = 0xABCD_EF01_2345_6789_u64.cast_signed();

fn golden_rng() -> DeterministicRng {
    rng::rng(SEED, TICK, SaltDomain::Combat, BATTLE)
}

fn longs(rng: &mut DeterministicRng, n: usize) -> Vec<i64> {
    (0..n).map(|_| rng.next_long()).collect()
}

// ---- golden sequences ----

#[test]
fn derived_seed_and_salts_are_golden() {
    assert_eq!(
        rng::derive_for(SEED, TICK, SaltDomain::Combat, BATTLE),
        -8_243_800_925_824_656_221
    );
    assert_eq!(SaltDomain::Combat.salt(BATTLE), 6_344_424_578_226_636_946);
    assert_eq!(
        SaltDomain::Espionage.salt_str("op-omega"),
        -1_749_494_118_225_809_640
    );
    assert_eq!(
        rng::derive(SEED, TICK, SaltDomain::Combat.salt(BATTLE)),
        rng::derive_for(SEED, TICK, SaltDomain::Combat, BATTLE)
    );
}

#[test]
fn next_long_stream_is_golden() {
    assert_eq!(
        longs(&mut golden_rng(), 8),
        [
            -4_962_272_454_591_951_932,
            4_242_014_577_349_865_135,
            6_256_270_439_307_340_287,
            -2_040_857_705_179_847_881,
            3_713_115_842_709_432_122,
            -1_511_657_905_734_095_737,
            1_234_403_013_987_929_230,
            -2_959_415_954_543_086_673,
        ]
    );
}

#[test]
fn bounded_int_stream_is_golden() {
    let mut rng = golden_rng();
    let draws: Vec<i32> = (0..8).map(|_| rng.next_int_below(100).unwrap()).collect();
    assert_eq!(draws, [73, 22, 33, 88, 20, 91, 6, 83]);
}

#[test]
fn double_and_range_draws_are_golden() {
    let mut rng = golden_rng();
    assert_eq!(
        rng.next_double().to_bits(),
        0.730_994_671_213_321_4_f64.to_bits()
    );
    let variance = rng.next_in_range(0.85, 1.15).unwrap();
    assert_eq!(variance.to_bits(), 0.918_988_021_307_168_5_f64.to_bits());
}

/// Every draw shape, interleaved on one generator, recorded from the JVM engine.
#[test]
fn mixed_draws_match_the_reference_stream() {
    let mut rng = golden_rng();
    let a: Vec<i64> = (0..6)
        .map(|_| rng.next_long_below(1_000_000_007).unwrap())
        .collect();
    assert_eq!(
        a,
        [
            726_299_016,
            655_763_306,
            513_447_522,
            688_499_964,
            717_621_410,
            429_853_536
        ]
    );
    let b: Vec<i32> = (0..6).map(|_| rng.next_int()).collect();
    assert_eq!(
        b,
        [
            287_406_848,
            -689_042_722,
            -715_669_990,
            -696_030_899,
            -1_450_776_555,
            886_717_417
        ]
    );
    let c: Vec<i32> = (0..6)
        .map(|_| rng.next_int_below(i32::MAX).unwrap())
        .collect();
    assert_eq!(
        c,
        [
            1_196_649_660,
            531_492_513,
            717_992_281,
            1_584_598_477,
            1_735_659_234,
            393_445_790
        ]
    );
    let d: Vec<i64> = (0..6)
        .map(|_| rng.next_long_below(i64::MAX - 5).unwrap())
        .collect();
    assert_eq!(
        d,
        [
            7_325_168_905_136_719_709,
            3_505_881_548_353_308_367,
            1_536_181_258_224_639_285,
            3_374_828_260_508_549_374,
            8_094_880_073_327_472_116,
            6_056_012_587_154_915_354,
        ]
    );
    let e: Vec<i32> = (0..6).map(|_| rng.next_int_below(3).unwrap()).collect();
    assert_eq!(e, [2, 0, 1, 0, 1, 1]);
}

#[test]
fn salts_and_mixers_match_the_reference() {
    let expected: [(SaltDomain, i64, i64); 6] = [
        (
            SaltDomain::Combat,
            -2_551_791_699_917_648_524,
            3_592_760_625_129_459_927,
        ),
        (
            SaltDomain::Interception,
            393_693_500_388_320_112,
            5_923_554_597_517_827_165,
        ),
        (
            SaltDomain::Espionage,
            6_807_662_222_116_971_366,
            677_735_881_059_301_224,
        ),
        (
            SaltDomain::Raid,
            -8_220_699_233_012_653_816,
            -7_072_427_033_974_319_756,
        ),
        (
            SaltDomain::MarketTiebreak,
            7_135_598_239_180_730_625,
            7_643_075_223_100_272_836,
        ),
        (
            SaltDomain::Event,
            8_992_882_768_277_158_169,
            -4_806_810_003_058_469_893,
        ),
    ];
    // `Attrition` was added after the reference vectors; its tag is pinned below.
    assert_eq!(SaltDomain::ALL.len(), expected.len() + 1);
    assert_eq!(SaltDomain::Attrition.domain_tag(), 0x3D85_B2E6_7A1F_C049);
    for (domain, numeric, text) in expected {
        assert_eq!(domain.salt(7), numeric, "{domain:?} numeric salt");
        // Non-ASCII, including a character outside the BMP (two UTF-16 units).
        assert_eq!(domain.salt_str("clé-π-𝔘"), text, "{domain:?} string salt");
    }
    assert_eq!(SaltDomain::hash_string(""), -780_787_492_076_525_413);
    assert_eq!(rng::mix(-1), -5_417_735_806_833_148_549);
    assert_eq!(rng::derive(-5, i64::MIN, 99), 6_101_480_563_431_076_215);
}

// ---- properties ----

#[test]
fn same_triple_gives_identical_streams() {
    let mut a = rng::rng(PROPERTY_SEED, 3, SaltDomain::Combat, 11);
    let mut b = rng::rng(PROPERTY_SEED, 3, SaltDomain::Combat, 11);
    assert_eq!(longs(&mut a, 64), longs(&mut b, 64));
}

#[test]
fn any_change_to_the_triple_diverges() {
    let base = longs(&mut rng::rng(PROPERTY_SEED, 3, SaltDomain::Combat, 11), 16);
    let variants = [
        rng::rng(PROPERTY_SEED, 3, SaltDomain::Combat, 12),
        rng::rng(PROPERTY_SEED, 3, SaltDomain::Espionage, 11),
        rng::rng(PROPERTY_SEED, 4, SaltDomain::Combat, 11),
        rng::rng(PROPERTY_SEED + 1, 3, SaltDomain::Combat, 11),
    ];
    for mut variant in variants {
        assert_ne!(longs(&mut variant, 16), base);
    }
}

#[test]
fn neighbouring_ticks_and_keys_do_not_collide() {
    let mut firsts = BTreeSet::new();
    for tick in 0..64 {
        for key in 0..64 {
            firsts.insert(rng::rng(PROPERTY_SEED, tick, SaltDomain::Combat, key).next_long());
        }
    }
    assert_eq!(firsts.len(), 64 * 64);
}

#[test]
fn bounded_ints_stay_in_range_and_reject_bad_bounds() {
    let mut rng = DeterministicRng::from_seed(PROPERTY_SEED);
    let mut seen = [false; 6];
    for _ in 0..10_000 {
        let v = rng.next_int_below(6).unwrap();
        assert!((0..6).contains(&v));
        seen[usize::try_from(v).unwrap()] = true;
    }
    assert!(
        seen.iter().all(|s| *s),
        "every face should appear in 10k rolls"
    );
    assert_eq!(rng.next_int_below(0), Err(RngError::NonPositiveBound(0)));
    assert_eq!(rng.next_int_below(-3), Err(RngError::NonPositiveBound(-3)));
    assert_eq!(rng.next_int_below(1), Ok(0));
}

#[test]
fn bounded_longs_stay_in_range_and_reject_bad_bounds() {
    let mut rng = DeterministicRng::from_seed(PROPERTY_SEED);
    for _ in 0..10_000 {
        let v = rng.next_long_below(1_000_000_007).unwrap();
        assert!((0..1_000_000_007).contains(&v));
    }
    assert_eq!(rng.next_long_below(0), Err(RngError::NonPositiveBound(0)));
    assert_eq!(rng.next_long_below(-1), Err(RngError::NonPositiveBound(-1)));
}

/// The reference implementation never terminates for a power-of-two bound; this
/// port accepts the first draw there (the rejection zone is empty).
#[test]
fn power_of_two_long_bounds_terminate() {
    let mut rng = DeterministicRng::from_seed(PROPERTY_SEED);
    assert_eq!(rng.next_long_below(1), Ok(0));
    for bound in [2_i64, 8, 1 << 40, 1 << 62] {
        for _ in 0..100 {
            assert!((0..bound).contains(&rng.next_long_below(bound).unwrap()));
        }
    }
}

#[test]
fn doubles_are_in_the_unit_interval() {
    let mut rng = DeterministicRng::from_seed(PROPERTY_SEED);
    for _ in 0..100_000 {
        let v = rng.next_double();
        assert!((0.0..1.0).contains(&v));
    }
}

#[test]
fn range_draws_respect_their_bounds() {
    let mut rng = DeterministicRng::from_seed(PROPERTY_SEED);
    for _ in 0..100_000 {
        let v = rng.next_in_range(0.85, 1.15).unwrap();
        assert!((0.85..1.15).contains(&v));
    }
    assert_eq!(rng.next_in_range(2.0, 2.0), Ok(2.0));
    assert!(matches!(
        rng.next_in_range(1.0, 0.0),
        Err(RngError::InvertedRange { .. })
    ));
    assert_eq!(rng.next_in_range(f64::NAN, 1.0), Err(RngError::NanBound));
    assert_eq!(rng.next_in_range(0.0, f64::NAN), Err(RngError::NanBound));
}

#[test]
fn string_salts_are_stable_and_distinct() {
    let a = SaltDomain::Espionage.salt_str("op-1");
    assert_eq!(a, SaltDomain::Espionage.salt_str("op-1"));
    assert_ne!(a, SaltDomain::Espionage.salt_str("op-2"));
    assert_ne!(a, SaltDomain::Raid.salt_str("op-1"));
}

// ---- float rendering, driven by the RNG ----

/// 200,000 doubles (raw bit patterns, large, small and decimal-ish values)
/// rendered exactly as the JVM renders them; the digest was recorded there.
#[test]
fn double_rendering_matches_the_reference_over_a_long_stream() {
    let mut rng = DeterministicRng::from_seed(20_260_101);
    let mut digest = Sha256::new();
    let mut first = Vec::new();
    for i in 0..200_000 {
        let bits = rng.next_long();
        #[allow(
            clippy::cast_precision_loss,
            reason = "mirrors the reference generator"
        )]
        let value = match i % 4 {
            0 => f64::from_bits(bits.cast_unsigned()),
            1 => rng.next_double() * 1e9,
            2 => (bits >> 40) as f64 / 1000.0,
            _ => rng.next_double() * 1e-6,
        };
        let text = double_to_string(value);
        if i < 8 {
            first.push(text.clone());
        }
        digest.update(text.as_bytes());
        digest.update(b"\n");
    }
    assert_eq!(
        first,
        [
            "-2.4598497388854915E244",
            "7.538225504441638E8",
            "-3837.77",
            "4.913526806494812E-7",
            "-1.0817489982553799E46",
            "2.4242011026391754E8",
            "4636.914",
            "3.120553664413116E-7",
        ]
    );
    assert_eq!(
        hex::encode(digest.finalize()),
        "49c0d34928509c18e84ffe1e25bc3fd17665572fd043167b120b3a6fd6d536d4"
    );
}

/// Classes where shortest-decimal rendering is delicate: exact halves between
/// 2^43 and 2^53 (round-half-even ties), subnormals, neighbours of powers of
/// two and money-like decimals. Digest recorded from the JVM.
#[test]
fn double_rendering_matches_the_reference_on_tie_prone_values() {
    let mut rng = DeterministicRng::from_seed(77);
    let mut digest = Sha256::new();
    for i in 0..300_000 {
        let bits = rng.next_long();
        let unsigned = bits.cast_unsigned();
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "mirrors the reference generator"
        )]
        let value = match i % 6 {
            0 => (bits >> 11) as f64 / 1024.0,
            1 => (bits >> 14) as f64 * 0.5,
            2 => f64::from_bits(unsigned & 0x000F_FFFF_FFFF_FFFF),
            3 => {
                let ulps = if unsigned >> 60 == 0 {
                    0.0
                } else {
                    f64::EPSILON * ((unsigned >> 62).cast_signed() - 1) as f64
                };
                libm::scalbn(1.0, (bits % 1070) as i32) * (1.0 + ulps)
            }
            4 => (bits % 100_000_000) as f64 / 100.0,
            _ => f64::from_bits(
                (unsigned & 0x800F_FFFF_FFFF_FFFF) | ((1023 + 40 + (unsigned >> 60)) << 52),
            ),
        };
        digest.update(double_to_string(value).as_bytes());
        digest.update(b"\n");
    }
    assert_eq!(
        hex::encode(digest.finalize()),
        "f7edb4ee456fd684f877b19d9c0b947d21e17ca81be1cd088691859cf8b8e1b8"
    );
}
