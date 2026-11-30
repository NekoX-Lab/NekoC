//! Differential coverage for the separation prefilter, not a new soft-body oracle.
use super::*;

#[derive(Default, Debug)]
struct Observation {
    avx_entries: usize,
    coincident_skips: usize,
    coincident_comparisons: usize,
    batches: Vec<(usize, usize, bool)>,
    phases: Vec<(u8, Vec<u64>)>,
    dense_attempts: usize,
    dense_declines: usize,
    dense_areas: Vec<(usize, usize)>,
    dense_completed: usize,
    dense_fallbacks: Vec<(usize, usize, usize, DenseFallback)>,
    dense_pairs: Vec<(usize, usize, usize)>,
    dense_corrections: Vec<(usize, usize, usize)>,
    dense_epochs: Vec<(usize, usize, usize)>,
    dense_suffix_pairs: Vec<(usize, usize, usize)>,
    dense_trace: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DenseFallback {
    PointMapping,
    Relocation,
    RowEndMapping,
    RowEndCapacity,
}

std::thread_local! {
    static DENSE_TRACE_REQUESTED: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
    static OBSERVATION: std::cell::RefCell<Option<Observation>> = const {
        std::cell::RefCell::new(None)
    };
}

fn with_dense_trace<T>(run: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            DENSE_TRACE_REQUESTED.with(|flag| flag.set(self.0));
        }
    }
    let reset = Reset(DENSE_TRACE_REQUESTED.with(|flag| flag.replace(true)));
    let result = run();
    drop(reset);
    result
}

fn observe(run: impl FnOnce()) -> Observation {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            OBSERVATION.with(|slot| {
                drop(slot.borrow_mut().take());
            });
        }
    }
    let observation = Observation {
        dense_trace: DENSE_TRACE_REQUESTED.with(|flag| flag.get()),
        ..Observation::default()
    };
    OBSERVATION.with(|slot| assert!(slot.replace(Some(observation)).is_none()));
    let reset = Reset;
    run();
    let result = OBSERVATION.with(|slot| slot.borrow_mut().take().unwrap());
    drop(reset);
    result
}

pub(super) fn dense_trace_enabled() -> bool {
    OBSERVATION.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|state| state.dense_trace)
    })
}

pub(super) fn record_dense_attempt() {
    OBSERVATION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.dense_attempts += 1;
        }
    });
}

pub(super) fn record_dense_decline() {
    OBSERVATION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.dense_declines += 1;
        }
    });
}

pub(super) fn record_dense_prepared(area: usize) {
    OBSERVATION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.dense_areas.push((state.dense_attempts - 1, area));
        }
    });
}

pub(super) fn record_dense_completed() {
    OBSERVATION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.dense_completed += 1;
        }
    });
}

pub(super) fn record_dense_fallback(a: usize, b: usize, reason: DenseFallback) {
    OBSERVATION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state
                .dense_fallbacks
                .push((state.dense_attempts - 1, a, b, reason));
        }
    });
}

enum DenseTraceKind {
    Pair,
    Correction,
    Epoch,
    Suffix,
}

fn record_dense_trace(a: usize, b: usize, kind: DenseTraceKind) {
    OBSERVATION.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut().filter(|state| state.dense_trace) {
            let event = (state.dense_attempts.saturating_sub(1), a, b);
            match kind {
                DenseTraceKind::Pair => state.dense_pairs.push(event),
                DenseTraceKind::Correction => state.dense_corrections.push(event),
                DenseTraceKind::Epoch => state.dense_epochs.push(event),
                DenseTraceKind::Suffix => state.dense_suffix_pairs.push(event),
            }
        }
    });
}

pub(super) fn record_dense_pair(a: usize, b: usize) {
    record_dense_trace(a, b, DenseTraceKind::Pair);
}

pub(super) fn record_dense_correction(a: usize, b: usize) {
    record_dense_trace(a, b, DenseTraceKind::Correction);
}

pub(super) fn record_dense_epoch(a: usize, cursor: usize) {
    record_dense_trace(a, cursor, DenseTraceKind::Epoch);
}

