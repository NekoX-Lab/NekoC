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
    let montgomery = Montgomery::new(n);
    let powers_of_two = (n - 1).trailing_zeros();
    let odd_part = (n - 1) >> powers_of_two;
    WITNESSES
        .into_iter()
        .all(|a| montgomery.strong_test(a, odd_part, powers_of_two))
}

struct Montgomery {
    n: u64,
    negative_inverse: u64,
    one: u64,
    negative_one: u64,
    r2: u64,
}

impl Montgomery {
    fn new(n: u64) -> Self {
        assert!(
            (3..=MAX_INPUT).contains(&n) && !n.is_multiple_of(2),
            "Montgomery modulus must be odd and in 3..=2^53-1"
        );
        // An odd n has inverse 1 modulo 2. Each Newton step doubles the
        // correct bits, so six wrapping steps produce its inverse modulo 2^64.
        let mut inverse = 1_u64;
        for _ in 0..6 {
            inverse = inverse.wrapping_mul(2_u64.wrapping_sub(n.wrapping_mul(inverse)));
        }
        let one = ((1_u128 << 64) % u128::from(n)) as u64;
        // R^2 itself does not fit u128. Its remainder is (R mod n)^2 mod n.
        let r2 = (u128::from(one) * u128::from(one) % u128::from(n)) as u64;
        Self {
            n,
            negative_inverse: inverse.wrapping_neg(),
            one,
            negative_one: n - one,
            r2,
        }
    }

    fn mul(&self, a: u64, b: u64) -> u64 {
        debug_assert!(a < self.n && b < self.n);
        #[cfg(target_arch = "x86_64")]
        {
            let n = self.n;
            let nprime = self.negative_inverse;
            let result: u64;
            // Register-only REDC. Early operands protect every later input;
            // NEG supplies exactly the carry of tlo + plo.
            unsafe {
                core::arch::asm!(
                    "mul {rhs}",
                    "mov {rhs}, rax",
                    "imul rax, {np}",
                    "mov {np}, rdx",
                    "mul {modulus}",
                    "neg {rhs}",
                    "adc rdx, {np}",
                    "mov rax, rdx",
                    "sub rax, {modulus}",
                    "cmovb rax, rdx",
                    rhs = inout(reg) b => _,
                    np = inout(reg) nprime => _,
                    modulus = in(reg) n,
                    inout("rax") a => result,
                    out("rdx") _,
                    options(nomem, nostack),
                );
            }
            result
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            let t = u128::from(a) * u128::from(b);
            let m = (t as u64).wrapping_mul(self.negative_inverse);
            // t < 2^106 and m*n < 2^117, so the sum fits below 2^118.
            // It is divisible by R=2^64, and the quotient is below
            // n+n^2/R < 2*n. One subtraction gives a canonical residue.
            let u = ((t + u128::from(m) * u128::from(self.n)) >> 64) as u64;
            if u >= self.n { u - self.n } else { u }
        }
    }

    fn encode(&self, a: u64) -> u64 {
        self.mul(a, self.r2)
    }

    #[cfg(test)]
    fn decode(&self, a: u64) -> u64 {
        self.mul(a, 1)
    }

    // The input is an ordinary canonical residue; the result stays in the
    // Montgomery domain so all strong-test squares share the same context.
    fn pow(&self, base: u64, mut exponent: u64) -> u64 {
        let mut base = self.encode(base);
        let mut result = self.one;
        while exponent != 0 {
            if exponent & 1 != 0 {
                result = self.mul(result, base);
            }
            exponent >>= 1;
            if exponent != 0 {
                base = self.mul(base, base);
            }
        }
        result
    }

    fn strong_test(&self, witness: u64, odd_part: u64, powers_of_two: u32) -> bool {
        let witness = witness % self.n;
        if witness == 0 {
            return true;
        }
        let mut x = self.pow(witness, odd_part);
        if x == self.one || x == self.negative_one {
            return true;
        }
        for _ in 1..powers_of_two {
            x = self.mul(x, x);
            if x == self.negative_one {
                return true;
            }
            if x == self.one {
                return false;
            }
        }
        false
    }
}

#[cfg(test)]
fn mul_mod(a: u64, b: u64, modulus: u64) -> u64 {
    // Cast before multiplying: accepted residues can need up to 106 bits.
    (u128::from(a) * u128::from(b) % u128::from(modulus)) as u64
}

#[cfg(test)]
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

