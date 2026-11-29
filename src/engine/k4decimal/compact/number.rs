//! Single-rounding conversion of the compact path's exact decimal result.
use super::POWERS;
use std::fmt::Write;

// 10^0..10^22 are all exactly representable in binary64: after removing their
// factors of two, their odd coefficients fit in 53 bits.
const EXACT_POWERS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

#[inline]
pub(super) fn from_decimal(coefficient: i128, exponent: i32) -> f64 {
    if exponent >= 0 {
        // Scale as an integer first, then cast once. Casting the coefficient
        // before scaling would round twice for coefficients beyond 53 bits.
        if let Some(value) = POWERS
            .get(exponent as usize)
            .and_then(|power| coefficient.checked_mul(*power))
        {
            return value as f64;
        }
    } else if exponent >= -22 {
        let magnitude = coefficient.unsigned_abs();
        if magnitude <= (1u128 << 53) {
            // Both floating operands are exact, so this one division is the
            // correctly rounded decimal value. The guard also permits i64.
            return (coefficient as i64) as f64 / EXACT_POWERS[(-exponent) as usize];
        }
        return ratio(
            coefficient < 0,
            magnitude,
            POWERS[(-exponent) as usize] as u128,
        );
    }
    parse(coefficient, exponent)
}

#[inline(always)]
fn ratio(negative: bool, mut numerator: u128, mut denominator: u128) -> f64 {
    let mut exponent = numerator.ilog2() as i32 - denominator.ilog2() as i32;
    let below = if exponent >= 0 {
        numerator < denominator << exponent
    } else {
        numerator << -exponent < denominator
    };
    exponent -= i32::from(below);

    // Align the exact rational to a 53-bit significand. The denominator is
    // 10^k, k<=22, hence at most 74 bits; scaling the numerator needs at most
    // 74+53=127 bits. Scaling the denominator for large values is smaller.
    let shift = 52 - exponent;
    if shift >= 0 {
        debug_assert!(numerator <= u128::MAX >> shift);
        numerator <<= shift;
    } else {
        debug_assert!(denominator <= u128::MAX >> -shift);
        denominator <<= -shift;
    }
    let quotient = numerator / denominator;
    let remainder = numerator - quotient * denominator;
    debug_assert!((1u128 << 52..1u128 << 53).contains(&quotient));
    debug_assert_eq!(denominator & 1, 0);
    let half = denominator >> 1;
    let round_up = remainder > half || remainder == half && quotient & 1 != 0;
    let significand = quotient as u64 + u64::from(round_up);

    // Values in this range are normal and finite. Adding the rounded fraction
    // also propagates a significand carry into the exponent, without another
    // floating operation. Attach the sign only after rounding the magnitude.
    let bits = (((exponent + 1023) as u64) << 52) + (significand - (1u64 << 52));
    f64::from_bits((u64::from(negative) << 63) | bits)
}

// At most 20 coefficient digits, a sign, `e`, and an i32 exponent. Unsupported
// ranges retain the standard parser, including overflow and signed underflow.
fn parse(coefficient: i128, exponent: i32) -> f64 {
    struct Text {
        bytes: [u8; 48],
        len: usize,
    }
    impl Write for Text {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            let end = self.len + text.len();
            self.bytes
                .get_mut(self.len..end)
                .ok_or(std::fmt::Error)?
                .copy_from_slice(text.as_bytes());
            self.len = end;
            Ok(())
        }
    }
    let mut text = Text {
        bytes: [0; 48],
        len: 0,
    };
    write!(text, "{coefficient}e{exponent}").unwrap();
    std::str::from_utf8(&text.bytes[..text.len])
        .unwrap()
        .parse()
        .unwrap()
}

#[cfg(test)]
#[path = "number_tests.rs"]
mod tests;