pub(super) fn record_dense_suffix_pair(a: usize, b: usize) {
    record_dense_trace(a, b, DenseTraceKind::Suffix);
}

#[path = "physics_soft_dense_tests.rs"]
mod dense_tests;

#[cfg(target_arch = "x86_64")]
pub(super) fn record_avx_entry() {
    OBSERVATION.with(|slot| {
        if let Some(observation) = slot.borrow_mut().as_mut() {
            observation.avx_entries += 1;
        }
    });
}

#[cfg(target_arch = "x86_64")]
pub(super) fn record_batch(a: usize, b: usize, all_far: bool) {
    OBSERVATION.with(|slot| {
        if let Some(observation) = slot.borrow_mut().as_mut() {
            observation.batches.push((a, b, all_far));
        }
    });
}

pub(super) fn record_coincident_skip() {
    OBSERVATION.with(|slot| {
        if let Some(observation) = slot.borrow_mut().as_mut() {
            observation.coincident_skips += 1;
        }
    });
}

pub(super) fn record_coincident_comparison() {
    OBSERVATION.with(|slot| {
        if let Some(observation) = slot.borrow_mut().as_mut() {
            observation.coincident_comparisons += 1;
        }
    });
}

pub(super) fn record_phase(particles: &Particles, phase: u8) {
    OBSERVATION.with(|slot| {
        if let Some(observation) = slot.borrow_mut().as_mut() {
            let mut bits = Vec::new();
            for values in [&particles.points, &particles.velocities, &particles.rest] {
                bits.push(values.len() as u64);
                for value in values {
                    bits.extend(vector_bits(value));
                }
            }
            bits.extend(particles.rest_size.map(f64::to_bits));
            bits.push(particles.triangles.len() as u64);
            for triangle in &particles.triangles {
                bits.extend(triangle.map(|index| index as u64));
            }
            bits.extend(vector_bits(&particles.anchor_offset));
            bits.extend(vector_bits(&particles.pose.translation.vector));
            bits.extend([
                particles.pose.rotation.re.to_bits(),
                particles.pose.rotation.im.to_bits(),
            ]);
            observation.phases.push((phase, bits));
        }
    });
}

// Frozen a3b0b389881deb0c1f7efa6b3b48c79b26b0723d Particles::step.
// The method binding is renamed and passive phase records are inserted.
// Arithmetic, branches, callback order and point-write order are unchanged.
fn reference_step(
    particles: &mut Particles,
    dt: f64,
    gravity: Vector<f64>,
    strength: f64,
    mut collide: impl FnMut(Vector<f64>, &mut Vector<f64>, &mut Vector<f64>),
) {
    let iterations = 4;
    let h = dt / iterations as f64;
    let stiffness = 1.0 - (-strength.max(0.0) * h * 12.0).exp();
    for _ in 0..iterations {
        let previous = particles.points.clone();
        for (p, v) in particles.points.iter_mut().zip(&mut particles.velocities) {
            *v += gravity * h;
            let speed = v.norm();
            if speed > STRIDE / h {
                *v *= STRIDE / h / speed;
            }
            *p += *v * h;
        }
        record_phase(particles, 0);
        let mut correction = vec![Vector::zeros(); particles.points.len()];
        let mut weights = vec![0.0_f64; particles.points.len()];
        for triangle in &particles.triangles {
            let center = triangle
                .iter()
                .map(|&i| particles.points[i])
                .sum::<Vector<f64>>()
                / 3.0;
            let rest_center = triangle
                .iter()
                .map(|&i| particles.rest[i])
                .sum::<Vector<f64>>()
                / 3.0;
            let (mut dot, mut cross) = (0.0, 0.0);
            for &i in triangle {
                let a = particles.rest[i] - rest_center;
                let b = particles.points[i] - center;
                dot += a.dot(&b);
                cross += a.x * b.y - a.y * b.x;
            }
            let rotation = Rotation::new(cross.atan2(dot));
            for &i in triangle {
                correction[i] += (center + rotation * (particles.rest[i] - rest_center)
                    - particles.points[i])
                    * stiffness;
                weights[i] += 1.0;
            }
        }
        for i in 0..particles.points.len() {
            particles.points[i] += correction[i] / weights[i].max(1.0);
        }
        record_phase(particles, 1);
        // Particle radius is a contact radius, not the lattice spacing.
        // Use stride here to avoid expanding the rest lattice every frame.
        for a in 0..particles.points.len() {
            for b in 0..a {
                let delta = particles.points[a] - particles.points[b];
                let distance = delta.norm();
                if distance > 1e-9 && distance < STRIDE {
                    let correction = delta * ((STRIDE - distance) * 0.25 / distance);
                    particles.points[a] += correction;
                    particles.points[b] -= correction;
                }
            }
        }
        record_phase(particles, 2);
        for ((p, v), old) in particles
            .points
            .iter_mut()
            .zip(&mut particles.velocities)
            .zip(previous)
        {
            *v = (*p - old) / h;
            collide(old, p, v);
        }
        record_phase(particles, 3);
    }
    let center = particles.points[particles.points.len() / 2];
    // Official rotation follows the first particle relative to the anchor,
    // not a least-squares rigid fit (source anchor in soft documentation).
    let first = particles.points[0] - center;
    let initial = particles.rest[0] - particles.anchor_offset;
    let rotation = Rotation::new(first.y.atan2(first.x) - initial.y.atan2(initial.x));
    particles.pose = Isometry::from_parts(
        Translation::from(center - rotation * particles.anchor_offset),
        rotation,
    );
    record_phase(particles, 4);
}

