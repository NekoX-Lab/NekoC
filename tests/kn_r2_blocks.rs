//! Original minimal KN fixtures; no third-party works are embedded here.
use nekoc::{
    engine::{Engine, Program},
    studio::document::Document,
};
use serde_json::{Value, json};
use std::time::Duration;

const ACTOR: &str = "nekoc-default-actor";

fn num(value: f64) -> Value {
    json!({"type":"math_number","fields":{"NUM":value}})
}
fn set(name: &str, value: Value) -> Value {
    json!({"type":"variables_set","fields":{"variable":name},"inputs":{"value":value}})
}
fn chain(blocks: Vec<Value>) -> Value {
    blocks
        .into_iter()
        .rev()
        .reduce(|next, mut block| {
            block["next"] = next;
            block
        })
        .unwrap()
}
fn start(blocks: Vec<Value>) -> Value {
    json!({"type":"on_running_group_activated","next":chain(blocks)})
}
fn project(roots: Vec<Value>) -> Value {
    let mut p = Document::blank().value().clone();
    p["actors"]["actorsDict"][ACTOR]["position"] = json!({"x":10,"y":20});
    p["actors"]["actorsDict"][ACTOR]["nekoBlockJsonList"] = json!(roots);
    for name in ["after", "other", "calls"] {
        p["variables"]["variablesDict"][name] =
            json!({"id":name,"name":name,"type":"any","value":0,"isGlobal":true});
    }
    p
}
fn engine(p: &Value, jit: bool) -> Engine {
    let mut vm = Engine::new(Program::compile(p).unwrap());
    vm.use_virtual_clock();
    if !jit {
        vm.disable_jit();
    }
    vm.start();
    vm
}
fn tick(vm: &mut Engine, dt: f64) {
    vm.advance(dt, 100_000, Duration::from_secs(2)).unwrap();
}
fn position(vm: &Engine, actor: &str) -> (f64, f64) {
    let snapshot = vm.debug_snapshot();
    let a = &snapshot["actors"][actor];
    (a["x"].as_f64().unwrap(), a["y"].as_f64().unwrap())
}
fn movement(kind: &str, value: Value) -> Value {
    json!({"type":kind,"inputs":{"steps":value}})
}
fn glide() -> Value {
    json!({"type":"self_glide_to","inputs":{"time":num(0.5),"x":num(100.0),"y":num(0.0)}})
}
fn wait(seconds: f64) -> Value {
    json!({"type":"wait","inputs":{"time":num(seconds)}})
}

#[test]
fn kids_steps_reporter_failure_keeps_source_map_and_prevents_motion() {
    let p = project(vec![start(vec![
        json!({
            "id":"kids-with-invalid-steps", "type":"kids_move_right", "inputs":{"steps":{
                "id":"invalid-steps-reporter", "type":"list_length", "inputs":{"list":{
                    "type":"variables_get", "fields":{"variable":"after"}
                }}
            }}
        }),
        set("after", num(1.0)),
    ])]);
    for mapped in [false, true] {
        let mut p = p.clone();
        p["actors"]["actorsDict"][ACTOR]["name"] = json!("Motion cat");
        if mapped {
            p["sourceMap"] = json!({
                "invalid-steps-reporter":{"file":"motion.ts","line":4,"column":9}
            });
        }
        for jit in [false, true] {
            let mut vm = engine(&p, jit);
            let error = vm
                .advance(0.0, 100_000, Duration::from_secs(2))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("list operation received a non-list value"),
                "{error}"
            );
            assert!(
                error.contains("[actor Motion cat (nekoc-default-actor)"),
                "{error}"
            );
            assert!(
                error.ends_with("at block invalid-steps-reporter"),
                "{error}"
            );
            assert_eq!(error.contains("motion.ts:4:9"), mapped, "{error}");
            assert_eq!(error.matches("[actor ").count(), 1, "{error}");
            assert_eq!(position(&vm, ACTOR), (10.0, 20.0));
            assert_eq!(vm.variable_value("after").number(), 0.0);
        }
    }
}

