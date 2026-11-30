//! Deterministic coverage for the real dense separation route and exact suffix.
//! Tests are wired into the existing complete Particles::step bits/callback oracle.
use super::super::dense::{Attempt, Resume, resume_for_test, try_dense};
use super::*;

fn padding(
    columns: usize,
    rows: usize,
    origin: [f64; 2],
    step: [f64; 2],
    take: usize,
) -> Vec<Vector<f64>> {
    (0..rows)
        .flat_map(|y| {
            (0..columns).map(move |x| {
                vector![
                    origin[0] + x as f64 * step[0],
                    origin[1] + y as f64 * step[1]
                ]
            })
        })
        .take(take)
        .collect()
}

fn state(points: Vec<Vector<f64>>) -> Particles {
    assert!((3..=1024).contains(&points.len()));
    let mut result = lattice(8);
    result.rest.resize(points.len(), Vector::zeros());
    result.velocities = vec![Vector::zeros(); points.len()];
    result.points = points;
    result.triangles.clear();
    result
}

fn full_oracle(points: Vec<Vector<f64>>, callback_mode: usize) -> Observation {
    // These fixtures must exercise production dispatch, not only the internal
    // 64-point kernel. Their original 64-point prefix keeps its exact pair IDs.
    assert_eq!(points.len(), 256);
    let mut actual = state(points);
    let mut expected = duplicate(&actual);
    with_dense_trace(|| {
        compare_step(
            &mut actual,
            &mut expected,
            1.0 / 60.0,
            Vector::zeros(),
            0.0,
            callback_mode,
        )
    })
}

fn phase_zero_pairs(observation: &Observation) -> Vec<(usize, usize)> {
    observation
        .dense_pairs
        .iter()
        .filter_map(|&(phase, a, b)| (phase == 0).then_some((a, b)))
        .collect()
}

fn assert_no_replay(observation: &Observation, count: usize) {
    let mut pairs = phase_zero_pairs(observation);
    pairs.extend(
        observation
            .dense_suffix_pairs
            .iter()
            .filter_map(|&(phase, a, b)| (phase == 0).then_some((a, b))),
    );
    assert!(pairs.iter().all(|&(a, b)| b < a && a < count));
    assert!(pairs.windows(2).all(|pair| pair[0] < pair[1]));
    let unique = pairs
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(unique.len(), pairs.len());
}

fn assert_first_area(observation: &Observation, area: usize) {
    assert!(observation.dense_attempts > 0);
    assert_eq!(observation.dense_areas.first(), Some(&(0, area)));
    assert_no_replay(observation, 256);
}

fn assert_first_fallback(observation: &Observation, a: usize, b: usize, reason: DenseFallback) {
    assert_eq!(
        observation.dense_fallbacks.first(),
        Some(&(0, a, b, reason))
    );
    let suffix = observation
        .dense_suffix_pairs
        .iter()
        .filter(|entry| entry.0 == 0)
        .copied()
        .collect::<Vec<_>>();
    if a == 256 {
        assert!(suffix.is_empty());
    } else {
        assert_eq!(suffix.first(), Some(&(0, a, b)));
    }
}

#[test]
fn dense_size_boundaries_and_real_coincident_priority_keep_baseline_routes() {
    for count in [63, 64, 65, 255, 256, 257, 1023, 1024, 1025] {
        let initial = (0..count)
            .map(|i| vector![(i % 32) as f64 * STRIDE, (i / 32) as f64 * STRIDE])
            .collect::<Vec<_>>();
        let mut probe = initial.clone();
        let mut attempt = Attempt::Declined;
        let observation = observe(|| attempt = try_dense(&mut probe));
        if (64..=1024).contains(&count) {
            assert!(matches!(attempt, Attempt::Finished));
            assert_eq!(observation.dense_declines, 0);
            assert_eq!(observation.dense_areas.len(), 1);
            assert!(observation.dense_fallbacks.is_empty());
            let mut expected = initial.clone();
            reference_separate(&mut expected);
            assert_points(&probe, &expected);
        } else {
            assert!(matches!(attempt, Attempt::Declined));
            assert_eq!(observation.dense_declines, 1);
            assert_points(&probe, &initial);
        }
        let mut actual = initial.clone();
        let mut expected = initial;
        reference_separate(&mut expected);
        let production = observe(|| separate(&mut actual));
        assert_points(&actual, &expected);
        if count < 256 {
            assert_eq!(production.dense_attempts, 0);
            assert_eq!(production.dense_declines, 0);
            assert!(production.dense_areas.is_empty());
            #[cfg(target_arch = "x86_64")]
            if std::is_x86_feature_detected!("avx") {
                assert_eq!(production.avx_entries, 1);
            }
        } else if count <= 1024 {
            assert_eq!(production.dense_attempts, 1);
            assert_eq!(production.dense_declines, 0);
            assert_eq!(production.dense_areas.len(), 1);
            assert_eq!(production.dense_completed, 1);
        } else {
            assert_eq!(production.dense_attempts, 1);
            assert_eq!(production.dense_declines, 1);
            assert!(production.dense_areas.is_empty());
        }
    }
    let mut coincident = vec![Vector::zeros(); 64];
    for (i, point) in coincident.iter_mut().enumerate() {
        point.x = if i.is_multiple_of(2) { -0.0 } else { 0.0 };
        point.y = if i.is_multiple_of(3) { -0.0 } else { 0.0 };
    }
    let original = coincident.clone();
    let observation = observe(|| separate(&mut coincident));
    assert_points(&coincident, &original);
    assert_eq!(observation.coincident_skips, 1);
    assert_eq!(observation.dense_attempts, 0);
    assert_eq!(observation.avx_entries, 0);
}