fn duplicate(source: &Particles) -> Particles {
    Particles {
        points: source.points.clone(),
        velocities: source.velocities.clone(),
        rest: source.rest.clone(),
        rest_size: source.rest_size,
        triangles: source.triangles.clone(),
        anchor_offset: source.anchor_offset,
        pose: source.pose,
    }
}

fn vector_bits(v: &Vector<f64>) -> [u64; 2] {
    [v.x.to_bits(), v.y.to_bits()]
}

fn assert_state(actual: &Particles, expected: &Particles) {
    assert_eq!(
        actual.points.iter().map(vector_bits).collect::<Vec<_>>(),
        expected.points.iter().map(vector_bits).collect::<Vec<_>>()
    );
    assert_eq!(
        actual
            .velocities
            .iter()
            .map(vector_bits)
            .collect::<Vec<_>>(),
        expected
            .velocities
            .iter()
            .map(vector_bits)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        actual.rest.iter().map(vector_bits).collect::<Vec<_>>(),
        expected.rest.iter().map(vector_bits).collect::<Vec<_>>()
    );
    assert_eq!(
        actual.rest_size.map(f64::to_bits),
        expected.rest_size.map(f64::to_bits)
    );
    assert_eq!(actual.triangles, expected.triangles);
    assert_eq!(
        vector_bits(&actual.anchor_offset),
        vector_bits(&expected.anchor_offset)
    );
    assert_eq!(
        vector_bits(&actual.pose.translation.vector),
        vector_bits(&expected.pose.translation.vector)
    );
    assert_eq!(
        [
            actual.pose.rotation.re.to_bits(),
            actual.pose.rotation.im.to_bits()
        ],
        [
            expected.pose.rotation.re.to_bits(),
            expected.pose.rotation.im.to_bits()
        ]
    );
}

fn lattice(side: usize) -> Particles {
    Particles::new(
        Some(&super::super::super::Costume {
            width: (side as f64 - 0.5) * STRIDE,
            height: (side as f64 - 0.5) * STRIDE,
            mask: Some((1, 1, vec![1])),
            ..Default::default()
        }),
        [1.0; 2],
        Isometry::identity(),
        Vector::zeros(),
    )
    .unwrap()
}

type Event = [u64; 10];

