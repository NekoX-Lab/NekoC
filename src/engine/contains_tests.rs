//! Containment semantics and deterministic allocation regressions.
use super::*;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell as Counter,
    hint::black_box,
};

struct CountingAllocator;
thread_local! {
    static ALLOCATIONS: Counter<Option<usize>> = const { Counter::new(None) };
}
fn count_allocation() {
    let _ = ALLOCATIONS.try_with(|count| {
        if let Some(n) = count.get() {
            count.set(Some(n + 1));
        }
    });
}
// SAFETY: System receives the original arguments unchanged. The counter is
// thread-local and does not allocate, so parallel tests cannot affect it.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_allocation();
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count_allocation();
        unsafe { System.realloc(pointer, layout, size) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn allocations(f: impl FnOnce()) -> usize {
    ALLOCATIONS.with(|count| count.set(Some(0)));
    f();
    ALLOCATIONS.with(|count| count.replace(None).unwrap())
}

fn engine(a: Cell, b: Cell, semantics: RuntimeSemantics) -> Engine {
    let document = crate::studio::document::Document::blank();
    let mut program = Program::compile(document.value()).unwrap();
    program.semantics = semantics;
    program.constants = vec![a, b];
    program.values = vec![
        ValueExpr::Constant(0),
        ValueExpr::Constant(1),
        ValueExpr::Contains(0, 1),
    ];
    program.deep_values.clear();
    Engine::new(program)
}

fn reference(a: &Cell, b: &Cell, semantics: RuntimeSemantics) -> bool {
    let valid = |v: &Cell| {
        !(matches!(v, Cell::Null)
            || semantics == RuntimeSemantics::KnCurrent && matches!(v, Cell::Undefined)
            || matches!(v, Cell::Number(n) if n.is_nan()))
    };
    valid(a) && valid(b) && a.text().contains(&b.text())
}

#[test]
fn contains_preserves_flat_rope_dag_unicode_and_all_non_text_coercions() {
    let leaf = Text::from("abc中😀e\u{301}");
    let rope = Text::concat(&leaf, &"tail".into());
    let dag = Text::concat(&rope, &rope);
    let cyclic = Rc::new(RefCell::new(vec![Cell::Number(7.0), Cell::Null]));
    cyclic.borrow_mut().push(Cell::List(cyclic.clone()));
    let values = vec![
        Cell::Text(leaf),
        Cell::Text(rope),
        Cell::Text(dag),
        Cell::Text("".into()),
        Cell::Text("中😀".into()),
        Cell::Text("e\u{301}".into()),
        Cell::Text("é".into()),
        Cell::Text("missing".into()),
        Cell::Number(123.0),
        Cell::Number(f64::NAN),
        Cell::Number(f64::INFINITY),
        Cell::Bool(true),
        Cell::Bool(false),
        Cell::Null,
        Cell::Undefined,
        Cell::List(cyclic.clone()),
        Cell::Object(Rc::new(RefCell::new(vec![]))),
        Cell::Costume(Rc::from("costume")),
        Cell::Midi(Rc::new(Cell::Number(1.0))),
    ];
    for semantics in [RuntimeSemantics::Kitten4, RuntimeSemantics::KnCurrent] {
        let mut vm = engine(Cell::Null, Cell::Null, semantics);
        for a in &values {
            for b in &values {
                let expected = reference(a, b, semantics);
                vm.program.constants = vec![a.clone(), b.clone()];
                assert!(matches!(vm.eval_value(2, 1), Cell::Bool(actual) if actual == expected));
                assert!(vm.value_error.is_none());
            }
        }
    }
    cyclic.borrow_mut().clear();
}

#[test]
#[cfg(not(feature = "interp-profile"))]
fn repeated_text_contains_allocates_nothing_when_immutable_bytes_are_already_flat() {
    let leaf = Text::from("abc中😀".repeat(64));
    let rope = Text::concat(&leaf, &"tail".into());
    let dag = Text::concat(&rope, &rope);
    for text in [leaf, rope, dag] {
        // Another consumer has already requested contiguous bytes. Contains
        // may reuse that cache, but must never create a new retained cache.
        let _ = text.as_ref();
        let mut vm = engine(
            Cell::Text(text),
            Cell::Text("中😀".into()),
            RuntimeSemantics::Kitten4,
        );
        assert!(matches!(vm.eval_value(2, 1), Cell::Bool(true)));
        let old = allocations(|| {
            for _ in 0..32 {
                assert!(
                    black_box(vm.program.constants[0].text())
                        .contains(&black_box(vm.program.constants[1].text()))
                );
            }
        });
        assert!(old >= 64);
        let current = allocations(|| {
            for _ in 0..32 {
                assert!(matches!(black_box(vm.eval_value(2, 1)), Cell::Bool(true)));
            }
        });
        assert_eq!(current, 0);
    }
}

#[test]
fn contains_does_not_retain_new_flat_copies_of_uncached_rope_prefixes() {
    let mut prefix = Text::from("head中😀");
    let mut prefixes = Vec::new();
    for _ in 0..32 {
        prefix = Text::concat(&prefix, &"tail".into());
        prefixes.push(prefix.clone());
    }
    let mut vm = engine(
        Cell::Null,
        Cell::Text("中😀".into()),
        RuntimeSemantics::Kitten4,
    );
    for text in &prefixes {
        assert!(text.as_flat_str().is_none());
        vm.program.constants[0] = Cell::Text(text.clone());
        assert!(matches!(vm.eval_value(2, 1), Cell::Bool(true)));
        assert!(text.as_flat_str().is_none());
    }
    assert!(prefixes.iter().all(|text| text.as_flat_str().is_none()));
}

#[test]
fn contains_runs_both_side_effecting_inputs_in_order_before_testing_validity() {
    for invalid in [false, true] {
        let mut vm = engine(Cell::Null, Cell::Null, RuntimeSemantics::Kitten4);
        vm.program.constants = vec![
            Cell::Text("left".into()),
            Cell::Text("right".into()),
            if invalid {
                Cell::Null
            } else {
                Cell::Text("abc".into())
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
            ValueExpr::Contains(4, 5),
        ];
        vm.program.ops = vec![
            Op::Halt,
            Op::Log(0),
            Op::ReturnValue(2),
            Op::Log(1),
            Op::ReturnValue(3),
        ];
        vm.program.strings = vec!["left".into(), "right".into()];
        vm.program.sources = (0..5).map(|i| format!("contains-test-{i}")).collect();
        vm.program.procedure_entries = vec![1, 3];
        vm.program.call_arguments = vec![vec![]];
        vm.program.scripts = vec![Script {
            hat: "contains-test".into(),
            actor: 1,
            event: ScriptEvent::Start,
            start: 0,
        }];
        vm.disable_jit();
        vm.start();
        vm.current_task = 0;
        assert!(matches!(vm.eval_value(6, 1), Cell::Bool(actual) if actual != invalid));
        assert_eq!(vm.logs, ["left", "right"]);
        assert!(vm.value_error.is_none());
    }
}
