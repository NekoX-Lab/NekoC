//! Exact primality testing for the integer domain accepted by `super::is_prime`.

// Keep inexpensive, common inputs on the existing trial-division path. This is
// an initial conservative threshold; performance measurements may tune it.
pub(super) const TRIAL_DIVISION_LIMIT: u64 = 1 << 24;
const MAX_INPUT: u64 = (1 << 53) - 1;
const WITNESSES: [u64; 9] = [2, 3, 5, 7, 11, 13, 17, 19, 23];

pub(super) fn is_prime(n: u64) -> bool {
    debug_assert!(n <= MAX_INPUT);
    if n < 2 {
        return false;
    }
    for p in WITNESSES {
        if n.is_multiple_of(p) {
            return n == p;
        }
    }

    // The least composite passing these nine strong tests is
    // 3_825_123_056_546_413_051, strictly above this API's 2^53 - 1 limit.
    // Jiang/Deng: https://arxiv.org/abs/1207.0063, Claim 1; independently
    // verified by Sorenson/Webster: https://arxiv.org/abs/1509.00864, p. 2.
    let powers_of_two = (n - 1).trailing_zeros();
    let odd_part = (n - 1) >> powers_of_two;
    WITNESSES
        .into_iter()
        .all(|a| strong_test(n, a, odd_part, powers_of_two))
}

fn mul_mod(a: u64, b: u64, modulus: u64) -> u64 {
    // Cast before multiplying: accepted residues can need up to 106 bits.
    (u128::from(a) * u128::from(b) % u128::from(modulus)) as u64
}

fn pow_mod(mut base: u64, mut exponent: u64, modulus: u64) -> u64 {
    let mut result = 1;
    base %= modulus;
    while exponent != 0 {
        if exponent & 1 != 0 {
            result = mul_mod(result, base, modulus);
        }
        exponent >>= 1;
        if exponent != 0 {
            base = mul_mod(base, base, modulus);
        }
    }
    result
}