#[test]
fn kids_and_glide_share_registration_order_endpoints_and_pen_path() {
    for jit in [false, true] {
        for kids_first in [true, false] {
            let kids = start(vec![
                json!({"type":"self_pen_down"}),
                movement("kids_move_right", num(2.0)),
                set("after", num(1.0)),
            ]);
            let mut sliding = glide();
            sliding["inputs"]["x"] = num(200.0);
            let sliding = start(vec![sliding, set("other", num(1.0))]);
            let mut p = project(if kids_first {
                vec![kids, sliding]
            } else {
                vec![sliding, kids]
            });
            p["actors"]["actorsDict"][ACTOR]["position"] = json!({"x":0,"y":0});
            let mut vm = engine(&p, jit);
            tick(&mut vm, 0.0);
            let frame = vm.advance(0.125, 100_000, Duration::from_secs(2)).unwrap();
            assert_eq!(
                position(&vm, ACTOR),
                (if kids_first { 50.0 } else { 75.0 }, 0.0)
            );
            let segments: Vec<_> = frame
                .lines
                .as_chunks::<9>()
                .0
                .iter()
                .map(|line| [line[0], line[1], line[2], line[3]])
                .collect();
            // The second registration writes last; line() also preserves
            // position events whose endpoints happen to be identical.
            assert_eq!(
                segments,
                if kids_first {
                    vec![[0.0, 0.0, 25.0, 0.0], [25.0, 0.0, 50.0, 0.0]]
                } else {
                    vec![[0.0, 0.0, 50.0, 0.0], [50.0, 0.0, 75.0, 0.0]]
                }
            );
            let frame = vm.advance(0.125, 100_000, Duration::from_secs(2)).unwrap();
            assert_eq!(
                position(&vm, ACTOR),
                (if kids_first { 100.0 } else { 50.0 }, 0.0)
            );
            let segments: Vec<_> = frame
                .lines
                .as_chunks::<9>()
                .0
                .iter()
                .map(|line| [line[0], line[1], line[2], line[3]])
                .collect();
            assert_eq!(
                segments,
                if kids_first {
                    vec![[50.0, 0.0, 50.0, 0.0], [50.0, 0.0, 100.0, 0.0]]
                } else {
                    vec![[75.0, 0.0, 100.0, 0.0], [100.0, 0.0, 50.0, 0.0]]
                }
            );
            assert_eq!(vm.variable_value("after").number(), 0.0);
            tick(&mut vm, 0.0);
            assert_eq!(vm.variable_value("after").number(), 1.0);
            tick(&mut vm, 0.25);
            assert_eq!(position(&vm, ACTOR), (200.0, 0.0));
            assert_eq!(vm.variable_value("other").number(), 0.0);
            tick(&mut vm, 0.0);
            assert_eq!(vm.variable_value("other").number(), 1.0);
        }
    }
}

#[test]
fn motion_registration_order_is_not_interpreter_creation_order() {
    for jit in [false, true] {
        // The older interpreter registers glide AFTER the younger starts kids.
        let p = project(vec![
            start(vec![wait(0.1), glide()]),
            start(vec![movement("kids_move_right", num(4.0))]),
        ]);
        let mut vm = engine(&p, jit);
        tick(&mut vm, 0.0);
        tick(&mut vm, 0.125);
        assert_eq!(position(&vm, ACTOR), (35.0, 20.0));
        // wait expires at frame end; only the next entry registers glide.
        tick(&mut vm, 0.0);
        assert_eq!(position(&vm, ACTOR), (35.0, 20.0));
        tick(&mut vm, 0.125);
        // Glide captures x=35 at registration and writes after the older kids
        // motion, despite belonging to the older interpreter.
        assert_eq!(position(&vm, ACTOR), (51.25, 15.0));
    }
}

#[test]
fn stopped_motion_gets_one_final_tick_then_is_disposed_without_snap() {
    for jit in [false, true] {
        for slide in [false, true] {
            let action = if slide {
                glide()
            } else {
                movement("kids_move_right", num(2.0))
            };
            let p = project(vec![
                start(vec![
                    json!({"type":"self_pen_down"}),
                    action,
                    set("after", num(1.0)),
                ]),
                start(vec![
                    wait(0.1),
                    json!({"type":"stop","fields":{"scope":"2"}}),
                    set("other", num(1.0)),
                ]),
            ]);
            let mut vm = engine(&p, jit);
            tick(&mut vm, 0.0);
            tick(&mut vm, 0.1); // Observe wait expiry, but do not run stop yet.
            assert_eq!(vm.variable_value("other").number(), 0.0);
            assert_eq!(
                position(&vm, ACTOR),
                if slide { (28.0, 16.0) } else { (30.0, 20.0) }
            );
            let frame = vm.advance(0.025, 100_000, Duration::from_secs(2)).unwrap();
            let expected = if slide { (32.5, 15.0) } else { (35.0, 20.0) };
            assert_eq!(position(&vm, ACTOR), expected);
            assert_eq!(frame.lines.len(), 9);
            assert_eq!(vm.variable_value("after").number(), 0.0);
            assert_eq!(vm.variable_value("other").number(), 1.0);
            for _ in 0..4 {
                let frame = vm.advance(0.25, 100_000, Duration::from_secs(2)).unwrap();
                assert_eq!(position(&vm, ACTOR), expected);
                assert!(frame.lines.is_empty());
                assert_eq!(vm.variable_value("after").number(), 0.0);
                assert_eq!(frame.active, 0);
            }
            vm.start();
            tick(&mut vm, 0.0);
            assert_eq!(position(&vm, ACTOR), (10.0, 20.0));
        }
    }
}