fn collision(
    mode: usize,
    visit: usize,
    old: Vector<f64>,
    point: &mut Vector<f64>,
    velocity: &mut Vector<f64>,
) -> Event {
    let before_point = vector_bits(point);
    let before_velocity = vector_bits(velocity);
    if mode == 1 && point.y < -4.0 {
        point.y = -4.0;
        velocity.y = velocity.y.max(0.0);
    }
    if mode == 2 {
        if point.x > 5.0 {
            point.x = 10.0 - point.x;
            velocity.x = -velocity.x * 0.75;
        }
        if point.y < -1.25 && velocity.y < 0.0 {
            point.y = -1.25;
            velocity.y *= -0.5;
        }
    }
    if mode == 3 && visit.is_multiple_of(7) {
        point.x = f64::from_bits(0x7ff8_0000_0000_1234);
    }
    [
        old.x.to_bits(),
        old.y.to_bits(),
        before_point[0],
        before_point[1],
        before_velocity[0],
        before_velocity[1],
        point.x.to_bits(),
        point.y.to_bits(),
        velocity.x.to_bits(),
        velocity.y.to_bits(),
    ]
}

fn compare_step(
    actual: &mut Particles,
    expected: &mut Particles,
    dt: f64,
    gravity: Vector<f64>,
    strength: f64,
    mode: usize,
) -> Observation {
    let count = actual.points.len();
    let mut actual_events = Vec::new();
    let mut expected_events = Vec::new();
    let actual_observation = observe(|| {
        actual.step(dt, gravity, strength, |old, point, velocity| {
            actual_events.push(collision(mode, actual_events.len(), old, point, velocity));
        });
    });
    let expected_observation = observe(|| {
        reference_step(expected, dt, gravity, strength, |old, point, velocity| {
            expected_events.push(collision(mode, expected_events.len(), old, point, velocity));
        });
    });
    assert_eq!(actual_observation.phases.len(), 17);
    assert_eq!(expected_observation.phases.len(), 17);
    assert_eq!(actual_observation.phases, expected_observation.phases);
    assert_eq!(actual_events.len(), count * 4);
    assert_eq!(expected_events.len(), count * 4);
    // Each chunk records every particle after collision in one substep. No
    // callback mutates another particle, so it captures the complete points /
    // velocities phase state as well as callback order and incoming arguments.
    for (a, b) in actual_events
        .chunks(count)
        .zip(expected_events.chunks(count))
    {
        assert_eq!(a, b);
    }
    assert_state(actual, expected);
    actual_observation
}

