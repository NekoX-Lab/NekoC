//! Bit-sensitive regression tests for the KN Number/Null conversion gate.
use super::{Cell, Engine, convert, js_string};
use crate::engine::value::{Target, ValueExpr};
use crate::engine::{Binary, Expr, ExprOp, Op, Program, RuntimeSemantics, Script, ScriptEvent};
use std::{cell::RefCell, rc::Rc};

// Freeze the pre-gate conversion. In particular, only List parses the text;
// Number must not be replaced with a display/parse roundtrip in either path.
fn before_gate(value: Cell, number: bool) -> Result<Cell, &'static str> {
    let text = js_string(&value)?;
    if !number || matches!(value, Cell::Bool(_)) {
        return Ok(Cell::Text(text.into()));
    }
    let n = match &value {
        Cell::List(_) => crate::js_number::parse(&text),
        _ => value.number(),
    };
    if n.is_nan()
        && !matches!(&value, Cell::Number(n) if n.is_nan())
        && !matches!(&value, Cell::Text(s) if s.as_ref() == "NaN")
    {
        Ok(Cell::Text(text.into()))
    } else {
        Ok(Cell::Number(n))
    }
}

fn same_result(actual: Result<Cell, &'static str>, expected: Result<Cell, &'static str>) {
    match (actual, expected) {
        (Ok(Cell::Number(a)), Ok(Cell::Number(b))) => assert_eq!(a.to_bits(), b.to_bits()),
        (Ok(Cell::Text(a)), Ok(Cell::Text(b))) => assert_eq!(a.as_ref(), b.as_ref()),
        (Err(a), Err(b)) => assert_eq!(a, b),
        (actual, expected) => panic!("conversion mismatch: {actual:?} vs {expected:?}"),
    }
}

fn boundary_numbers() -> Vec<f64> {
    let mut numbers = vec![
        0.0,
        -0.0,
        1.0,
        -1.0,
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
        f64::MAX,
        -f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1.234_567_890_123_456_7,
        1_000_000_000_000_000_100.0,
        9_007_199_254_740_991.0,
        9_007_199_254_740_992.0,
        9_007_199_254_740_994.0,
        1e-7,
        1e21,
    ];
    numbers.extend(
        [
            0x0000_0000_0000_0001,
            0x8000_0000_0000_0001,
            0x000f_ffff_ffff_ffff,
            0x800f_ffff_ffff_ffff,
            0x7ff8_0000_0000_1234,
            0xfff8_0000_0000_1234,
            0x7ff0_0000_0000_0001,
            0xfff0_0000_0000_0001,
        ]
        .into_iter()
        .map(f64::from_bits),
    );
    numbers
}

#[test]
fn number_null_gate_matches_previous_conversion_bits_and_text() {
    let mut numbers = boundary_numbers();
    let mut seed = 0x69cf_640a_c7b2_315du64;
    for _ in 0..4096 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        numbers.push(f64::from_bits(seed));
    }
    for n in numbers {
        for number in [false, true] {
            same_result(
                convert(Cell::Number(n), number),
                before_gate(Cell::Number(n), number),
            );
        }
        assert!(
            matches!(convert(Cell::Number(n), true), Ok(Cell::Number(actual))
            if actual.to_bits() == n.to_bits())
        );
    }
    for number in [false, true] {
        same_result(convert(Cell::Null, number), before_gate(Cell::Null, number));
    }
    assert!(matches!(convert(Cell::Null, true), Ok(Cell::Number(n)) if n.to_bits() == 0));
    assert!(matches!(convert(Cell::Null, false), Ok(Cell::Text(s)) if s.as_ref() == "null"));
    assert!(matches!(convert(Cell::Number(-0.0), false), Ok(Cell::Text(s)) if s.as_ref() == "0"));
}

#[test]
fn number_null_gate_preserves_other_tags_and_first_error() {
    let list = |items| Cell::List(Rc::new(RefCell::new(items)));
    let cyclic = Rc::new(RefCell::new(vec![Cell::Number(7.0)]));
    cyclic.borrow_mut().push(Cell::List(cyclic.clone()));
    let values = vec![
        Cell::Bool(false),
        Cell::Bool(true),
        Cell::Text("".into()),
        Cell::Text("-0".into()),
        Cell::Text("NaN".into()),
        Cell::Text("Infinity".into()),
        Cell::Text("invalid number".into()),
        Cell::Undefined,
        list(vec![]),
        list(vec![Cell::Number(-0.0)]),
        list(vec![Cell::Text("NaN".into())]),
        list(vec![Cell::Null, Cell::Undefined]),
        Cell::List(cyclic.clone()),
        Cell::Object(Rc::new(RefCell::new(vec![]))),
        Cell::Object(Rc::new(RefCell::new(vec![("toString".into(), Cell::Null)]))),
        Cell::Costume("costume".into()),
        Cell::Midi(Rc::new(Cell::Number(1.0))),
    ];
    for value in values {
        for number in [false, true] {
            same_result(
                convert(value.clone(), number),
                before_gate(value.clone(), number),
            );
        }
    }
    cyclic.borrow_mut().clear();

    let mut vm = engine();
    vm.value_error = Some("first conversion input error".into());
    for value in [Cell::Number(-0.0), Cell::Null] {
        let expected = value.number().to_bits();
        assert!(matches!(vm.eval_kn_conversion(value, true), Cell::Number(n)
            if n.to_bits() == expected));
        assert_eq!(
            vm.value_error.as_ref().unwrap().to_string(),
            "first conversion input error"
        );
    }
    let invalid = Cell::Object(Rc::new(RefCell::new(vec![("toString".into(), Cell::Null)])));
    assert!(matches!(
        vm.eval_kn_conversion(invalid.clone(), true),
        Cell::Undefined
    ));
    assert_eq!(
        vm.value_error.as_ref().unwrap().to_string(),
        "first conversion input error"
    );
    vm.value_error = None;
    assert!(matches!(
        vm.eval_kn_conversion(invalid, true),
        Cell::Undefined
    ));
    assert_eq!(
        vm.value_error.as_ref().unwrap().to_string(),
        "KN convert_type: TypeError: Cannot convert object to primitive value"
    );
}

