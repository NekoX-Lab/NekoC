//! Text-index compatibility and native-preview projection regressions.
use super::*;

fn engine() -> Engine {
    let document = crate::studio::document::Document::blank();
    let mut program = Program::compile(document.value()).unwrap();
    program.semantics = RuntimeSemantics::Kitten4;
    program.constants = vec![Cell::Null, Cell::Null];
    program.values = vec![
        ValueExpr::Constant(0),
        ValueExpr::Constant(1),
        ValueExpr::TextIndex(0, 1, false),
    ];
    program.deep_values.clear();
    program.value_sources.clear();
    Engine::new(program)
}

// Frozen pre-optimization search, independent of str::find/rfind and the
// Text node's cached code-unit length.
fn old_text_index(text: &str, needle: &str, last: bool) -> f64 {
    let text: Vec<u16> = text.encode_utf16().collect();
    let needle: Vec<u16> = needle.encode_utf16().collect();
    let at = if needle.is_empty() {
        Some(if last { text.len() } else { 0 })
    } else if last {
        text.windows(needle.len()).rposition(|part| part == needle)
    } else {
        text.windows(needle.len()).position(|part| part == needle)
    };
    at.map_or(0.0, |at| (at + 1) as f64)
}

fn query(vm: &mut Engine, text: Cell, needle: Cell, last: bool) -> Cell {
    vm.program.constants = vec![text, needle];
    vm.program.values[2] = ValueExpr::TextIndex(0, 1, last);
    vm.value_error = None;
    vm.eval_value(2, 1)
}

fn assert_number(value: Cell, expected: f64) {
    let Cell::Number(actual) = value else {
        panic!("expected numeric index");
    };
    assert_eq!(actual.to_bits(), expected.to_bits());
}

#[test]
fn text_index_matches_frozen_utf16_windows_for_boundaries_and_coercions() {
    let mut vm = engine();
    let long = format!("{}b", "a".repeat(65_536));
    let long_needle = format!("{}b", "a".repeat(64));
    for (text, needle) in [
        ("", ""),
        ("", "abc"),
        ("😀", ""),
        ("猫😀abc😀", "a"),
        ("猫😀abc😀", "😀"),
        ("ababa", "aba"),
        ("aaaa", "aa"),
        ("e\u{301}é", "é"),
        ("e\u{301}é", "e\u{301}"),
        ("a\0b\0c", "\0"),
        ("\u{10000}\u{e000}\u{10ffff}", "\u{e000}"),
        ("猫😀abc", "missing"),
        (&long, &long_needle),
    ] {
        for last in [false, true] {
            assert_number(
                query(
                    &mut vm,
                    Cell::Text(text.into()),
                    Cell::Text(needle.into()),
                    last,
                ),
                old_text_index(text, needle, last),
            );
            assert!(vm.value_error.is_none());
        }
    }
    for (needle, spelling) in [
        (Cell::Number(-0.0), "0"),
        (Cell::Number(f64::NAN), "NaN"),
        (Cell::Number(f64::INFINITY), "Infinity"),
        (Cell::Bool(true), "true"),
        (Cell::Bool(false), "false"),
        (Cell::Null, ""),
        (Cell::Undefined, "undefined"),
        (
            Cell::Object(Rc::new(RefCell::new(vec![]))),
            "[object Object]",
        ),
        (Cell::Costume(Rc::from("style")), "[object Object]"),
        (Cell::Midi(Rc::new(Cell::Null)), "[object Object]"),
    ] {
        let text = format!("猫😀{spelling} suffix {spelling}");
        for last in [false, true] {
            assert_number(
                query(
                    &mut vm,
                    Cell::Text(text.as_str().into()),
                    needle.clone(),
                    last,
                ),
                old_text_index(&text, spelling, last),
            );
            assert!(vm.value_error.is_none());
        }
    }
}

