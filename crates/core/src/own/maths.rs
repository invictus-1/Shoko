// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Logarithms that come out the same on every computer, to the last bit. The ones of the system may not, and packing
//! and unpacking have to make the very same guesses. Adding, multiplying and dividing always do.

const LN2: f64 = 0.693_147_180_559_945_3;

pub(crate) fn ln(x: f64) -> f64 {
    let bits = x.to_bits();
    let power = (bits >> 52 & 0x7ff) as i32 - 1023;
    let m = f64::from_bits(bits & ((1 << 52) - 1) | 1023 << 52);
    let y = (m - 1.0) / (m + 1.0);
    let (mut sum, mut term) = (0.0, y);
    for k in 0..24 {
        sum += term / f64::from(2 * k + 1);
        term *= y * y;
    }
    2.0 * sum + f64::from(power) * LN2
}

/// For `x` that is not far from zero.
pub(crate) fn exp(x: f64) -> f64 {
    let small = x / 1024.0;
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..12 {
        term = term * small / f64::from(k);
        sum += term;
    }
    for _ in 0..10 {
        sum *= sum;
    }
    sum
}

/// How often 2 fits into `x` as a factor.
pub(crate) fn power(x: f64) -> usize {
    ((x.to_bits() >> 52 & 0x7ff) as usize).saturating_sub(1023)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_to_the_real_ones() {
        for i in 1..4000 {
            let x = f64::from(i) * 0.37;
            assert!((ln(x) - x.ln()).abs() < 1e-12, "{x}");
            let y = f64::from(i - 2000) / 250.0;
            assert!((exp(y) / y.exp() - 1.0).abs() < 1e-10, "{y}");
            assert_eq!(power(x + 1.0), (x + 1.0).log2() as usize, "{x}");
        }
    }
}
