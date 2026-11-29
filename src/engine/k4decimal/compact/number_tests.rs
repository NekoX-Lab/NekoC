use super::from_decimal;

fn assert_same(coefficient: i128, exponent: i32) {
    let expected: f64 = format!("{coefficient}e{exponent}").parse().unwrap();
    let actual = from_decimal(coefficient, exponent);
    assert_eq!(
        actual.to_bits(),
        expected.to_bits(),
        "coefficient={coefficient}, exponent={exponent}: {actual:?} != {expected:?}"
    );
}

#[test]
fn compact_number_small_coefficients_match_the_parser_at_every_fast_exponent() {
    for coefficient in 0..4096 {
        for exponent in -23..=39 {
            assert_same(coefficient, exponent);
            assert_same(-coefficient, exponent);
        }
    }
}

#[test]
fn compact_number_rounds_exact_binary_midpoints_to_even_and_carries() {
    // At 2^48 the ULP is 1/16: these exact decimal midpoints exercise both
    // even choices, then the carry from the last significand below 2^49.
    let base = (1i128 << 48) * 100_000;
    let carry = (1i128 << 49) * 100_000 - 3125;
    for coefficient in [base + 3125, base + 9375, carry] {
        for delta in [-1, 0, 1] {
            assert_same(coefficient + delta, -5);
            assert_same(-(coefficient + delta), -5);
        }
    }
    // Large rational values scale the denominator rather than the numerator.
    let midpoint = ((1i128 << 63) + 1024) * 10;
    for delta in [-1, 0, 1] {
        assert_same(midpoint + delta, -1);
        assert_same(-(midpoint + delta), -1);
    }
    assert_eq!(from_decimal(base + 3125, -5), (1u64 << 48) as f64);
    assert_eq!(from_decimal(carry, -5), (1u64 << 49) as f64);
}

#[test]
fn compact_number_boundaries_preserve_parser_overflow_and_signed_underflow() {
    let limit = 99_999_999_999_999_999_999i128;
    for coefficient in [
        0,
        1,
        (1i128 << 53) - 1,
        1i128 << 53,
        (1i128 << 53) + 1,
        (1i128 << 53) + 2,
        limit,
    ] {
        for exponent in [
            i32::MIN,
            -650,
            -325,
            -324,
            -308,
            -23,
            -22,
            -21,
            -1,
            0,
            1,
            18,
            19,
            20,
            22,
            38,
            39,
            308,
            650,
            i32::MAX,
        ] {
            assert_same(coefficient, exponent);
            assert_same(-coefficient, exponent);
        }
    }
    for exponent in 19..=38 {
        let coefficient = i128::MAX / super::POWERS[exponent as usize];
        for delta in [-1, 0, 1] {
            assert_same(coefficient + delta, exponent);
            assert_same(-(coefficient + delta), exponent);
        }
    }
    assert_eq!(from_decimal(-1, -650).to_bits(), (-0.0f64).to_bits());
    assert_eq!(from_decimal(1, 650), f64::INFINITY);
}

#[test]
fn compact_number_fixed_seed_twenty_digit_coefficients_match_parser_bits() {
    let mut state = 0x9375_abe3_4214_ef31u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..65_536 {
        let coefficient =
            (((u128::from(next())) << 64) | u128::from(next())) % 100_000_000_000_000_000_000;
        let exponent = (next() % 1350) as i32 - 675;
        for exponent in [exponent, (next() % 61) as i32 - 22] {
            assert_same(coefficient as i128, exponent);
            assert_same(-(coefficient as i128), exponent);
        }
    }
}