#[cfg(test)]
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

    fn montgomery_moduli() -> Vec<u64> {
        let mut moduli = vec![
            899,
            2_047,
            1_373_653,
            TRIAL_DIVISION_LIMIT - 1,
            TRIAL_DIVISION_LIMIT + 1,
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
        moduli.extend((3..=63).step_by(2));
        for bits in 2..=53 {
            let power = 1_u64 << bits;
            moduli.push(power - 1);
            if power < MAX_INPUT {
                moduli.push(power + 1);
            }
        }
        moduli.sort_unstable();
        moduli.dedup();
        moduli
    }

    fn montgomery_residues(n: u64, state: &mut u64) -> Vec<u64> {
        let mut residues = vec![0, 1, 2, n / 2, n - 2, n - 1];
        for _ in 0..16 {
            *state ^= *state << 13;
            *state ^= *state >> 7;
            *state ^= *state << 17;
            residues.push(*state % n);
        }
        residues
    }

    fn assert_montgomery_product(
        ctx: &Montgomery,
        a: u64,
        b: u64,
        big_r: &BigUint,
        big_n: &BigUint,
    ) {
        let t = u128::from(a) * u128::from(b);
        let m = (t as u64).wrapping_mul(ctx.negative_inverse);
        let sum = t + u128::from(m) * u128::from(ctx.n);
        assert_eq!(sum as u64, 0, "n={}, a={a}, b={b}", ctx.n);
        assert!(sum < (1_u128 << 118));
        assert!((sum >> 64) < 2 * u128::from(ctx.n));
        let result = ctx.mul(a, b);
        assert!(result < ctx.n);
        // R is invertible for odd n, so this independently determines the
        // unique canonical REDC result without using the production decoder.
        assert_eq!(
            BigUint::from(result) * big_r % big_n,
            BigUint::from(a) * BigUint::from(b) % big_n,
            "n={}, a={a}, b={b}",
            ctx.n
        );
    }

    #[test]
    fn prime_montgomery_parameters_match_biguint() {
        let big_r = BigUint::from(1_u8) << 64_usize;
        let big_r2 = BigUint::from(1_u8) << 128_usize;
        let negative_one = &big_r - BigUint::from(1_u8);
        let mut state = 0x3c6e_f372_fe94_f82b_u64;
        for n in montgomery_moduli() {
            let ctx = Montgomery::new(n);
            let big_n = BigUint::from(n);
            assert_eq!(
                BigUint::from(n) * BigUint::from(ctx.negative_inverse) % &big_r,
                negative_one,
                "inverse n={n}"
            );
            assert_eq!(BigUint::from(ctx.one), &big_r % &big_n);
            assert_eq!(BigUint::from(ctx.r2), &big_r2 % &big_n);
            assert!(ctx.one > 0 && ctx.one < n && ctx.r2 < n);
            assert_eq!(ctx.negative_one, n - ctx.one);
            assert_eq!(ctx.encode(1), ctx.one);
            assert_eq!(ctx.encode(n - 1), ctx.negative_one);
            for a in montgomery_residues(n, &mut state) {
                let encoded = ctx.encode(a);
                assert!(encoded < n);
                assert_eq!(
                    BigUint::from(encoded),
                    BigUint::from(a) * &big_r % &big_n,
                    "encoding n={n}, a={a}"
                );
                assert_eq!(ctx.decode(encoded), a, "decoding n={n}, a={a}");
            }
        }
    }

    #[test]
    fn prime_montgomery_small_odd_moduli_crosscheck_all_residues() {
        let big_r = BigUint::from(1_u8) << 64_usize;
        for n in (3..=63).step_by(2) {
            let ctx = Montgomery::new(n);
            let big_n = BigUint::from(n);
            for a in 0..n {
                for b in 0..n {
                    assert_montgomery_product(&ctx, a, b, &big_r, &big_n);
                }
            }
        }
        // t=n makes m=R-1 and raw u=n, forcing the conditional subtraction.
        let ctx = Montgomery::new(29 * 31);
        assert_eq!(ctx.mul(29, 31), 0);
    }

    #[test]
    fn prime_montgomery_boundary_products_match_biguint() {
        let big_r = BigUint::from(1_u8) << 64_usize;
        let mut state = 0xa54f_f53a_5f1d_36f1_u64;
        for n in montgomery_moduli() {
            let ctx = Montgomery::new(n);
            let big_n = BigUint::from(n);
            let residues = montgomery_residues(n, &mut state);
            for &a in &residues {
                for &b in &residues {
                    assert_montgomery_product(&ctx, a, b, &big_r, &big_n);
                    let product = ctx.mul(ctx.encode(a), ctx.encode(b));
                    assert!(product < n);
                    assert_eq!(
                        ctx.decode(product),
                        (BigUint::from(a) * BigUint::from(b) % &big_n)
                            .to_u64()
                            .unwrap(),
                        "decoded product n={n}, a={a}, b={b}"
                    );
                }
            }
        }
    }

    #[test]
    fn prime_montgomery_powers_match_biguint() {
        let mut state = 0x510e_527f_ade6_82d1_u64;
        for n in montgomery_moduli() {
            let ctx = Montgomery::new(n);
            let big_n = BigUint::from(n);
            let odd_part = (n - 1) >> (n - 1).trailing_zeros();
            for a in montgomery_residues(n, &mut state).into_iter().take(10) {
                for exponent in [0, 1, 2, 3, 31, 1 << 32, MAX_INPUT - 1, odd_part, n - 1] {
                    let result = ctx.pow(a, exponent);
                    assert!(result < n);
                    assert_eq!(
                        ctx.decode(result),
                        BigUint::from(a)
                            .modpow(&BigUint::from(exponent), &big_n)
                            .to_u64()
                            .unwrap(),
                        "n={n}, a={a}, exponent={exponent}"
                    );
                }
            }
        }
    }

    #[test]
    fn prime_montgomery_strong_tests_match_remainder_reference() {
        for n in montgomery_moduli() {
            let ctx = Montgomery::new(n);
            let s = (n - 1).trailing_zeros();
            let d = (n - 1) >> s;
            for witness in WITNESSES.into_iter().chain([0, 1, n, n + 1, 2 * n - 1]) {
                assert_eq!(
                    ctx.strong_test(witness, d, s),
                    strong_test(n, witness, d, s),
                    "n={n}, witness={witness}"
                );
            }
        }
    }

    #[test]
    #[should_panic(expected = "Montgomery modulus must be odd and in 3..=2^53-1")]
    fn prime_montgomery_rejects_out_of_domain_modulus() {
        Montgomery::new(3_825_123_056_546_413_051);
    }
}

#[cfg(test)]
#[path = "prime_r8_montgomery_tests.rs"]
mod r8_montgomery_tests;