fn strong_test(n: u64, witness: u64, odd_part: u64, powers_of_two: u32) -> bool {
    let witness = witness % n;
    if witness == 0 {
        return true;
    }
    let mut x = pow_mod(witness, odd_part, n);
    if x == 1 || x == n - 1 {
        return true;
    }
    for _ in 1..powers_of_two {
        x = mul_mod(x, x, n);
        if x == n - 1 {
            return true;
        }
        if x == 1 {
            return false;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use num_bigint::BigUint;
    use num_traits::ToPrimitive;

    // Frozen pre-change algorithm. Keep its use bounded: never trial-divide a
    // large prime in CI merely to verify the faster implementation.
    fn old_is_prime(v: f64) -> bool {
        if !(v.fract() == 0.0 && (2.0..=9.007_199_254_740_991e15).contains(&v)) {
            return false;
        }
        let n = v as u64;
        if n < 4 {
            return true;
        }
        if n.is_multiple_of(2) {
            return false;
        }
        let mut d = 3;
        while d * d <= n {
            if n.is_multiple_of(d) {
                return false;
            }
            d += 2;
        }
        true
    }

    fn assert_wrapper(v: f64, expected: bool) {
        assert_eq!(super::super::is_prime(v), expected, "{:#018x}", v.to_bits());
        assert_eq!(
            super::super::Unary::Prime.apply(v).to_bits(),
            f64::from(u8::from(expected)).to_bits(),
            "unary output for {:#018x}",
            v.to_bits()
        );
    }

    #[test]
    fn prime_small_domain_matches_independent_sieve_and_old_oracle() {
        const LIMIT: usize = 65_536;
        let mut sieve = vec![true; LIMIT + 1];
        sieve[0] = false;
        sieve[1] = false;
        for p in 2..=256 {
            if sieve[p] {
                for multiple in (p * p..=LIMIT).step_by(p) {
                    sieve[multiple] = false;
                }
            }
        }
        for (n, expected) in sieve.into_iter().enumerate() {
            let v = n as f64;
            assert_eq!(old_is_prime(v), expected, "old n={n}");
            assert_eq!(is_prime(n as u64), expected, "MR n={n}");
            assert_wrapper(v, expected);
        }
    }

    #[test]
    fn prime_threshold_neighbours_match_frozen_oracle() {
        for n in TRIAL_DIVISION_LIMIT - 64..=TRIAL_DIVISION_LIMIT + 64 {
            let v = n as f64;
            let expected = old_is_prime(v);
            assert_eq!(is_prime(n), expected, "n={n}");
            assert_wrapper(v, expected);
            for fraction in [-0.5, 0.5] {
                assert_wrapper(v + fraction, false);
            }
        }
    }

    #[test]
    fn prime_float_guard_preserves_special_values_and_exact_boundaries() {
        for bits in [
            0,
            1 << 63,
            1,
            (1 << 63) | 1,
            0x7ff0_0000_0000_0000,
            0xfff0_0000_0000_0000,
            0x7ff0_0000_0000_0001,
            0x7ff8_0000_0000_0000,
            0xfff8_0000_0000_1234,
        ] {
            let value = f64::from_bits(bits);
            assert!(!old_is_prime(value));
            assert_wrapper(value, false);
        }
        for value in [-3.0, -1.0, 0.5, 1.0, 1.5, 2.5, 3.5] {
            assert_wrapper(value, old_is_prime(value));
        }
        for bits in 2.0_f64.to_bits() - 1..=2.0_f64.to_bits() + 1 {
            let value = f64::from_bits(bits);
            assert_wrapper(value, old_is_prime(value));
        }
        // 2^53 - 1 is composite; the explicit factor is an independent oracle.
        assert!(MAX_INPUT.is_multiple_of(6_361));
        assert_wrapper(MAX_INPUT as f64, false);
        for value in [
            (1_u64 << 53) as f64,
            f64::from_bits(((1_u64 << 53) as f64).to_bits() + 1),
            f64::MAX,
        ] {
            assert_wrapper(value, false);
        }
        let mut state = 0xbb67_ae85_84ca_a73b_u64;
        for _ in 0..4_096 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let value = f64::from_bits(state);
            if !(value.fract() == 0.0 && (2.0..=MAX_INPUT as f64).contains(&value)) {
                assert_wrapper(value, false);
            }
        }
    }

    #[test]
    fn prime_modular_arithmetic_matches_independent_biguint() {
        let moduli = [3, 23, TRIAL_DIVISION_LIMIT + 1, 2_147_483_647, MAX_INPUT];
        let exponents = [0, 1, 2, 3, 31, 1 << 32, MAX_INPUT - 1];
        let mut state = 0x6a09_e667_f3bc_c909_u64;
        for modulus in moduli {
            let big_modulus = BigUint::from(modulus);
            let mut residues = vec![0, 1, 2, modulus / 2, modulus - 2, modulus - 1];
            for _ in 0..32 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                residues.push(state % modulus);
            }
            for &a in &residues {
                for &b in &residues {
                    let expected = (BigUint::from(a) * BigUint::from(b) % &big_modulus)
                        .to_u64()
                        .unwrap();
                    assert_eq!(mul_mod(a, b, modulus), expected, "{a} * {b} mod {modulus}");
                }
                for exponent in exponents {
                    let expected = BigUint::from(a)
                        .modpow(&BigUint::from(exponent), &big_modulus)
                        .to_u64()
                        .unwrap();
                    assert_eq!(
                        pow_mod(a, exponent, modulus),
                        expected,
                        "{a}^{exponent} mod {modulus}"
                    );
                }
            }
        }
    }

    fn passes_prefix(n: u64, count: usize) -> bool {
        let s = (n - 1).trailing_zeros();
        let d = (n - 1) >> s;
        WITNESSES[..count].iter().all(|&a| strong_test(n, a, d, s))
    }

    #[test]
    fn prime_strong_pseudoprimes_require_all_nine_witnesses() {
        assert!(strong_test(23, 23, 11, 1));
        assert!(strong_test(3, 23, 1, 1));
        // Jiang/Deng, p. 2: the least strong pseudoprimes to these prefixes.
        for (n, prefix) in [
            (2_047, 1),
            (1_373_653, 2),
            (25_326_001, 3),
            (3_215_031_751, 4),
            (2_152_302_898_747, 5),
            (3_474_749_660_383, 6),
            (341_550_071_728_321, 8),
        ] {
            assert!(passes_prefix(n, prefix), "n={n}, prefix={prefix}");
            assert!(!passes_prefix(n, WITNESSES.len()), "n={n}");
            assert!(!is_prime(n), "n={n}");
            assert_wrapper(n as f64, false);
        }
        assert_eq!(10_670_053_u128 * 32_010_157, 341_550_071_728_321);
        // At the published strict boundary the core's witness set is no longer
        // a proof. The f64 API rejects this whole region before integer testing.
        let boundary = 3_825_123_056_546_413_051_u64;
        assert_eq!(149_491_u128 * 747_451 * 34_233_211, u128::from(boundary));
        assert!(passes_prefix(boundary, WITNESSES.len()));
        assert_wrapper(boundary as f64, false);
    }

    #[test]
    fn prime_large_composites_have_factor_certificates() {
        for (a, b) in [
            (6_361_u64, MAX_INPUT / 6_361),
            ((1 << 26) - 1, (1 << 27) - 1),
            (67_108_859, 67_108_859),
            (10_670_053, 32_010_157),
            (3, 3_002_399_751_580_329),
        ] {
            let product = u128::from(a) * u128::from(b);
            assert!(a > 1 && b > 1 && product <= u128::from(MAX_INPUT));
            let n = product as u64;
            assert!(!is_prime(n), "n={n}, factors={a},{b}");
            assert_wrapper(n as f64, false);
        }
    }

    #[test]
    fn prime_large_prime_has_independent_full_order_certificate() {
        // A complete factorization of n - 1 and an element of order n - 1
        // certify primality without reusing the production strong tests.
        let n = 2_147_483_647_u64;
        let factors = [
            (2_u64, 1_u32),
            (3, 2),
            (7, 1),
            (11, 1),
            (31, 1),
            (151, 1),
            (331, 1),
        ];
        let product: u64 = factors.iter().map(|&(q, e)| q.pow(e)).product();
        assert_eq!(product, n - 1);
        for &(q, _) in &factors {
            assert!(old_is_prime(q as f64), "certificate factor {q}");
        }
        let big_n = BigUint::from(n);
        let one = BigUint::from(1_u8);
        let witness = (2_u64..=64).find(|&g| {
            let g = BigUint::from(g);
            g.modpow(&BigUint::from(n - 1), &big_n) == one
                && factors
                    .iter()
                    .all(|&(q, _)| g.modpow(&BigUint::from((n - 1) / q), &big_n) != one)
        });
        assert!(
            witness.is_some(),
            "missing full-order primality certificate"
        );
        assert!(is_prime(n));
        assert_wrapper(n as f64, true);
    }

    #[test]
    fn prime_near_53_bit_prime_has_independent_proth_certificate() {
        // Proth's theorem: for odd k < 2^m, a^((n - 1)/2) == -1 (mod n)
        // proves n = k * 2^m + 1 prime. The BigUint congruence is the oracle;
        // this fixture's correctness does not depend on the nine strong tests.
        // Grau/Oller-Marcen: https://arxiv.org/abs/1011.4836, Theorem 2.
        let k = 7_u64;
        let m = 50;
        let n = k * (1_u64 << m) + 1;
        assert!(k & 1 != 0 && k < (1_u64 << m));
        assert!(n > TRIAL_DIVISION_LIMIT && n <= MAX_INPUT);
        assert_eq!(n, 7_881_299_347_898_369);
        assert_eq!(
            BigUint::from(3_u8).modpow(&BigUint::from((n - 1) / 2), &BigUint::from(n)),
            BigUint::from(n - 1)
        );
        assert!(is_prime(n));
        assert_wrapper(n as f64, true);
    }
}