#[test]
fn stop_current_does_not_cancel_sibling_motion_and_stop_all_does() {
    for jit in [false, true] {
        for scope in ["0", "1"] {
            let p = project(vec![
                start(vec![
                    movement("kids_move_right", num(2.0)),
                    set("after", num(1.0)),
                ]),
                start(vec![
                    wait(0.1),
                    json!({"type":"stop","fields":{"scope":scope}}),
                    set("other", num(1.0)),
                ]),
            ]);
            let mut vm = engine(&p, jit);
            tick(&mut vm, 0.0);
            tick(&mut vm, 0.1);
            assert_eq!(position(&vm, ACTOR), (30.0, 20.0));
            tick(&mut vm, 0.025); // Dispose wait before executing stop.
            assert_eq!(
                position(&vm, ACTOR),
                if scope == "0" {
                    (30.0, 20.0)
                } else {
                    (35.0, 20.0)
                }
            );
            tick(&mut vm, 0.125);
            tick(&mut vm, 0.0);
            assert_eq!(
                position(&vm, ACTOR),
                if scope == "0" {
                    (30.0, 20.0)
                } else {
                    (60.0, 20.0)
                }
            );
            assert_eq!(
                vm.variable_value("after").number(),
                if scope == "0" { 0.0 } else { 1.0 }
            );
            assert_eq!(vm.variable_value("other").number(), 0.0);
        }
    }
}

#[test]
fn deleting_a_moving_clone_updates_last_frame_then_removes_motion() {
    for jit in [false, true] {
        let p = project(vec![
            start(vec![json!({"type":"mirror","fields":{"sprite":"__self"}})]),
            json!({"type":"start_as_clone","next":chain(vec![
                json!({"type":"self_pen_down"}),
                movement("kids_move_right", num(2.0)),set("after",num(1.0))])}),
            json!({"type":"start_as_clone","next":chain(vec![wait(0.1),json!({"type":"dispose_clone"})])}),
        ]);
        let mut vm = engine(&p, jit);
        tick(&mut vm, 0.0);
        tick(&mut vm, 0.1);
        assert!(vm.debug_snapshot()["actors"].as_object().unwrap().len() > 1);
        let frame = vm.advance(0.025, 100_000, Duration::from_secs(2)).unwrap();
        assert!(
            frame
                .lines
                .as_chunks::<9>()
                .0
                .iter()
                .any(|line| line[..4] == [30.0, 20.0, 35.0, 20.0])
        );
        assert!(
            frame
                .sprites
                .iter()
                .any(|sprite| sprite.id != ACTOR && sprite.x == 35.0)
        );
        let frame = vm.advance(0.125, 100_000, Duration::from_secs(2)).unwrap();
        assert!(!frame.removed.is_empty());
        assert!(frame.lines.is_empty());
        for _ in 0..3 {
            let frame = vm.advance(0.25, 100_000, Duration::from_secs(2)).unwrap();
            assert!(frame.lines.is_empty());
            assert_eq!(frame.active, 0);
        }
        assert_eq!(vm.variable_value("after").number(), 0.0);
    }
}