fn engine() -> Engine {
    let document = crate::studio::document::Document::blank();
    let mut program = Program::compile(document.value()).unwrap();
    program.semantics = RuntimeSemantics::KnCurrent;
    program.initial = vec![0.0; 3];
    program.initial_values = vec![None; 3];
    program.local_count = 1;
    // A runtime local preserves Null. KN global reads intentionally restore
    // Null to zero, so a global Null fixture would not exercise this gate.
    program.values = vec![
        ValueExpr::Local(0),
        ValueExpr::Convert(0, true),
        ValueExpr::Convert(0, false),
    ];
    program.deep_values.clear();
    program.value_sources.clear();
    program.expressions = vec![
        ExprOp::Constant(1.0),
        ExprOp::Slot(0),
        ExprOp::Binary(Binary::Div),
    ];
    program.expression_starts = vec![0, 1, 0];
    program.ops = vec![
        Op::SetValue(Target::Global(0), 1),
        Op::Set(1, Expr { end: 3 }),
        Op::SetValue(Target::Global(2), 2),
        Op::Halt,
    ];
    program.sources = vec!["kn-conversion-fast-test".into(); program.ops.len()];
    program.scripts = vec![Script {
        hat: "kn-conversion-fast-test".into(),
        actor: 1,
        event: ScriptEvent::Start,
        start: 0,
    }];
    let mut vm = Engine::new(program);
    vm.disable_jit();
    vm.start();
    vm.current_task = 0;
    vm
}

#[test]
fn conversion_ops_preserve_runtime_bits_and_following_division_sign() {
    let mut values: Vec<Cell> = boundary_numbers().into_iter().map(Cell::Number).collect();
    values.push(Cell::Null);
    for value in values {
        let mut vm = engine();
        vm.assign(Target::Local(0), value.clone());
        let op = vm.program.ops[0];
        vm.exec(0, 0, op, 1).unwrap();
        let expected = before_gate(value.clone(), true).unwrap().number();
        assert!(matches!(vm.global_value(0), Cell::Number(n)
            if n.to_bits() == expected.to_bits()));
        let op = vm.program.ops[1];
        vm.exec(0, 1, op, 1).unwrap();
        let reciprocal = vm.global_value(1).number();
        if expected.is_nan() {
            assert!(reciprocal.is_nan());
        } else {
            assert_eq!(reciprocal.to_bits(), (1.0 / expected).to_bits());
        }
        if expected == 0.0 {
            assert!(reciprocal.is_infinite());
            assert_eq!(reciprocal.is_sign_negative(), expected.is_sign_negative());
        }
        let op = vm.program.ops[2];
        vm.exec(0, 2, op, 1).unwrap();
        same_result(Ok(vm.global_value(2)), before_gate(value, false));
        assert!(vm.value_error.is_none());
    }
}

#[test]
fn conversion_ops_evaluate_effectful_input_once_before_successor() {
    for value in [
        Cell::Number(-0.0),
        Cell::Number(f64::from_bits(0xfff8_0000_0000_1234)),
        Cell::Null,
    ] {
        for number in [false, true] {
            let mut vm = engine();
            vm.assign(Target::Local(0), value.clone());
            vm.program.values = vec![
                ValueExpr::Local(0),
                ValueExpr::CallReturn(0, 0),
                ValueExpr::Convert(1, number),
            ];
            vm.program.ops = vec![
                Op::SetValue(Target::Global(0), 2),
                Op::Log(1),
                Op::Halt,
                Op::Log(0),
                Op::ReturnValue(0),
            ];
            vm.program.strings = vec!["input".into(), "after".into()];
            vm.program.sources = vec!["kn-conversion-input-effect".into(); 5];
            vm.program.procedure_entries = vec![3];
            vm.program.call_arguments = vec![vec![]];
            let op = vm.program.ops[0];
            vm.exec(0, 0, op, 1).unwrap();
            assert_eq!(vm.logs, ["input"]);
            same_result(Ok(vm.global_value(0)), before_gate(value.clone(), number));
            let op = vm.program.ops[1];
            vm.exec(0, 1, op, 1).unwrap();
            assert_eq!(vm.logs, ["input", "after"]);
            assert!(vm.value_error.is_none());
        }
    }
}
