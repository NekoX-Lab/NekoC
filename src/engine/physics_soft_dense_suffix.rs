//! Exact-frontier adapter for the existing scalar-first / AVX far4 kernel.
#[cfg(target_arch = "x86_64")]
use super::super::four_far_avx;
#[cfg(test)]
use super::super::pair_tests;
use super::super::{STRIDE, STRIDE_SQUARED, Vector};
use super::Resume;

pub(super) fn resume(points: &mut [Vector<f64>], at: Resume) {
    debug_assert!(at.a <= points.len());
    debug_assert!(if at.a == points.len() {
        at.b == 0
    } else {
        at.b <= at.a
    });
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx") {
        // SAFETY: the standard detector checks CPU and OS AVX state support.
        unsafe { separate_avx_suffix(points, at) };
        return;
    }
    separate_scalar_suffix(points, at);
}

fn separate_scalar_suffix(points: &mut [Vector<f64>], at: Resume) {
    for a in at.a..points.len() {
        let first_b = if a == at.a { at.b } else { 0 };
        for b in first_b..a {
            #[cfg(test)]
            pair_tests::record_dense_suffix_pair(a, b);
            let delta = points[a] - points[b];
            let squared = delta.norm_squared();
            // sqrt(STRIDE_SQUARED) rounds to STRIDE. NaN retains the sqrt path.
            if squared >= STRIDE_SQUARED {
                continue;
            }
            let distance = squared.sqrt();
            if distance > 1e-9 && distance < STRIDE {
                let correction = delta * ((STRIDE - distance) * 0.25 / distance);
                points[a] += correction;
                points[b] -= correction;
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx")]
fn separate_avx_suffix(points: &mut [Vector<f64>], at: Resume) {
    #[cfg(test)]
    pair_tests::record_avx_entry();
    for a in at.a..points.len() {
        let mut b = if a == at.a { at.b } else { 0 };
        while b < a {
            #[cfg(test)]
            pair_tests::record_dense_suffix_pair(a, b);
            let delta = points[a] - points[b];
            let squared = delta.norm_squared();
            if squared >= STRIDE_SQUARED {
                b += 1;
                // Only an already rejected scalar pair enables lookahead.
                // All-near configurations therefore make no vector attempts.
                if a - b >= 4 {
                    let all_far = four_far_avx(points, a, b);
                    #[cfg(test)]
                    pair_tests::record_batch(a, b, all_far);
                    if all_far {
                        #[cfg(test)]
                        for skipped in b..b + 4 {
                            pair_tests::record_dense_suffix_pair(a, skipped);
                        }
                        // None of these four pairs writes a point. Their
                        // original sequential evaluation sees these same values.
                        b += 4;
                    }
                    // On failure discard every lane. The next scalar iteration
                    // reloads both points and preserves all near-pair updates.
                }
                continue;
            }
            let distance = squared.sqrt();
            if distance > 1e-9 && distance < STRIDE {
                let correction = delta * ((STRIDE - distance) * 0.25 / distance);
                points[a] += correction;
                points[b] -= correction;
            }
            b += 1;
        }
    }
}