#[test]
fn stopping_other_entities_preserves_own_motion_registration() {
    for jit in [false, true] {
        let mut p = project(vec![
            start(vec![
                movement("kids_move_right", num(2.0)),
                set("after", num(1.0)),
            ]),
            start(vec![
                wait(0.1),
                json!({"type":"stop","fields":{"scope":"3"}}),
            ]),
        ]);
        let mut other = p["actors"]["actorsDict"][ACTOR].clone();
        other["id"] = json!("other-actor");
        other["name"] = json!("other actor");
        other["nekoBlockJsonList"] = json!([start(vec![
            movement("kids_move_right", num(2.0)),
            set("other", num(1.0))
        ])]);
        p["actors"]["actorsDict"]["other-actor"] = other;
        for scene in p["scenes"]["scenesDict"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            if let Some(ids) = scene["actorIds"].as_array_mut() {
                ids.push(json!("other-actor"));
            }
        }
        let mut vm = engine(&p, jit);
        tick(&mut vm, 0.0);
        tick(&mut vm, 0.1);
        assert_eq!(position(&vm, ACTOR), (30.0, 20.0));
        assert_eq!(position(&vm, "other-actor"), (30.0, 20.0));
        tick(&mut vm, 0.025);
        assert_eq!(position(&vm, ACTOR), (35.0, 20.0));
        assert_eq!(position(&vm, "other-actor"), (35.0, 20.0));
        tick(&mut vm, 0.125);
        tick(&mut vm, 0.0);
        assert_eq!(position(&vm, ACTOR), (60.0, 20.0));
        assert_eq!(position(&vm, "other-actor"), (35.0, 20.0));
        assert_eq!(vm.variable_value("after").number(), 1.0);
        assert_eq!(vm.variable_value("other").number(), 0.0);
    }
}

#[test]
fn kids_four_directions_use_25_pixel_units_and_block_only_their_script() {
    // Pinned official kids constants: 25 px/step, 200 px/s (0.125s/step).
    for jit in [false, true] {
        for (kind, dx, dy) in [
            ("kids_move_right", 50.0, 0.0),
            ("kids_move_left", -50.0, 0.0),
            ("kids_move_up", 0.0, 50.0),
            ("kids_move_down", 0.0, -50.0),
        ] {
            let p = project(vec![
                start(vec![movement(kind, num(2.0)), set("after", num(1.0))]),
                start(vec![set("other", num(1.0))]),
            ]);
            let mut vm = engine(&p, jit);
            tick(&mut vm, 0.0);
            assert_eq!(position(&vm, ACTOR), (10.0, 20.0), "{kind}");
            assert_eq!(vm.variable_value("after").number(), 0.0);
            assert_eq!(vm.variable_value("other").number(), 1.0);
            tick(&mut vm, 0.125);
            assert_eq!(position(&vm, ACTOR), (10.0 + dx / 2.0, 20.0 + dy / 2.0));
            assert_eq!(vm.variable_value("after").number(), 0.0);
            tick(&mut vm, 0.125);
            assert_eq!(position(&vm, ACTOR), (10.0 + dx, 20.0 + dy));
            assert_eq!(vm.variable_value("after").number(), 0.0);
            tick(&mut vm, 0.0);
            assert_eq!(vm.variable_value("after").number(), 1.0);
        }
    }
}

#[test]
fn kids_negative_steps_are_immediate_and_invalid_numbers_do_not_poison_positions() {
    for kind in [
        "kids_move_right",
        "kids_move_left",
        "kids_move_up",
        "kids_move_down",
    ] {
        for value in [
            num(0.0),
            json!({"type":"text","fields":{"TEXT":"not a number"}}),
            json!({"type":"math_number","fields":{"NUM":"Infinity"}}),
        ] {
            let mut vm = engine(
                &project(vec![start(vec![
                    movement(kind, value),
                    set("after", num(1.0)),
                ])]),
                false,
            );
            tick(&mut vm, 0.0);
            assert_eq!(position(&vm, ACTOR), (10.0, 20.0));
            assert_eq!(vm.variable_value("after").number(), 1.0);
        }
    }
    let mut vm = engine(
        &project(vec![start(vec![
            movement("kids_move_right", num(-2.0)),
            set("after", num(1.0)),
        ])]),
        false,
    );
    tick(&mut vm, 0.0);
    assert_eq!(position(&vm, ACTOR), (-40.0, 20.0));
    assert_eq!(vm.variable_value("after").number(), 1.0);
}