fn reference_separate(points: &mut [Vector<f64>]) {
    for a in 0..points.len() {
        for b in 0..a {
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

fn assert_points(actual: &[Vector<f64>], expected: &[Vector<f64>]) {
    assert_eq!(
        actual.iter().map(vector_bits).collect::<Vec<_>>(),
        expected.iter().map(vector_bits).collect::<Vec<_>>()
    );
}

#[test]
fn avx_solver_observer_proves_dispatch_and_collapsed_zero_attempts() {
    let mut actual = lattice(4);
    actual.triangles.clear();
    for (index, point) in actual.points.iter_mut().enumerate() {
        *point = vector![index as f64 * 4.0, 0.0];
    }
    let mut expected = duplicate(&actual);
    let far = compare_step(
        &mut actual,
        &mut expected,
        1.0 / 60.0,
        Vector::zeros(),
        0.0,
        0,
    );
    assert_eq!(far.coincident_skips, 0);
    assert_eq!(far.coincident_comparisons, 0);
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx") {
        assert_eq!(far.avx_entries, 4);
        assert!(far.batches.iter().any(|batch| batch.2));
    } else {
        assert_eq!(far.avx_entries, 0);
        assert!(far.batches.is_empty());
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        assert_eq!(far.avx_entries, 0);
        assert!(far.batches.is_empty());
    }
    actual.points.fill(Vector::zeros());
    actual.velocities.fill(Vector::zeros());
    let mut expected = duplicate(&actual);
    let collapsed = compare_step(
        &mut actual,
        &mut expected,
        1.0 / 60.0,
        Vector::zeros(),
        0.0,
        0,
    );
    assert!(collapsed.batches.is_empty());
    assert_eq!(collapsed.avx_entries, far.avx_entries);
    assert_eq!(collapsed.coincident_skips, 0);
    assert_eq!(collapsed.coincident_comparisons, 0);
}

#[test]
fn coincident_separation_keeps_signed_bits_and_size_boundaries() {
    for length in [0, 1, 2, 16, 31, 32, 33, 64] {
        for coordinate in [
            0.0,
            -0.0,
            f64::from_bits(1),
            f64::MIN_POSITIVE,
            -3.25,
            f64::MAX,
        ] {
            let mut actual = vec![vector![coordinate, coordinate]; length];
            if coordinate == 0.0 {
                for (index, point) in actual.iter_mut().enumerate() {
                    point.x = if index.is_multiple_of(2) { -0.0 } else { 0.0 };
                    point.y = if index.is_multiple_of(3) { -0.0 } else { 0.0 };
                }
            }
            let original = actual.clone();
            let mut expected = actual.clone();
            reference_separate(&mut expected);
            let observation = observe(|| separate(&mut actual));
            assert_points(&actual, &expected);
            assert_points(&actual, &original);
            if length >= COINCIDENT_MIN_POINTS {
                assert_eq!(observation.coincident_skips, 1);
                assert_eq!(observation.coincident_comparisons, length - 1);
                assert_eq!(observation.avx_entries, 0);
            } else {
                assert_eq!(observation.coincident_skips, 0);
                assert_eq!(observation.coincident_comparisons, 0);
            }
            assert!(observation.batches.is_empty());
        }
    }
    let mut actual = vec![Vector::zeros(); 1024];
    let mut expected = actual.clone();
    reference_separate(&mut expected);
    let observation = observe(|| separate(&mut actual));
    assert_points(&actual, &expected);
    assert_eq!(observation.coincident_skips, 1);
    assert_eq!(observation.coincident_comparisons, 1023);
    assert_eq!(observation.avx_entries, 0);
}

#[test]
fn coincident_rejects_last_difference_and_nonfinite_and_grid_exits_early() {
    for case in 0..7 {
        let mut actual = vec![vector![5.0, -3.0]; 64];
        match case {
            0 => actual[63].x = f64::from_bits(5.0_f64.to_bits() + 1),
            1 => actual[63].y = f64::INFINITY,
            2 => actual[63].x = f64::from_bits(0x7ff8_0000_0000_1234),
            3 => actual.fill(vector![f64::INFINITY, 0.0]),
            4 => actual.fill(vector![0.0, f64::NEG_INFINITY]),
            5 => actual.fill(vector![f64::from_bits(0x7ff8_0000_0000_1234), 0.0]),
            _ => {
                for (index, point) in actual.iter_mut().enumerate() {
                    *point = vector![index as f64 * 4.0, 0.0];
                }
            }
        }
        let mut expected = actual.clone();
        reference_separate(&mut expected);
        let observation = observe(|| separate(&mut actual));
        assert_points(&actual, &expected);
        assert_eq!(observation.coincident_skips, 0);
        assert_eq!(
            observation.coincident_comparisons,
            match case {
                0..=2 => 63,
                3..=5 => 0,
                _ => 1,
            }
        );
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx") {
            assert_eq!(observation.avx_entries, 1);
        }
    }
}

fn coincident_particles(count: usize, pattern: usize) -> Particles {
    let mut particles = lattice(8);
    particles.points.truncate(count);
    particles.rest.truncate(count);
    particles.velocities.truncate(count);
    particles.velocities.fill(Vector::zeros());
    particles.triangles.clear();
    for (index, point) in particles.points.iter_mut().enumerate() {
        *point = match pattern {
            0 => Vector::zeros(),
            1 => vector![
                if index.is_multiple_of(2) { -0.0 } else { 0.0 },
                if index.is_multiple_of(3) { 0.0 } else { -0.0 }
            ],
            2 => vector![6.0, -5.0],
            _ => vector![1e22, 1e22],
        };
    }
    particles
}

#[test]
fn coincident_full_solver_keeps_all_phases_callbacks_and_small_n() {
    for count in [3, 16, 31, 32, 33, 64] {
        for pattern in 0..4 {
            let mut actual = coincident_particles(count, pattern);
            let mut expected = duplicate(&actual);
            let observation = compare_step(
                &mut actual,
                &mut expected,
                1.0 / 60.0,
                Vector::zeros(),
                0.0,
                if pattern == 2 { 1 } else { 0 },
            );
            assert_eq!(
                observation.coincident_skips,
                if count >= COINCIDENT_MIN_POINTS { 4 } else { 0 }
            );
        }
    }
    // Retain actual constructor topology: triangle projection still runs before
    // the per-phase check, and every subsequent velocity/collision phase runs.
    let mut actual = lattice(8);
    actual.points.fill(vector![6.0, -5.0]);
    actual.velocities.fill(Vector::zeros());
    let mut expected = duplicate(&actual);
    let observation = compare_step(
        &mut actual,
        &mut expected,
        1.0 / 60.0,
        Vector::zeros(),
        0.0,
        0,
    );
    assert_eq!(observation.coincident_skips, 4);
}

#[test]
fn coincident_nonfinite_full_solver_and_callback_escape_recheck_each_phase() {
    for coordinate in [
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7ff8_0000_0000_1234),
    ] {
        let mut actual = coincident_particles(32, 0);
        actual.points.fill(vector![coordinate, 0.0]);
        let mut expected = duplicate(&actual);
        let observation = compare_step(
            &mut actual,
            &mut expected,
            1.0 / 60.0,
            Vector::zeros(),
            0.0,
            0,
        );
        assert_eq!(observation.coincident_skips, 0);
    }
    let mut actual = coincident_particles(32, 0);
    actual.points[31].x = f64::from_bits(1);
    let mut expected = duplicate(&actual);
    let observation = compare_step(
        &mut actual,
        &mut expected,
        1.0 / 60.0,
        Vector::zeros(),
        0.0,
        0,
    );
    assert_eq!(observation.coincident_skips, 0);
    let mut actual = coincident_particles(64, 0);
    let mut expected = duplicate(&actual);
    let observation = compare_step(
        &mut actual,
        &mut expected,
        1.0 / 60.0,
        Vector::zeros(),
        0.0,
        3,
    );
    assert_eq!(observation.coincident_skips, 1);
}