#[test]
fn dense_initial_unsupported_declines_before_writes_and_runs_current_baseline() {
    let mut cases = Vec::new();
    for value in [
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7ff8_0000_0000_1234),
        f64::MAX,
        f64::from_bits(1_099_511_627_776.0_f64.to_bits() + 1),
    ] {
        let mut points = padding(8, 8, [0.0, 0.0], [STRIDE, STRIDE], 64);
        points[63].x = value;
        cases.push(points);
    }
    cases.push((0..64).map(|i| vector![i as f64 * 4.0, 0.0]).collect());
    cases.push(
        (0..64)
            .map(|i| vector![(i % 8) as f64 * 0.01, (i / 8) as f64 * 0.01])
            .collect(),
    );
    let mut ninth_member = vec![Vector::zeros(); 9];
    ninth_member.extend(padding(5, 11, [3.0, 3.0], [3.0, 3.0], 55));
    cases.push(ninth_member);
    for initial in cases {
        let mut probe = initial.clone();
        let mut attempt = Attempt::Finished;
        let declined = observe(|| attempt = try_dense(&mut probe));
        assert!(matches!(attempt, Attempt::Declined));
        assert_eq!(declined.dense_attempts, 1);
        assert_eq!(declined.dense_declines, 1);
        assert!(declined.dense_areas.is_empty());
        assert!(declined.dense_fallbacks.is_empty());
        assert_points(&probe, &initial);
        let mut actual = initial.clone();
        let mut expected = initial.clone();
        reference_separate(&mut expected);
        let observation = observe(|| separate(&mut actual));
        assert_points(&actual, &expected);
        assert_eq!(observation.dense_attempts, 0);
        assert_eq!(observation.dense_declines, 0);
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx") {
            assert_eq!(observation.avx_entries, 1);
        }
        // Preserve rejected-input production coverage above the new dispatch
        // floor as well as the direct 64-point no-write preflight control.
        let mut large = initial;
        large.extend(padding(14, 14, [3.0, 33.0], [3.0, 3.0], 192));
        let mut expected = large.clone();
        reference_separate(&mut expected);
        let production = observe(|| separate(&mut large));
        assert_points(&large, &expected);
        assert_eq!(production.dense_attempts, 1);
        assert_eq!(production.dense_declines, 1);
        assert!(production.dense_areas.is_empty());
    }
}

#[test]
fn dense_actual_route_keeps_cell_signed_zero_subnormal_and_distance_boundaries() {
    let mut origins = vec![-f64::from_bits(1), -0.0, 0.0, f64::from_bits(1)];
    for boundary in [-2.0_f64, 2.0] {
        origins.extend([
            f64::from_bits(boundary.to_bits() - 1),
            boundary,
            f64::from_bits(boundary.to_bits() + 1),
        ]);
    }
    let mut deltas = vec![
        Vector::zeros(),
        vector![-0.0, -0.0],
        vector![f64::from_bits(1), 0.0],
        vector![0.0, -f64::from_bits(1)],
    ];
    for bits in STRIDE.to_bits() - 4..=STRIDE.to_bits() + 4 {
        deltas.push(vector![f64::from_bits(bits), 0.0]);
    }
    for bits in 1e-9_f64.to_bits() - 2..=1e-9_f64.to_bits() + 2 {
        deltas.push(vector![f64::from_bits(bits), -0.0]);
    }
    deltas.push(vector![
        f64::from_bits(0x3ffc_cccc_c9d1_4010),
        f64::from_bits(0x3f2a_36e2_eb1c_432d)
    ]);
    for origin in origins {
        for delta in &deltas {
            let mut actual = vec![vector![origin, 0.0], vector![origin + delta.x, delta.y]];
            actual.extend(padding(7, 9, [3.0, 3.0], [3.0, 3.0], 62));
            let mut expected = actual.clone();
            reference_separate(&mut expected);
            // Retain the complete 64-point internal-kernel boundary matrix.
            // Production 255/256 routing is checked independently above.
            let mut attempt = Attempt::Declined;
            let observation = observe(|| attempt = try_dense(&mut actual));
            assert!(matches!(attempt, Attempt::Finished));
            assert_points(&actual, &expected);
            assert_eq!(observation.dense_attempts, 1);
            assert_eq!(observation.dense_declines, 0);
            assert_eq!(observation.dense_completed, 1);
            assert_eq!(observation.dense_areas.len(), 1);
            assert!(observation.dense_fallbacks.is_empty());
        }
    }
}