#[test]
fn kids_numeric_text_is_coerced_after_warning_and_steps_are_evaluated_once() {
    // Official movement warns for text, but does NOT return before steps * 25.
    let steps = json!({"type":"procedures_2_callreturn","fields":{"NAME":"steps"}});
    let mut p = project(vec![start(vec![
        movement("kids_move_right", steps),
        set("after", num(1.0)),
    ])]);
    p["procedures"]["proceduresDict"]["steps"] = json!({"id":"steps","name":"steps","params":[],"return":true,
    "nekoBlockJsonList":[{"type":"procedures_2_defnoreturn","fields":{"NAME":"steps"},"statements":{"STACK":chain(vec![
        json!({"type":"change_variables","fields":{"variable":"calls","method":"increase"},"inputs":{"value":num(1.0)}}),
        json!({"type":"procedures_2_return_value","mutation":"<mutation items=\"1\"></mutation>","inputs":{"VALUE":{"type":"text","fields":{"TEXT":"2"}}}})
    ])}}]});
    let mut vm = engine(&p, false);
    tick(&mut vm, 0.0);
    tick(&mut vm, 0.125);
    tick(&mut vm, 0.125);
    assert_eq!(position(&vm, ACTOR), (60.0, 20.0));
    assert_eq!(vm.variable_value("calls").number(), 1.0);
}

#[test]
fn kids_incremental_motion_preserves_concurrent_changes_until_final_snap() {
    for jit in [false, true] {
        let mut vm = engine(
            &project(vec![
                start(vec![movement("kids_move_right", num(4.0))]),
                start(vec![
                    json!({"type":"wait","inputs":{"time":num(0.1)}}),
                    json!({"type":"self_move_to","inputs":{"x":num(100.0),"y":num(90.0)}}),
                ]),
            ]),
            jit,
        );
        tick(&mut vm, 0.0);
        tick(&mut vm, 0.1);
        assert_eq!(position(&vm, ACTOR), (30.0, 20.0));
        tick(&mut vm, 0.125);
        assert_eq!(position(&vm, ACTOR), (125.0, 90.0));
        tick(&mut vm, 0.125);
        assert_eq!(position(&vm, ACTOR), (150.0, 90.0));
        tick(&mut vm, 0.25);
        assert_eq!(position(&vm, ACTOR), (110.0, 90.0));
    }
}

#[test]
fn kids_fractional_steps_and_sequential_axes_keep_heading_and_restart_cleanly() {
    let mut p = project(vec![start(vec![
        movement("kids_move_right", num(0.5)),
        movement("kids_move_up", num(1.0)),
        set("after", num(1.0)),
    ])]);
    p["actors"]["actorsDict"][ACTOR]["rotation"] = json!(37.0);
    let mut vm = engine(&p, true);
    tick(&mut vm, 0.0);
    let heading = vm.debug_snapshot()["actors"][ACTOR]["direction"].clone();
    tick(&mut vm, 0.0625);
    assert_eq!(position(&vm, ACTOR), (22.5, 20.0));
    assert_eq!(vm.variable_value("after").number(), 0.0);
    tick(&mut vm, 0.0); // Dispose first blocker, then launch the next axis.
    tick(&mut vm, 0.125);
    assert_eq!(position(&vm, ACTOR), (22.5, 45.0));
    assert_eq!(vm.variable_value("after").number(), 0.0);
    tick(&mut vm, 0.0);
    assert_eq!(vm.variable_value("after").number(), 1.0);
    assert_eq!(vm.debug_snapshot()["actors"][ACTOR]["direction"], heading);
    vm.start();
    tick(&mut vm, 0.0);
    assert_eq!(position(&vm, ACTOR), (10.0, 20.0));
    assert_eq!(vm.variable_value("after").number(), 0.0);
    tick(&mut vm, 0.0625);
    assert_eq!(position(&vm, ACTOR), (22.5, 20.0));
}

#[test]
fn kids_missing_steps_and_unknown_siblings_remain_diagnostic() {
    for block in [
        json!({"type":"kids_move_right"}),
        json!({"type":"kids_future_move","inputs":{"steps":num(1.0)}}),
    ] {
        assert!(Program::compile(&project(vec![start(vec![block])])).is_err());
    }
}