#[test]
fn avx_failed_batch_reloads_i_after_near_pair_before_later_pair() {
    // Earlier rows are all far. On row a=5, b=0 enables lookahead; b=1
    // is near and moves a left, making previously far b=2 become near.
    let initial = vec![
        vector![100.0, 0.0],
        vector![1.0, 0.0],
        vector![-1.9, 0.0],
        vector![200.0, 0.0],
        vector![300.0, 0.0],
        Vector::zeros(),
    ];
    let mut actual = initial.clone();
    assert!((actual[5] - actual[2]).norm_squared() >= STRIDE_SQUARED);
    let initial_b2 = vector_bits(&actual[2]);
    let mut expected = actual.clone();
    reference_separate(&mut expected);
    let observation = observe(|| separate(&mut actual));
    assert_points(&actual, &expected);
    assert_ne!(vector_bits(&actual[2]), initial_b2);
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx") {
        assert!(observation.batches.contains(&(5, 1, false)));
    }
    #[cfg(not(target_arch = "x86_64"))]
    assert!(observation.batches.is_empty());

    let mut full = lattice(3);
    full.points = initial;
    full.rest.truncate(6);
    full.velocities = vec![Vector::zeros(); 6];
    full.triangles.clear();
    let mut expected = duplicate(&full);
    let full_observation = compare_step(
        &mut full,
        &mut expected,
        1.0 / 60.0,
        Vector::zeros(),
        0.0,
        0,
    );
    // Phase 2 starts with point count followed by each point's x/y bits.
    assert_ne!(full_observation.phases[2].1[5], initial_b2[0]);
}

