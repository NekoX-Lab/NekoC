//! Differential reference frozen from a3b0b38, before target-buffer reuse.
use super::super::{Anim, Engine, Op, Program, Script, ScriptEvent, k4_shake};

fn engine() -> Engine {
    let document = crate::studio::document::Document::blank();
    let mut program = Program::compile(document.value()).unwrap();
    program.ops = vec![Op::Halt];
    program.sources = vec!["visibility-buffer-test".into()];
    program.scripts = vec![Script {
        hat: "visibility-test".into(),
        actor: 1,
        event: ScriptEvent::Start,
        start: 0,
    }];
    let mut engine = Engine::new(program);
    engine.disable_jit();
    engine.start();
    let template = engine.tasks[0].clone();
    engine.tasks = (0..7)
        .map(|index| {
            let mut task = template.clone();
            task.id = index as u64 + 1;
            task
        })
        .collect();
    while engine.sprites.len() < 4 {
        let mut sprite = engine.sprites[1].clone();
        sprite.id = format!("visibility-target-{}", engine.sprites.len());
        engine.sprites.push(sprite);
        engine.dirty.push(false);
    }
    engine
}

fn legacy_tick(engine: &mut Engine, dt: f64) {
    for task in 0..engine.tasks.len() {
        let Some(Anim::EntityVisibility {
            start,
            duration,
            targets,
            show,
        }) = engine.tasks[task].anim.clone()
        else {
            continue;
        };
        if engine.time <= start {
            continue;
        }
        let finished = engine.time - start + 1e-12 >= duration;
        for (target, from) in targets {
            if !engine.sprites[target].alive {
                continue;
            }
            if finished {
                engine.sprites[target].opacity = 1.0;
                engine.sprites[target].visible = show;
                if !show {
                    engine.input_targets.remove(&engine.sprites[target].id);
                }
            } else {
                let to = if show { 1.0 } else { 0.0 };
                engine.sprites[target].opacity += (to - from) * dt / duration;
            }
            engine.dirty[target] = true;
        }
        if finished {
            engine.tasks[task].anim = None;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AnimationState {
    None,
    Visibility(u64, u64, Vec<(usize, u64)>, bool),
    Other(String),
}

fn animation_state(anim: &Option<Anim>) -> AnimationState {
    match anim {
        None => AnimationState::None,
        Some(Anim::EntityVisibility {
            start,
            duration,
            targets,
            show,
        }) => AnimationState::Visibility(
            start.to_bits(),
            duration.to_bits(),
            targets.iter().map(|&(i, n)| (i, n.to_bits())).collect(),
            *show,
        ),
        Some(other) => AnimationState::Other(format!("{other:?}")),
    }
}

fn assert_state(actual: &Engine, expected: &Engine) {
    assert_eq!(actual.debug_snapshot(), expected.debug_snapshot());
    assert_eq!(actual.time.to_bits(), expected.time.to_bits());
    assert_eq!(actual.dirty, expected.dirty);
    assert_eq!(actual.input_targets, expected.input_targets);
    assert_eq!(actual.input_clicks, expected.input_clicks);
    assert_eq!(actual.pointer_down, expected.pointer_down);
    assert_eq!(actual.pointer_clicked, expected.pointer_clicked);
    assert_eq!(actual.pointer_released, expected.pointer_released);
    for (a, b) in actual.sprites.iter().zip(&expected.sprites) {
        assert_eq!(a.opacity.to_bits(), b.opacity.to_bits());
        assert_eq!(a.visible, b.visible);
        assert_eq!(a.alive, b.alive);
    }
    for (a, b) in actual.tasks.iter().zip(&expected.tasks) {
        assert_eq!(a.id, b.id);
        assert_eq!(a.pc, b.pc);
        assert_eq!(a.done, b.done);
        assert_eq!(animation_state(&a.anim), animation_state(&b.anim));
    }
}

fn configure(engine: &mut Engine, start: f64, duration: f64, time: f64, show: bool) {
    engine.time = time;
    engine.dirty.fill(false);
    engine.pointer_down = true;
    engine.pointer_clicked = true;
    engine.pointer_released = false;
    engine.input_targets.clear();
    engine.input_clicks.clear();
    for (index, sprite) in engine.sprites.iter_mut().enumerate() {
        sprite.alive = index != 3;
        sprite.visible = index % 2 == 0;
        sprite.opacity = [0.5, 0.25, -0.0, f64::from_bits(0x7ff8_0000_0000_0042)][index];
        engine
            .input_targets
            .insert(sprite.id.clone(), "held".into());
        engine.input_clicks.insert(sprite.id.clone());
    }
    engine.tasks[0].anim = Some(Anim::EntityVisibility {
        start,
        duration,
        targets: vec![(1, 0.75), (3, 0.9), (2, -0.0), (1, -0.125)],
        show,
    });
    // A stopped caller still contributes its final delta, after the first task.
    engine.tasks[0].done = true;
    engine.tasks[1].anim = Some(Anim::EntityVisibility {
        start,
        duration,
        targets: vec![(2, 0.25), (1, 0.75)],
        show: !show,
    });
    engine.tasks[1].done = false;
    engine.tasks[2].anim = Some(Anim::Glide {
        start,
        duration,
        from: (-1.0, 2.0),
        to: (3.0, -4.0),
    });
    engine.tasks[3].anim = Some(Anim::Fade {
        start,
        duration,
        from: 0.5,
        to: 1.0,
        hide: true,
    });
    engine.tasks[4].anim = Some(Anim::KnMotion);
    engine.tasks[5].anim = Some(Anim::Shake(k4_shake::Shake::new(start, duration)));
    engine.tasks[6].anim = None;
}

#[test]
fn visibility_target_reuse_matches_legacy_for_competition_and_float_boundaries() {
    let mut actual = engine();
    let mut expected = engine();
    let times = [
        f64::NEG_INFINITY,
        -1.0,
        -0.0,
        0.0,
        1e-12,
        0.25,
        1.0 - 2e-12,
        1.0 - 1e-12,
        1.0,
        f64::INFINITY,
        f64::from_bits(0x7ff8_0000_0000_0021),
    ];
    let durations = [
        f64::NEG_INFINITY,
        -1.0,
        -0.0,
        0.0,
        f64::from_bits(1),
        1e-12,
        0.5,
        1.0,
        f64::INFINITY,
        f64::from_bits(0x7ff8_0000_0000_0043),
    ];
    let deltas = [-0.0, 0.0, 0.25, -0.25, f64::INFINITY, f64::NAN];
    for (case, &time) in times.iter().enumerate() {
        for &start in &times {
            for &duration in &durations {
                for &dt in &deltas {
                    configure(&mut actual, start, duration, time, case % 2 == 0);
                    configure(&mut expected, start, duration, time, case % 2 == 0);
                    actual.tick_entity_visibility(dt);
                    legacy_tick(&mut expected, dt);
                    assert_state(&actual, &expected);
                }
            }
        }
    }
}

fn target_buffer(engine: &Engine) -> (*const (usize, f64), usize) {
    let Some(Anim::EntityVisibility { targets, .. }) = &engine.tasks[0].anim else {
        panic!("expected a live visibility blocker");
    };
    (targets.as_ptr(), targets.capacity())
}

#[test]
fn live_visibility_blocker_reuses_its_target_buffer_until_completion() {
    let mut actual = engine();
    let mut expected = engine();
    for engine in [&mut actual, &mut expected] {
        configure(engine, 0.0, 1.0, 0.0, false);
        let mut targets = Vec::with_capacity(128);
        targets.extend((0..64).map(|index| (1, index as f64 / 128.0)));
        engine.tasks[0].anim = Some(Anim::EntityVisibility {
            start: 0.0,
            duration: 1.0,
            targets,
            show: false,
        });
        engine.tasks[1].anim = None;
    }
    let buffer = target_buffer(&actual);
    for time in [0.0, 0.125, 0.25, 0.5, 0.75] {
        actual.time = time;
        expected.time = time;
        actual.tick_entity_visibility(0.125);
        legacy_tick(&mut expected, 0.125);
        assert_state(&actual, &expected);
        assert_eq!(target_buffer(&actual), buffer);
        assert!(actual.entity_visibility_blocked(0));
    }
    actual.time = 1.0;
    expected.time = 1.0;
    actual.tick_entity_visibility(0.125);
    legacy_tick(&mut expected, 0.125);
    assert_state(&actual, &expected);
    assert!(!actual.entity_visibility_blocked(0));
    assert!(!actual.input_targets.contains_key(&actual.sprites[1].id));
    assert!(actual.pointer_down);
}

#[test]
fn nan_visibility_start_still_updates_current_alpha() {
    let mut engine = engine();
    engine.time = 0.0;
    engine.sprites[1].opacity = 0.5;
    engine.tasks[0].anim = Some(Anim::EntityVisibility {
        start: f64::NAN,
        duration: 1.0,
        targets: vec![(1, 0.5)],
        show: false,
    });
    let buffer = target_buffer(&engine);
    engine.tick_entity_visibility(0.25);
    assert_eq!(engine.sprites[1].opacity.to_bits(), 0.375f64.to_bits());
    assert_eq!(target_buffer(&engine), buffer);
}