#[test]
fn kids_task_phase_matches_official_concurrent_writer_and_disposal() {
    for jit in [false, true] {
        let p = project(vec![
            start(vec![
                movement("kids_move_right", num(2.0)),
                set("after", num(1.0)),
            ]),
            start(vec![json!({"type":"repeat_forever","statements":{"DO":
                json!({"type":"self_set_position_x","inputs":{"value":num(100.0)}})}})]),
        ]);
        let mut vm = engine(&p, jit);
        // Same samples as the review's unchanged official RuntimeManager,
        // TaskManager and movement helper: scripts, then tasks, next-update dispose.
        for (dt, x, after) in [
            (0.0, 100.0, 0.0),
            (0.125, 125.0, 0.0),
            (0.125, 60.0, 0.0),
            (0.001, 100.0, 1.0),
        ] {
            tick(&mut vm, dt);
            assert_eq!(position(&vm, ACTOR), (x, 20.0));
            assert_eq!(vm.variable_value("after").number(), after);
        }
    }
}

#[test]
fn kids_pen_records_immediate_incremental_and_final_snap_segments() {
    for jit in [false, true] {
        let mut vm = engine(
            &project(vec![start(vec![
                json!({"type":"self_pen_down"}),
                movement("kids_move_right", num(-2.0)),
            ])]),
            jit,
        );
        let frame = vm.advance(0.0, 100_000, Duration::from_secs(2)).unwrap();
        assert!(
            frame
                .lines
                .as_chunks::<9>()
                .0
                .iter()
                .any(|l| l[..4] == [10.0, 20.0, -40.0, 20.0])
        );

        let mut vm = engine(
            &project(vec![
                start(vec![
                    json!({"type":"self_pen_down"}),
                    movement("kids_move_right", num(2.0)),
                ]),
                start(vec![
                    json!({"type":"wait","inputs":{"time":num(0.1)}}),
                    json!({"type":"self_set_position_x","inputs":{"value":num(100.0)}}),
                ]),
            ]),
            jit,
        );
        tick(&mut vm, 0.0);
        tick(&mut vm, 0.1);
        assert_eq!(position(&vm, ACTOR), (30.0, 20.0));
        let mid = vm.advance(0.125, 100_000, Duration::from_secs(2)).unwrap();
        assert!(
            mid.lines
                .as_chunks::<9>()
                .0
                .iter()
                .any(|l| l[..4] == [100.0, 20.0, 125.0, 20.0])
        );
        let end = vm.advance(0.125, 100_000, Duration::from_secs(2)).unwrap();
        // At expiry on_end replaces on_tick: no extra overshoot segment.
        assert_eq!(end.lines.len(), 9);
        assert!(
            end.lines
                .as_chunks::<9>()
                .0
                .iter()
                .any(|l| l[..4] == [125.0, 20.0, 60.0, 20.0])
        );
    }
}

#[test]
fn kids_moves_record_fill_contours_even_with_pen_up() {
    for jit in [false, true] {
        let p = project(vec![start(vec![
            json!({"type":"pen_begin_path"}),
            movement("kids_move_right", num(-2.0)),
            movement("kids_move_up", num(2.0)),
            json!({"type":"pen_close_path"}),
        ])]);
        let mut vm = engine(&p, jit);
        tick(&mut vm, 0.0);
        tick(&mut vm, 0.125);
        tick(&mut vm, 0.125);
        let frame = vm.advance(0.0, 100_000, Duration::from_secs(2)).unwrap();
        assert!(frame.lines.is_empty());
        assert_eq!(frame.pen_fills.len(), 1);
        assert_eq!(
            frame.pen_fills[0].points,
            vec![[10.0, 20.0], [-40.0, 20.0], [-40.0, 45.0], [-40.0, 70.0]]
        );
    }
}

#[test]
fn kids_millisecond_lifetime_preserves_overflow_and_seconds_underflow() {
    for jit in [false, true] {
        let mut vm = engine(
            &project(vec![start(vec![
                movement("kids_move_right", num(2e306)),
                set("after", num(1.0)),
            ])]),
            jit,
        );
        tick(&mut vm, 0.0);
        tick(&mut vm, 0.125);
        assert_eq!(position(&vm, ACTOR), (10.0, 20.0));
        assert_eq!(vm.variable_value("after").number(), 0.0);
        // The smallest distance survives, while distance / 200 underflows to 0.
        let mut p = project(vec![start(vec![
            movement("kids_move_right", num(1e-323)),
            set("after", num(1.0)),
        ])]);
        p["actors"]["actorsDict"][ACTOR]["position"] = json!({"x":0,"y":0});
        let mut vm = engine(&p, jit);
        tick(&mut vm, 0.0);
        assert_eq!(position(&vm, ACTOR).0, 1e-323 * 25.0);
        assert_eq!(vm.variable_value("after").number(), 1.0);
    }
}