#[test]
fn text_index_random_valid_unicode_and_rope_inputs_match_frozen_search() {
    let mut vm = engine();
    let alphabet = [
        'a',
        'b',
        '\0',
        '猫',
        '😀',
        'é',
        'e',
        '\u{301}',
        '\u{10000}',
        '\u{e000}',
        '\n',
    ];
    let mut seed = 0xd879_1f60_ae45_2c37u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    for case in 0..4096 {
        let count = next() % 97;
        let chars: Vec<_> = (0..count)
            .map(|_| alphabet[next() % alphabet.len()])
            .collect();
        let left: String = chars[..count / 2].iter().collect();
        let right: String = chars[count / 2..].iter().collect();
        let rope = Text::concat(&left.as_str().into(), &right.as_str().into());
        let (text, rendered) = if case % 3 == 0 {
            let dag = Text::concat(&rope, &rope);
            (dag, format!("{left}{right}{left}{right}"))
        } else {
            (rope, format!("{left}{right}"))
        };
        let needle: String = if case % 2 == 0 {
            let from = next() % (count + 1);
            let to = from + next() % (count + 1 - from);
            chars[from..to].iter().collect()
        } else {
            (0..next() % 13)
                .map(|_| alphabet[next() % alphabet.len()])
                .collect()
        };
        for last in [false, true] {
            assert_number(
                query(
                    &mut vm,
                    Cell::Text(text.clone()),
                    Cell::Text(needle.as_str().into()),
                    last,
                ),
                old_text_index(&rendered, &needle, last),
            );
            assert!(vm.value_error.is_none());
        }
    }
    // Empty-needle queries still observe/flatten the haystack, as the original
    // encode_utf16 call did, even though its cached length could suffice.
    let text = Text::concat(&Text::from("猫😀"), &Text::from("tail"));
    assert!(text.as_flat_str().is_none());
    assert_number(
        query(
            &mut vm,
            Cell::Text(text.clone()),
            Cell::Text("".into()),
            true,
        ),
        8.0,
    );
    assert!(text.as_flat_str().is_some());
}

#[test]
fn text_index_keeps_strict_list_identity_and_non_text_errors() {
    let mut vm = engine();
    let nested = Rc::new(RefCell::new(vec![Cell::Number(1.0)]));
    let object = Rc::new(RefCell::new(vec![("x".into(), Cell::Null)]));
    let values = vec![
        Cell::Number(1.0),
        Cell::Text("1".into()),
        Cell::Bool(true),
        Cell::List(nested.clone()),
        Cell::Object(object.clone()),
        Cell::Null,
        Cell::Undefined,
        Cell::Number(f64::NAN),
        Cell::Number(1.0),
    ];
    let source = Rc::new(RefCell::new(values.clone()));
    let needles = values.into_iter().chain([
        Cell::List(Rc::new(RefCell::new(vec![Cell::Number(1.0)]))),
        Cell::Object(Rc::new(RefCell::new(vec![("x".into(), Cell::Null)]))),
    ]);
    for needle in needles {
        for last in [false, true] {
            let expected = if last {
                source
                    .borrow()
                    .iter()
                    .rposition(|item| item.equals(&needle))
            } else {
                source.borrow().iter().position(|item| item.equals(&needle))
            }
            .map_or(0.0, |at| (at + 1) as f64);
            assert_number(
                query(&mut vm, Cell::List(source.clone()), needle.clone(), last),
                expected,
            );
            assert!(vm.value_error.is_none());
        }
    }
    for invalid in [
        Cell::Null,
        Cell::Undefined,
        Cell::Bool(true),
        Cell::Number(1.0),
        Cell::Object(object),
        Cell::Costume(Rc::from("style")),
        Cell::Midi(Rc::new(Cell::Null)),
    ] {
        let needle = Rc::new(RefCell::new(vec![Cell::Number(1.0)]));
        let _exclusive = needle.borrow_mut();
        assert!(matches!(
            query(&mut vm, invalid, Cell::List(needle.clone()), false),
            Cell::Null
        ));
        assert_eq!(
            vm.value_error.as_ref().unwrap().to_string(),
            "K4 text_indexOf requires a string VALUE"
        );
    }
}

