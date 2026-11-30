//! Shared R8 checks against the actual production Montgomery context.

use super::*;
use num_bigint::BigUint;
use num_traits::ToPrimitive;

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[derive(Debug)]
struct Limbs {
    tlo: u64,
    m: u64,
    raw: u64,
}

fn check_case(n: u64, a: u64, b: u64) -> Limbs {
    assert!((3..=MAX_INPUT).contains(&n) && n & 1 == 1 && a < n && b < n);
    let ctx = Montgomery::new(n);
    let big_n = BigUint::from(n);
    let big_r = BigUint::from(1_u8) << 64_usize;
    assert_eq!(
        BigUint::from(n) * BigUint::from(ctx.negative_inverse) % &big_r,
        &big_r - BigUint::from(1_u8),
        "parameter n={n}"
    );

    // Keep the old u128 sum as a differential oracle. The independent
    // BigUint congruence below does not use the inverse or REDC formula.
    let t = u128::from(a) * u128::from(b);
    let tlo = t as u64;
    let m = tlo.wrapping_mul(ctx.negative_inverse);
    let p = u128::from(m) * u128::from(n);
    let sum = t + p;
    let raw = (sum >> 64) as u64;
    assert_eq!(sum as u64, 0);
    assert!(sum < (1_u128 << 118));
    assert!(raw < 2 * n);
    let (low_sum, carry) = tlo.overflowing_add(p as u64);
    assert_eq!(low_sum, 0);
    assert_eq!(carry, tlo != 0);
    assert_eq!(raw, (t >> 64) as u64 + (p >> 64) as u64 + u64::from(carry));
    let expected = if raw >= n { raw - n } else { raw };
    let result = ctx.mul(a, b);
    assert_eq!(result, expected, "n={n}, a={a}, b={b}");
    assert!(result < n, "canonical n={n}, a={a}, b={b}");
    // gcd(2^64,n)=1. Together with result<n, this relation uniquely
    // determines the correct Montgomery result without sharing the inverse.
    assert_eq!(
        (BigUint::from(result) << 64_usize) % &big_n,
        BigUint::from(a) * BigUint::from(b) % &big_n,
        "independent n={n}, a={a}, b={b}"
    );
    Limbs { tlo, m, raw }
}

fn moduli() -> Vec<u64> {
    let mut values = vec![
        3,
        5,
        7,
        9,
        15,
        23,
        899,
        2_047,
        1_373_653,
        (1 << 24) - 1,
        (1 << 24) + 1,
        25_326_001,
        2_147_483_647,
        3_215_031_751,
        2_152_302_898_747,
        3_474_749_660_383,
        341_550_071_728_321,
        7_881_299_347_898_369,
        MAX_INPUT - 2,
        MAX_INPUT,
    ];
    values.extend((3..=63).step_by(2));
    for bits in 2..=53 {
        let power = 1_u64 << bits;
        values.push(power - 1);
        if power < MAX_INPUT {
            values.push(power + 1);
        }
    }
    values.extend((MAX_INPUT - 64..=MAX_INPUT).step_by(2));
    values.sort_unstable();
    values.dedup();
    values
}

#[test]
fn all_small_odd_moduli_all_canonical_operands() {
    for n in (3..=63).step_by(2) {
        for a in 0..n {
            for b in 0..n {
                check_case(n, a, b);
            }
        }
    }
}

#[test]
fn boundaries_and_fixed_seed_random_operands() {
    let mut state = 0x3c6e_f372_fe94_f82b_u64;
    for n in moduli() {
        let mut residues = vec![0, 1, 2, n / 2, n / 2 + 1, n - 2, n - 1];
        for _ in 0..8 {
            residues.push(next(&mut state) % n);
        }
        residues.sort_unstable();
        residues.dedup();
        for &a in &residues {
            for &b in &residues {
                check_case(n, a, b);
            }
        }
    }
    for _ in 0..4_096 {
        let n = 3 + 2 * (next(&mut state) % ((MAX_INPUT - 1) / 2));
        let a = next(&mut state) % n;
        let b = next(&mut state) % n;
        check_case(n, a, b);
    }
}