#[test]
fn dense_requeries_future_neighbor_and_inserts_latest_a_in_full_solver() {
    for stale_a in [false, true] {
        let critical = if stale_a {
            [3.0 / 8.0, 1.0 / 8.0, -65.0 / 32.0]
        } else {
            [3.0 / 8.0, -65.0 / 32.0, 1.0 / 8.0]
        };
        let mut points = vec![vector![critical[0], 0.0], vector![critical[1], 0.0]];
        points.extend(padding(7, 9, [3.0, 3.0], [3.0, 3.0], 61));
        points.push(vector![critical[2], 0.0]);
        if !stale_a {
            assert!((points[63] - points[1]).norm() >= STRIDE);
        }
        points.extend(padding(14, 14, [3.0, 33.0], [3.0, 3.0], 192));
        let observation = full_oracle(points, 0);
        assert_first_area(&observation, 1014);
        assert!(observation.dense_corrections.contains(&(0, 63, 1)));
        if stale_a {
            assert!(observation.dense_corrections.contains(&(0, 1, 0)));
        } else {
            assert!(observation.dense_corrections.contains(&(0, 63, 0)));
            let pairs = phase_zero_pairs(&observation);
            let first = pairs.iter().position(|pair| *pair == (63, 0)).unwrap();
            let second = pairs.iter().position(|pair| *pair == (63, 1)).unwrap();
            assert!(first < second);
            assert!(observation.dense_epochs.contains(&(0, 63, 1)));
        }
    }
}

#[test]
fn dense_numeric_a_and_b_escape_resume_after_both_original_writes() {
    let bound = 1_099_511_627_776.0;
    for escape_b in [false, true] {
        let (b, a) = if escape_b {
            (bound, bound - 0.25)
        } else {
            (bound - 0.25, bound)
        };
        let mut points = vec![vector![b, 0.0]];
        points.extend(padding(7, 9, [bound - 3.0, 3.0], [-3.0, 3.0], 62));
        points.push(vector![a, 0.0]);
        points.extend(padding(14, 14, [bound - 3.0, 33.0], [-3.0, 3.0], 192));
        let observation = full_oracle(points, 0);
        assert_first_area(&observation, 936);
        assert_first_fallback(&observation, 63, 1, DenseFallback::PointMapping);
        assert_eq!(
            observation
                .dense_corrections
                .iter()
                .filter(|&&entry| entry == (0, 63, 0))
                .count(),
            1
        );
    }
}

#[test]
fn dense_runtime_bucket_capacity_and_rowend_overflow_keep_exact_frontier() {
    let background = padding(6, 9, [3.0, 6.0], [3.0, 3.0], 54);
    let mut moved_b = vec![vector![17.0 / 8.0, 17.0 / 8.0]];
    moved_b.extend(vec![Vector::zeros(); 8]);
    moved_b.extend(background.iter().copied());
    moved_b.push(vector![19.0 / 8.0, 19.0 / 8.0]);
    moved_b.extend(padding(14, 14, [3.0, 36.0], [3.0, 3.0], 192));
    let observation = full_oracle(moved_b, 0);
    assert_first_area(&observation, 960);
    assert_first_fallback(&observation, 63, 1, DenseFallback::Relocation);
    assert!(observation.dense_corrections.contains(&(0, 63, 0)));

    let mut inserted_a = vec![Vector::zeros(); 8];
    inserted_a.extend(background);
    inserted_a.push(vector![19.0 / 8.0, 19.0 / 8.0]);
    inserted_a.push(vector![17.0 / 8.0, 17.0 / 8.0]);
    // The internal kernel still covers an empty suffix at the original end.
    let mut internal = inserted_a.clone();
    let mut expected = internal.clone();
    reference_separate(&mut expected);
    let internal_observation = with_dense_trace(|| {
        observe(|| assert!(matches!(try_dense(&mut internal), Attempt::Finished)))
    });
    assert_points(&internal, &expected);
    assert_eq!(
        internal_observation.dense_fallbacks,
        vec![(0, 64, 0, DenseFallback::RowEndCapacity)]
    );
    assert!(internal_observation.dense_suffix_pairs.is_empty());
    inserted_a.extend(padding(14, 14, [3.0, 36.0], [3.0, 3.0], 192));
    let observation = full_oracle(inserted_a, 0);
    assert_first_area(&observation, 960);
    assert_first_fallback(&observation, 64, 0, DenseFallback::RowEndCapacity);
    assert!(observation.dense_corrections.contains(&(0, 63, 62)));
}

