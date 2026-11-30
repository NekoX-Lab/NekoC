//! Differential coverage for the separation prefilter, not a new soft-body oracle.
use super::*;

// Frozen a3b0b389881deb0c1f7efa6b3b48c79b26b0723d Particles::step.
// Only the method binding is renamed to a free-function argument.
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
        for ((p, v), old) in particles
            .points
            .iter_mut()
            .zip(&mut particles.velocities)
            .zip(previous)
        {
            *v = (*p - old) / h;
            collide(old, p, v);
        }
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
) {
    let count = actual.points.len();
    let mut actual_events = Vec::new();
    let mut expected_events = Vec::new();
    actual.step(dt, gravity, strength, |old, point, velocity| {
        actual_events.push(collision(mode, actual_events.len(), old, point, velocity));
    });
    reference_step(expected, dt, gravity, strength, |old, point, velocity| {
        expected_events.push(collision(mode, expected_events.len(), old, point, velocity));
    });
    assert_eq!(actual_events.len(), count * 4);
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