#[test]
fn headless_ai_uses_explicit_offline_rejection_and_preserves_other_scripts() {
    use nekoc::{cli_run, cloud::CloudOptions, engine::PanelNotice};
    let p = project(vec![
        start(vec![
            json!({"type":"ai_chat_ask","inputs":{"text":{"type":"text","fields":{"TEXT":"hello"}}}}),
            set("after", num(1.0)),
        ]),
        start(vec![set("other", num(1.0))]),
    ]);
    let snapshot = cli_run::run(&p, 12, &[], 1, &CloudOptions::default()).unwrap();
    assert_eq!(snapshot["variables"]["after"], 1.0);
    assert_eq!(snapshot["variables"]["other"], 1.0);
    assert_eq!(snapshot["kn_panel_notices"], json!(["ai_offline"]));
    // The library default still refuses to pretend an unspecified host is offline.
    let mut strict = engine(&p, false);
    assert!(
        strict
            .advance(0.0, 100_000, Duration::from_secs(2))
            .is_err()
    );
    let mut explicit = engine(&p, false);
    explicit.set_kn_offline_anonymous(true);
    for _ in 0..12 {
        tick(&mut explicit, 1.0 / 60.0);
    }
    assert_eq!(explicit.take_kn_panel_notices(), [PanelNotice::AiOffline]);
    assert_eq!(explicit.variable_value("after").number(), 1.0);
}

#[test]
fn every_ai_command_exposes_rejection_without_fabricating_results() {
    use nekoc::engine::PanelNotice;
    for (kind, notice) in [
        ("ai_chat_ask", PanelNotice::AiOffline),
        ("new_conversation", PanelNotice::AiOffline),
        ("set_system_preset", PanelNotice::AiOffline),
        ("ai_text_actor", PanelNotice::AiOffline),
        ("ai_text_photo", PanelNotice::AiOffline),
        ("enable_face_detect_by_actor", PanelNotice::AiLoginRequired),
        ("enable_face_detect_by_photo", PanelNotice::AiLoginRequired),
        (
            "enable_object_detect_by_actor",
            PanelNotice::AiLoginRequired,
        ),
        (
            "enable_object_detect_by_photo",
            PanelNotice::AiLoginRequired,
        ),
        ("evaluate_actor_style", PanelNotice::AiMissingModel),
        ("evaluate_camera", PanelNotice::AiMissingModel),
        ("evaluate_photo", PanelNotice::AiMissingModel),
    ] {
        let command = json!({"type":kind,"fields":{"sprite":"--self","model_id":"?"},"inputs":{"text":{"type":"text","fields":{"TEXT":"test"}}}});
        let mut vm = engine(
            &project(vec![
                start(vec![command, set("after", num(1.0))]),
                start(vec![set("other", num(1.0))]),
            ]),
            false,
        );
        vm.set_kn_offline_anonymous(true);
        for _ in 0..12 {
            tick(&mut vm, 1.0 / 60.0);
        }
        assert_eq!(vm.take_kn_panel_notices(), [notice], "{kind}");
        assert_eq!(vm.variable_value("after").number(), 1.0, "{kind}");
        assert_eq!(vm.variable_value("other").number(), 1.0, "{kind}");
    }
}

#[test]
fn translation_failure_is_empty_not_echo_and_blank_text_needs_no_host() {
    use nekoc::{cli_run, cloud::CloudOptions};
    for text in ["original text", "  "] {
        let translate = |kind| json!({"type":kind,"inputs":{"text":{"type":"text","fields":{"TEXT":text}},"language":{"type":"text","fields":{"TEXT":"en"}}}});
        let p = project(vec![
            start(vec![
                translate("translate"),
                set("calls", translate("translate_result")),
                set("after", num(1.0)),
            ]),
            start(vec![set("other", num(1.0))]),
        ]);
        let snapshot = cli_run::run(&p, 12, &[], 1, &CloudOptions::default()).unwrap();
        assert_eq!(snapshot["variables"]["calls"], "");
        assert_eq!(snapshot["variables"]["after"], 1.0);
        assert_eq!(snapshot["variables"]["other"], 1.0);
        assert_eq!(
            snapshot["kn_panel_notices"],
            if text.trim().is_empty() {
                json!([])
            } else {
                json!(["translation_unavailable"])
            }
        );
    }
}