#[test]
fn avx_mixed_alternating_and_all_short_tails_keep_full_solver_phases() {
    for tail in 0..=9 {
        for mode in 0..4 {
            let mut actual = lattice(5);
            let count = 10 + tail;
            actual.points.truncate(count);
            actual.rest.truncate(count);
            actual.velocities.truncate(count);
            actual.triangles.clear();
            for (index, point) in actual.points.iter_mut().enumerate() {
                let x = if index.is_multiple_of(2) {
                    index as f64 * 0.2
                } else {
                    40.0 + index as f64 * 4.0
                };
                *point = vector![x, (index % 3) as f64 * 0.25];
            }
            if mode == 1 {
                actual.points[3].x = f64::INFINITY;
            }
            if mode == 2 {
                actual.points[4].y = f64::from_bits(0x7ff8_0000_0000_1234);
            }
            for (index, velocity) in actual.velocities.iter_mut().enumerate() {
                *velocity = vector![(index % 3) as f64 - 1.0, -0.25];
            }
            let mut expected = duplicate(&actual);
            for _ in 0..3 {
                compare_step(
                    &mut actual,
                    &mut expected,
                    1.0 / 60.0,
                    vector![0.25, -2.0],
                    0.0,
                    mode,
                );
            }
        }
    }
    for length in 0..=9 {
        let mut actual: Vec<_> = (0..length)
            .map(|index| vector![index as f64 * 0.75, (index % 2) as f64 * 4.0])
            .collect();
        let mut expected = actual.clone();
        reference_separate(&mut expected);
        separate(&mut actual);
        assert_points(&actual, &expected);
        let mut scalar = expected.clone();
        let mut old = expected;
        separate_scalar(&mut scalar);
        reference_separate(&mut old);
        assert_points(&scalar, &old);
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn avx_four_far_guard_matches_actual_norm_squared_at_boundaries_and_nonfinite() {
    if !std::is_x86_feature_detected!("avx") {
        return;
    }
    let check = |deltas: [Vector<f64>; 4]| {
        let mut points: Vec<_> = deltas.into_iter().map(|delta| -delta).collect();
        points.push(Vector::zeros());
        let expected = (0..4).all(|b| (points[4] - points[b]).norm_squared() >= STRIDE_SQUARED);
        // SAFETY: standard runtime detection above includes OS AVX support.
        assert_eq!(unsafe { four_far_avx(&points, 4, 0) }, expected);
    };
    for bits in STRIDE.to_bits() - 64..=STRIDE.to_bits() + 64 {
        for lane in 0..4 {
            let mut deltas = [vector![4.0, 0.0]; 4];
            deltas[lane] = vector![f64::from_bits(bits), 0.0];
            check(deltas);
        }
    }
    for value in [
        0.0,
        -0.0,
        f64::from_bits(1),
        1e-9,
        f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7ff8_0000_0000_1234),
    ] {
        for lane in 0..4 {
            for other in [0.0, value] {
                let mut deltas = [vector![4.0, 0.0]; 4];
                deltas[lane] = vector![value, other];
                check(deltas);
            }
        }
    }
    let q = 2.0_f64.powi(-28);
    let u = 2.0_f64.powi(-52);
    let x = 1.0 + 3.0 * q;
    let y = 5.0 * q;
    let base = 1.0 + 6.0 * q;
    assert_eq!(
        vector![x, y].norm_squared().to_bits(),
        (base + 3.0 * u).to_bits()
    );
    assert_eq!(x.mul_add(x, y * y).to_bits(), (base + 2.0 * u).to_bits());
    for lane in 0..4 {
        let mut deltas = [vector![4.0, 0.0]; 4];
        deltas[lane] = vector![
            f64::from_bits(0x3ffc_cccc_c9d1_4010),
            f64::from_bits(0x3f2a_36e2_eb1c_432d)
        ];
        check(deltas);
    }
    let mut state = 0x9b05_688c_2b3e_6c1f_u64;
    for _ in 0..512 {
        let mut deltas = [Vector::zeros(); 4];
        for delta in &mut deltas {
            for value in delta.iter_mut() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *value = f64::from_bits(state);
            }
        }
        check(deltas);
    }
}