#[test]
fn dense_padding_edge_accepts_offgrid_neighbor_and_callbacks_rebuild_each_phase() {
    let mut points = vec![vector![13.0 / 8.0, 0.0]];
    points.extend((1..=62).map(|i| vector![0.0, 2.5 * i as f64]));
    points.push(vector![15.0 / 8.0, 0.0]);
    // Extend to the left so the original right padding edge stays an edge.
    points.extend(padding(5, 39, [-6.0, 3.0], [-3.0, 3.0], 192));
    let observation = full_oracle(points, 0);
    assert_first_area(&observation, 960);
    assert!(observation.dense_corrections.contains(&(0, 63, 0)));
    assert!(observation.dense_fallbacks.iter().all(|entry| entry.0 != 0));
    assert!(observation.dense_completed > 0);

    let mut points = padding(8, 8, [0.0, 0.0], [STRIDE, STRIDE], 64);
    points.extend(padding(14, 14, [3.0, 33.0], [3.0, 3.0], 192));
    let observation = full_oracle(points, 3);
    assert_eq!(observation.dense_attempts, 4);
    assert_eq!(observation.dense_areas.first(), Some(&(0, 936)));
    assert_eq!(observation.dense_declines, 3);
}

fn reference_suffix(points: &mut [Vector<f64>], at: Resume) {
    for a in at.a..points.len() {
        let first_b = if a == at.a { at.b } else { 0 };
        for b in first_b..a {
            let delta = points[a] - points[b];
            let distance = delta.norm();
            if distance > 1e-9 && distance < STRIDE {
                let correction = delta * ((STRIDE - distance) * 0.25 / distance);
                points[a] += correction;
                points[b] -= correction;
            }
        }
    }
}

#[test]
fn dense_actual_baseline_suffix_matches_old_at_every_small_frontier_and_avx_tail() {
    for count in (0_usize..=9).chain(16..=25) {
        for mode in 0..3 {
            let mut initial = (0..count)
                .map(|i| {
                    vector![
                        if i.is_multiple_of(2) {
                            i as f64 * 0.2
                        } else {
                            40.0 + i as f64 * 4.0
                        },
                        (i % 3) as f64 * 0.25
                    ]
                })
                .collect::<Vec<_>>();
            if count > 4 && mode == 1 {
                initial[3].x = f64::INFINITY;
            }
            if count > 4 && mode == 2 {
                initial[4].y = f64::from_bits(0x7ff8_0000_0000_1234);
            }
            for a in 0..=count {
                let last_b = if a == count { 0 } else { a };
                for b in 0..=last_b {
                    let at = Resume { a, b };
                    let mut actual = initial.clone();
                    let mut expected = initial.clone();
                    reference_suffix(&mut expected, at);
                    resume_for_test(&mut actual, at);
                    assert_points(&actual, &expected);
                }
            }
        }
    }
    let mut initial = vec![
        vector![100.0, 0.0],
        vector![1.0, 0.0],
        vector![-1.9, 0.0],
        vector![200.0, 0.0],
        vector![300.0, 0.0],
        Vector::zeros(),
    ];
    let mut expected = initial.clone();
    reference_suffix(&mut expected, Resume { a: 5, b: 0 });
    resume_for_test(&mut initial, Resume { a: 5, b: 0 });
    assert_points(&initial, &expected);
}

#[test]
fn dense_complete_solver_randomized_moving_topology_and_phase_state_bits() {
    let mut seed = 0x8a2d_40b3_5c17_e609_u64;
    for case in 0..8 {
        // Keep small moving controls on the baseline, and cover dense production
        // with the same full-state oracle on larger moving topologies.
        let side = if case < 4 {
            8 + case % 3
        } else {
            16 + case % 3
        };
        let mut actual = lattice(side);
        for point in &mut actual.points {
            for coordinate in point.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *coordinate += ((seed >> 11) as f64 / (1_u64 << 53) as f64 - 0.5) * 0.4;
            }
        }
        for (i, velocity) in actual.velocities.iter_mut().enumerate() {
            *velocity = vector![(i % 3) as f64 - 1.0, -0.25];
        }
        let mut expected = duplicate(&actual);
        for _ in 0..2 {
            let observation = compare_step(
                &mut actual,
                &mut expected,
                1.0 / 60.0,
                vector![0.25, -2.0],
                [0.0, 0.5, 2.5, 3.75][case % 4],
                case % 4,
            );
            assert_eq!(observation.dense_attempts, if side < 16 { 0 } else { 4 });
        }
    }
}