#[test]
fn exact_carry_and_conditional_subtraction_fixtures() {
    let zero_low = check_case(MAX_INPUT, 1 << 32, 1 << 32);
    assert_eq!(zero_low.tlo, 0);
    assert_eq!(zero_low.m, 0);
    assert_eq!(zero_low.raw, 1);
    assert_eq!(check_case(MAX_INPUT, 1 << 52, 1 << 52).tlo, 0);

    let neg_min = check_case(MAX_INPUT, 1 << 31, 1 << 32);
    assert_eq!(neg_min.tlo, 1 << 63);
    let max_low = check_case(MAX_INPUT, (1 << 32) - 1, (1 << 32) + 1);
    assert_eq!(max_low.tlo, u64::MAX);

    let equal_n = check_case(15, 3, 5);
    assert_eq!(equal_n.m, u64::MAX);
    assert_eq!(equal_n.raw, 15);

    let n = (1 << 33) + 1;
    let over_n = check_case(n, (1 << 32) + 1, (1 << 32) + 1);
    assert_eq!(over_n.m, u64::MAX);
    assert_eq!(over_n.raw, n + 1);

    let n = (1 << 33) - 1;
    let min_m = check_case(n, (1 << 32) - 1, (1 << 32) - 1);
    assert_eq!(min_m.m, 1);
    assert_eq!(min_m.raw, 1);

    let ctx = Montgomery::new(7);
    assert_ne!(ctx.negative_inverse & (1 << 63), 0);
    assert_eq!(ctx.mul(1, 1), 4);
}

#[test]
fn encode_multiply_decode_and_powers_use_correct_domain() {
    let big_r = BigUint::from(1_u8) << 64_usize;
    for n in [
        3,
        7,
        9,
        15,
        899,
        (1 << 33) + 1,
        7_881_299_347_898_369,
        MAX_INPUT,
    ] {
        let ctx = Montgomery::new(n);
        let big_n = BigUint::from(n);
        assert_eq!(BigUint::from(ctx.one), &big_r % &big_n);
        assert_eq!(ctx.negative_one, n - ctx.one);
        for a in [0, 1, 2, n / 2, n - 1] {
            let encoded = ctx.encode(a);
            assert!(encoded < n);
            assert_eq!(
                BigUint::from(encoded),
                BigUint::from(a) * &big_r % &big_n,
                "encode n={n}, a={a}"
            );
            assert_eq!(ctx.decode(encoded), a, "decode n={n}, a={a}");
            for exponent in [0_u64, 1, 2, 3, 31, 1 << 32, MAX_INPUT - 1] {
                let result = ctx.pow(a, exponent);
                assert!(result < n, "canonical power n={n}, a={a}, e={exponent}");
                let expected = BigUint::from(a).modpow(&BigUint::from(exponent), &big_n);
                assert_eq!(
                    BigUint::from(result),
                    &expected * &big_r % &big_n,
                    "encoded power n={n}, a={a}, e={exponent}"
                );
                assert_eq!(
                    ctx.decode(result),
                    expected.to_u64().unwrap(),
                    "decoded power n={n}, a={a}, e={exponent}"
                );
            }
            for b in [0, 1, n / 2, n - 1] {
                let encoded_b = ctx.encode(b);
                assert!(encoded_b < n);
                let product = ctx.mul(encoded, encoded_b);
                assert!(product < n);
                let expected = (BigUint::from(a) * BigUint::from(b) % &big_n)
                    .to_u64()
                    .unwrap();
                assert_eq!(ctx.decode(product), expected, "product n={n}, a={a}, b={b}");
            }
        }
    }
}

#[test]
fn constructor_hard_assert_rejects_out_of_domain_moduli() {
    for n in [
        0,
        1,
        2,
        4,
        MAX_INPUT + 1,
        MAX_INPUT + 2,
        3_825_123_056_546_413_051,
        u64::MAX,
    ] {
        assert!(
            std::panic::catch_unwind(|| Montgomery::new(n)).is_err(),
            "constructor accepted n={n}"
        );
    }
    assert_eq!(Montgomery::new(3).n, 3);
    assert_eq!(Montgomery::new(MAX_INPUT).n, MAX_INPUT);
}