#[test]
fn camera_unavailable_is_explicit_recoverable_and_deduplicated() {
    use nekoc::{cli_run, cloud::CloudOptions, engine::PanelNotice};
    for jit in [false, true] {
        for kind in ["open_hide_camera", "open_close_webcam"] {
            let camera = |status| json!({"type":kind,"fields":{"camera_status":status}});
            let p = project(vec![
                start(vec![
                    json!({"type":"set_camera_alpha","inputs":{"camera_alpha":num(37.5)}}),
                    camera("turn_on"),
                    camera("turn_on"),
                    camera("turn_off"),
                    set("after", num(1.0)),
                ]),
                start(vec![set("other", num(1.0))]),
            ]);
            let mut vm = engine(&p, jit);
            tick(&mut vm, 0.0);
            assert_eq!(vm.variable_value("after").number(), 0.0);
            assert_eq!(vm.variable_value("other").number(), 1.0);
            for _ in 0..12 {
                tick(&mut vm, 1.0 / 60.0);
            }
            assert_eq!(vm.variable_value("after").number(), 1.0, "{kind}");
            assert_eq!(vm.kn_camera_alpha(), 0.6);
            assert_eq!(vm.take_kn_panel_notices(), [PanelNotice::CameraUnavailable]);
            assert!(vm.take_kn_panel_notices().is_empty());
            // Restart resets notices and the offline capture state.
            vm.start();
            for _ in 0..12 {
                tick(&mut vm, 1.0 / 60.0);
            }
            assert_eq!(vm.take_kn_panel_notices(), [PanelNotice::CameraUnavailable]);
            let snapshot = cli_run::run(&p, 12, &[], 1, &CloudOptions::default()).unwrap();
            assert_eq!(snapshot["variables"]["after"], 1.0);
            assert_eq!(snapshot["variables"]["other"], 1.0);
            assert_eq!(snapshot["kn_panel_notices"], json!(["camera_unavailable"]));
        }
    }
}

#[test]
fn camera_default_host_recovers_and_invalid_switch_is_diagnostic() {
    for kind in ["open_hide_camera", "open_close_webcam"] {
        let p = project(vec![start(vec![
            json!({"type":kind,"fields":{"camera_status":"turn_on"}}),
        ])]);
        let mut vm = engine(&p, false);
        vm.advance(0.0, 100_000, Duration::from_secs(2)).unwrap();
        assert_eq!(
            vm.take_kn_panel_notices(),
            [nekoc::engine::PanelNotice::CameraUnavailable]
        );
        let p = project(vec![start(vec![
            json!({"type":kind,"fields":{"camera_status":"unknown"}}),
        ])]);
        assert!(Program::compile(&p).is_err());
    }
}

#[test]
fn disabled_code_placeholder_skips_sockets_and_keeps_its_continuation() {
    for jit in [false, true] {
        let placeholder = json!({"type":"bcm_translator_text_execution_block","disabled":true,
            "mutation":"<mutation items=\"1\">authored unmatched call</mutation>",
            "inputs":{"ADD0":{"type":"r2_unregistered_expression"}},
            "statements":{"STACK":{"type":"r2_unregistered_statement"}}});
        let p = project(vec![
            start(vec![placeholder, set("after", num(1.0))]),
            start(vec![set("other", num(1.0))]),
        ]);
        let mut vm = engine(&p, jit);
        tick(&mut vm, 0.0);
        assert_eq!(vm.variable_value("after").number(), 1.0);
        assert_eq!(vm.variable_value("other").number(), 1.0);
        assert!(vm.take_kn_panel_notices().is_empty());
    }
}

#[test]
fn enabled_code_placeholder_and_unknown_disabled_blocks_are_not_silenced() {
    for disabled in [None, Some(json!(false)), Some(json!("true"))] {
        let mut block =
            json!({"type":"bcm_translator_text_execution_block","id":"authored-placeholder"});
        if let Some(disabled) = disabled {
            block["disabled"] = disabled;
        }
        let result = Program::compile(&project(vec![start(vec![block])]));
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("enabled placeholders must fail"),
        };
        let message = format!("{error:#}");
        assert!(message.contains("no matching block"), "{message}");
        assert!(message.contains("authored-placeholder"), "{message}");
    }
    let block = json!({"type":"r2_unknown_statement","disabled":true});
    assert!(Program::compile(&project(vec![start(vec![block])])).is_err());
}