#[test]
fn squared_separation_gate_keeps_strict_sqrt_boundary_and_nonfinite_behavior() {
    assert_eq!(STRIDE_SQUARED.sqrt().to_bits(), STRIDE.to_bits());
    let compare = |delta: Vector<f64>| {
        let old = delta.norm();
        let squared = delta.norm_squared();
        let old_updates = old > 1e-9 && old < STRIDE;
        if squared >= STRIDE_SQUARED {
            assert!(!old_updates);
        } else {
            let current = squared.sqrt();
            assert_eq!(current.to_bits(), old.to_bits());
            assert_eq!(current > 1e-9 && current < STRIDE, old_updates);
        }
    };
    for value in [
        0.0,
        -0.0,
        f64::from_bits(1),
        1e-12,
        1e-9,
        f64::MIN_POSITIVE,
        STRIDE,
        -STRIDE,
        f64::MAX,
        -f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7ff8_0000_0000_1234),
    ] {
        for other in [0.0, -0.0, value] {
            compare(vector![value, other]);
        }
    }
    for bits in STRIDE.to_bits() - 32..=STRIDE.to_bits() + 32 {
        compare(vector![f64::from_bits(bits), 0.0]);
    }
    for bits in STRIDE_SQUARED.to_bits() - 32..=STRIDE_SQUARED.to_bits() + 32 {
        let squared = f64::from_bits(bits);
        if squared >= STRIDE_SQUARED {
            assert!(squared.sqrt() >= STRIDE);
        }
    }
    // This real delta is below the squared threshold but sqrt rounds up to
    // STRIDE. Replacing the original final comparison would be incorrect.
    let delta = vector![
        f64::from_bits(0x3ffc_cccc_c9d1_4010),
        f64::from_bits(0x3f2a_36e2_eb1c_432d)
    ];
    assert!(delta.norm_squared() < STRIDE_SQUARED);
    assert_eq!(delta.norm().to_bits(), STRIDE.to_bits());
    compare(delta);
}

#[test]
fn separation_prefilter_matches_frozen_particles_at_every_phase_and_callback() {
    let mut seed = 0x7a1d_38e4_9c25_b607u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    for case in 0..48 {
        let mut actual = lattice(3 + case % 4);
        for point in &mut actual.points {
            point.x += (random() - 0.5) * 1.5;
            point.y += (random() - 0.5) * 1.5;
        }
        for velocity in &mut actual.velocities {
            *velocity = vector![(random() - 0.5) * 5.0, (random() - 0.5) * 5.0];
        }
        let mut expected = duplicate(&actual);
        for _ in 0..5 {
            compare_step(
                &mut actual,
                &mut expected,
                [1.0 / 60.0, 1.0 / 120.0][case % 2],
                vector![0.25, -20.0],
                [-3.0, 0.0, 0.5, 3.75][case % 4],
                case % 3,
            );
        }
    }
    // Exercise the constructor's maximum supported lattice, including the
    // sequential roundoff-driven near neighbors of the existing solver.
    let mut actual = lattice(32);
    assert_eq!(actual.points.len(), 1024);
    let mut expected = duplicate(&actual);
    compare_step(
        &mut actual,
        &mut expected,
        1.0 / 60.0,
        Vector::zeros(),
        2.5,
        0,
    );
}

#[test]
fn separation_prefilter_keeps_collapsed_boundary_and_extreme_particles_bitwise() {
    let boundary = vector![
        f64::from_bits(0x3ffc_cccc_c9d1_4010),
        f64::from_bits(0x3f2a_36e2_eb1c_432d)
    ];
    for case in 0..8 {
        let mut actual = lattice(3);
        for point in &mut actual.points {
            *point = match case {
                0 => Vector::zeros(),
                1 => *point * 1e-12,
                2 => *point * 1e-9,
                3 => *point * f64::MAX,
                4 => vector![f64::INFINITY, point.y],
                5 => vector![f64::from_bits(0x7ff8_0000_0000_1234), point.y],
                _ => *point,
            };
        }
        if case == 6 {
            actual.points[0] = Vector::zeros();
            actual.points[1] = boundary;
        }
        let mut expected = duplicate(&actual);
        for dt in [1.0 / 60.0, 0.0, -1.0 / 60.0] {
            compare_step(
                &mut actual,
                &mut expected,
                dt,
                Vector::zeros(),
                if case == 7 { f64::NAN } else { 0.0 },
                if case == 7 { 3 } else { 0 },
            );
        }
    }
}