#[test]
fn text_index_runs_both_reporter_inputs_once_in_order_before_type_failure() {
    for invalid in [false, true] {
        for last in [false, true] {
            let mut vm = engine();
            vm.program.constants = vec![
                Cell::Null,
                Cell::Null,
                if invalid {
                    Cell::Null
                } else {
                    Cell::Text("猫😀b猫😀b".into())
                },
                Cell::Text("b".into()),
            ];
            vm.program.values = vec![
                ValueExpr::Constant(0),
                ValueExpr::Constant(1),
                ValueExpr::Constant(2),
                ValueExpr::Constant(3),
                ValueExpr::CallReturn(0, 0),
                ValueExpr::CallReturn(1, 0),
                ValueExpr::TextIndex(4, 5, last),
            ];
            vm.program.ops = vec![
                Op::Halt,
                Op::Log(0),
                Op::ReturnValue(2),
                Op::Log(1),
                Op::ReturnValue(3),
            ];
            vm.program.strings = vec!["left".into(), "right".into()];
            vm.program.sources = (0..5).map(|i| format!("text-index-test-{i}")).collect();
            vm.program.procedure_entries = vec![1, 3];
            vm.program.call_arguments = vec![vec![]];
            vm.program.scripts = vec![Script {
                hat: "text-index-test".into(),
                actor: 1,
                event: ScriptEvent::Start,
                start: 0,
            }];
            vm.disable_jit();
            vm.start();
            vm.current_task = 0;
            let result = vm.eval_value(6, 1);
            if invalid {
                assert!(matches!(result, Cell::Null));
                assert_eq!(
                    vm.value_error.as_ref().unwrap().to_string(),
                    "K4 text_indexOf requires a string VALUE"
                );
            } else {
                assert_number(result, old_text_index("猫😀b猫😀b", "b", last));
                assert!(vm.value_error.is_none());
            }
            assert_eq!(vm.logs, ["left", "right"]);
            assert_eq!(vm.tasks[0].pc, 0);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn studio_snapshot_omits_runtime_containers_but_preserves_old_render_projection() {
    let mut vm = engine();
    let actor = vm.sprites.iter().position(|sprite| !sprite.stage).unwrap();
    let stage = vm.sprites.iter().position(|sprite| sprite.stage).unwrap();
    vm.program.costume_turn = 37.0;
    let list = Rc::new(RefCell::new(vec![Cell::Text("private".into()); 1024]));
    let source = &mut vm.sprites[actor];
    source.name = "large native preview".into();
    source.style = Some("custom-style".into());
    source.styles = (0..256).map(|i| format!("runtime-style-{i}")).collect();
    source.variables.insert(0, Cell::List(list.clone()));
    for i in 1..128 {
        source.variables.insert(i, Cell::Number(i as f64));
    }
    source.camp = RoleCamp::Custom("private group".into());
    source.fill_path = Some((0..4096).map(|i| [i as f64, -(i as f64)]).collect());
    source.flip_x = true;
    source.flip_y = true;
    source.size_x = 125.0;
    source.size_y = -75.0;
    source.direction = -135.0;
    source.effects = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
    source.dialog = Some(Dialog {
        text: "dialog\nsecond line".into(),
        think: true,
    });
    source.draggable = true;
    source.soft_mesh = Some(SoftMesh {
        vertices: vec![[1.0, 2.0, 0.0, 1.0]],
        triangles: vec![],
    });
    let mut other = source.clone();
    other.id = "second".into();
    other.flip_x = false;
    other.flip_y = false;
    other.visible = false;
    let second = vm.sprites.len();
    vm.sprites.push(other);
    let mut dead = vm.sprites[actor].clone();
    dead.alive = false;
    let dead_index = vm.sprites.len();
    vm.sprites.push(dead);
    let mut away = vm.sprites[actor].clone();
    away.scene = vm.current_scene + 1;
    let away_index = vm.sprites.len();
    vm.sprites.push(away);
    vm.order = vec![away_index, second, stage, actor, dead_index];
    let source_before = format!("{:?}", vm.sprites);
    let expected: Vec<_> = vm
        .order
        .iter()
        .copied()
        .filter_map(|i| {
            let source = &vm.sprites[i];
            if !source.alive || source.stage || source.scene != vm.current_scene {
                return None;
            }
            let mut sprite = source.clone();
            sprite.direction -= vm.program.costume_turn;
            if sprite.flip_x {
                sprite.size_x = -sprite.size_x;
            }
            if sprite.flip_y {
                sprite.size_y = -sprite.size_y;
            }
            sprite.soft_mesh = vm.physics_soft_mesh(i);
            Some(sprite)
        })
        .collect();
    let private_refs = Rc::strong_count(&list);
    let (scene_id, scene_name, actual) = vm.studio_render_snapshot();
    assert_eq!(scene_id, vm.program.scenes[vm.current_scene].id);
    assert_eq!(scene_name, vm.program.scenes[vm.current_scene].name);
    assert_eq!(
        actual
            .iter()
            .map(|sprite| sprite.id.as_str())
            .collect::<Vec<_>>(),
        ["second", vm.sprites[actor].id.as_str()]
    );
    assert_eq!(
        serde_json::to_value(&actual).unwrap(),
        serde_json::to_value(&expected).unwrap()
    );
    for (actual, expected) in actual.iter().zip(&expected) {
        for (a, b) in [
            actual.x,
            actual.y,
            actual.direction,
            actual.scale,
            actual.size_x,
            actual.size_y,
            actual.opacity,
        ]
        .into_iter()
        .chain(actual.effects)
        .zip(
            [
                expected.x,
                expected.y,
                expected.direction,
                expected.scale,
                expected.size_x,
                expected.size_y,
                expected.opacity,
            ]
            .into_iter()
            .chain(expected.effects),
        ) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
        assert!(actual.styles.is_empty());
        assert!(actual.variables.is_empty());
        assert!(actual.fill_path.is_none());
        assert!(actual.soft_mesh.is_none());
        assert!(matches!(actual.camp, RoleCamp::Unset));
    }
    assert_eq!(Rc::strong_count(&list), private_refs);
    assert_eq!(format!("{:?}", vm.sprites), source_before);
}

#[test]
fn empty_key_dispatch_keeps_pressed_released_and_single_flight_behavior() {
    for semantics in [RuntimeSemantics::KnCurrent, RuntimeSemantics::Kitten4] {
        let mut vm = engine();
        vm.program.semantics = semantics;
        vm.program.ops = vec![Op::Halt];
        vm.program.sources = vec!["key-test".into()];
        vm.program.scripts = vec![
            Script {
                hat: "down".into(),
                actor: 1,
                event: ScriptEvent::Key("A".into(), true),
                start: 0,
            },
            Script {
                hat: "up".into(),
                actor: 1,
                event: ScriptEvent::Key("B".into(), false),
                start: 0,
            },
            // No matching input must inspect this absent owner.
            Script {
                hat: "unused".into(),
                actor: usize::MAX,
                event: ScriptEvent::Key("unused".into(), true),
                start: 0,
            },
        ];
        vm.stopped = false;
        vm.tasks.clear();
        vm.pressed.clear();
        vm.released.clear();
        vm.dispatch_held_keys();
        assert!(vm.tasks.is_empty());
        vm.pressed.insert("A".into());
        vm.dispatch_held_keys();
        vm.dispatch_held_keys();
        assert_eq!(
            vm.tasks.iter().map(|task| task.script).collect::<Vec<_>>(),
            [0]
        );
        vm.pressed.clear();
        vm.released.insert("B".into());
        vm.dispatch_held_keys();
        vm.dispatch_held_keys();
        assert_eq!(
            vm.tasks.iter().map(|task| task.script).collect::<Vec<_>>(),
            [0, 1]
        );
        vm.tasks[0].done = true;
        vm.pressed.insert("A".into());
        vm.dispatch_held_keys();
        assert_eq!(
            vm.tasks.iter().map(|task| task.script).collect::<Vec<_>>(),
            [0, 1, 0]
        );
        vm.stopped = true;
        vm.tasks[1].done = true;
        vm.dispatch_held_keys();
        assert_eq!(vm.tasks.len(), 3);
        vm.stopped = false;
        vm.pressed.clear();
        vm.released.clear();
        vm.dispatch_held_keys();
        assert_eq!(vm.tasks.len(), 3);
    }
}
