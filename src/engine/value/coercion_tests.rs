//! The frozen allocating conversion is an independent oracle for streaming.
use super::{Cell, Text};
use std::{cell::RefCell, rc::Rc};

pub(super) fn legacy_text(value: &Cell) -> String {
    fn text(value: &Cell, active: &mut Vec<usize>) -> String {
        match value {
            Cell::Number(n) => crate::js_number::text(*n),
            Cell::Bool(v) => v.to_string(),
            Cell::Text(s) => {
                let mut out = String::with_capacity(s.len());
                s.append_to(&mut out);
                out
            }
            Cell::Null => String::new(),
            Cell::Undefined => "undefined".into(),
            Cell::Costume(_) | Cell::Object(_) | Cell::Midi(_) => "[object Object]".into(),
            Cell::List(items) => {
                let pointer = Rc::as_ptr(items) as usize;
                if active.contains(&pointer) || active.len() >= 128 {
                    return String::new();
                }
                active.push(pointer);
                let out = items
                    .borrow()
                    .iter()
                    .map(|v| {
                        if matches!(v, Cell::Null | Cell::Undefined) {
                            String::new()
                        } else {
                            text(v, active)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                active.pop();
                out
            }
        }
    }
    text(value, &mut Vec::new())
}

fn list(items: Vec<Cell>) -> Cell {
    Cell::List(Rc::new(RefCell::new(items)))
}

fn same(value: &Cell) {
    let expected = legacy_text(value);
    assert_eq!(value.text(), expected);
    assert_eq!(value.text_with_js_nonfinite(true), expected);
    assert_eq!(value.text_length(), expected.encode_utf16().count());
    for flag in [false, true] {
        let mut out = String::from("prefix😀:");
        value.append_text_with_js_nonfinite(&mut out, flag);
        assert_eq!(out, format!("prefix😀:{expected}"));
    }
}

#[test]
fn coercion_scalar_lengths_keep_js_number_spellings_and_all_tags() {
    for value in [
        Cell::Bool(true),
        Cell::Bool(false),
        Cell::Null,
        Cell::Undefined,
        Cell::Costume("a very long unicode costume 猫😀".into()),
        Cell::Object(Rc::new(RefCell::new(vec![("x".into(), Cell::Null)]))),
        Cell::Midi(Rc::new(Cell::Text("id".into()))),
        Cell::Text("中😀e\u{301}\0".into()),
        list(vec![Cell::Null, Cell::Undefined, Cell::Number(-0.0)]),
    ] {
        same(&value);
    }
    for n in [
        0.0,
        -0.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(1),
        -f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        f64::EPSILON,
        1e-6,
        1e-7,
        1e20,
        1e21,
    ] {
        same(&Cell::Number(n));
    }
    let mut state = 0xc3a5_c85c_97cb_3127u64;
    for _ in 0..8192 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let value = Cell::Number(f64::from_bits(state));
        assert_eq!(
            value.text_length(),
            legacy_text(&value).encode_utf16().count(),
            "bits {state:016x}"
        );
    }
    let items = Rc::new(RefCell::new(vec![Cell::Text("😀".into())]));
    let value = Cell::List(items.clone());
    assert_eq!(value.text_length(), 2);
    items
        .borrow_mut()
        .extend([Cell::Null, Cell::Text("中".into())]);
    assert_eq!(value.text_length(), 5);
    same(&value);
}

#[test]
fn coercion_streaming_preserves_shared_cycles_and_separator_slots() {
    let shared = Rc::new(RefCell::new(vec![
        Cell::Number(1.0),
        Cell::Null,
        Cell::Undefined,
    ]));
    let a = Rc::new(RefCell::new(vec![]));
    let b = Rc::new(RefCell::new(vec![]));
    *a.borrow_mut() = vec![
        Cell::List(shared.clone()),
        Cell::List(shared.clone()),
        Cell::List(a.clone()),
        Cell::List(b.clone()),
    ];
    *b.borrow_mut() = vec![
        Cell::Text("中😀".into()),
        Cell::List(a.clone()),
        Cell::List(shared.clone()),
    ];
    same(&Cell::List(a.clone()));
    same(&Cell::List(b.clone()));
    let cyclic = Rc::new(RefCell::new(vec![]));
    cyclic.borrow_mut().push(Cell::List(cyclic.clone()));
    let value = list(vec![
        list(vec![]),
        Cell::Null,
        Cell::Undefined,
        Cell::List(cyclic.clone()),
    ]);
    assert_eq!(value.text(), ",,,");
    same(&value);
    a.borrow_mut().clear();
    b.borrow_mut().clear();
    cyclic.borrow_mut().clear();
}

#[test]
fn coercion_depth_guard_counts_list_path_without_dropping_scalar_leaves() {
    for depth in [1, 2, 126, 127, 128, 129, 130, 256] {
        let mut value = Cell::Text("bottom😀".into());
        for _ in 0..depth {
            value = list(vec![value]);
        }
        assert_eq!(value.text(), if depth <= 128 { "bottom😀" } else { "" });
        same(&value);
        let mut nested = list(vec![
            Cell::Text("leaf".into()),
            value,
            Cell::Null,
            Cell::Undefined,
        ]);
        for _ in 0..127 {
            nested = list(vec![nested]);
        }
        assert_eq!(nested.text(), "leaf,,,");
        same(&nested);
    }
}

#[test]
fn coercion_streaming_matches_fixed_seed_small_graphs() {
    let mut state = 0xd1b5_4a32_d192_ed03u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let rope = Text::concat(&"猫".into(), &"😀\0e\u{301}".into());
    for _ in 0..128 {
        let nodes: Vec<_> = (0..8).map(|_| Rc::new(RefCell::new(Vec::new()))).collect();
        for i in (0..nodes.len()).rev() {
            let mut items = vec![
                Cell::Number(f64::from_bits(next())),
                Cell::Text(rope.clone()),
            ];
            items.push(match next() % 5 {
                0 => Cell::Null,
                1 => Cell::Undefined,
                2 => Cell::Bool(next() & 1 != 0),
                3 => Cell::Costume("costume".into()),
                _ => list(vec![]),
            });
            if i + 1 < nodes.len() {
                let child = i + 1 + next() as usize % (nodes.len() - i - 1);
                items.push(Cell::List(nodes[child].clone()));
                if next() & 1 != 0 {
                    items.push(Cell::List(nodes[child].clone()));
                }
            }
            if next() & 1 != 0 {
                items.push(Cell::List(nodes[i].clone()));
            }
            *nodes[i].borrow_mut() = items;
        }
        same(&Cell::List(nodes[0].clone()));
        for node in nodes {
            node.borrow_mut().clear();
        }
        assert!(rope.as_flat_str().is_none());
    }
}

#[test]
fn coercion_keeps_uncached_rope_lifetimes_and_unbounded_text_output() {
    let mut prefix = Text::from("head😀");
    let mut prefixes = Vec::new();
    for _ in 0..32 {
        prefix = Text::concat(&prefix, &"中tail".into());
        prefixes.push(prefix.clone());
    }
    for prefix in &prefixes {
        same(&list(vec![Cell::Text(prefix.clone())]));
        assert!(prefix.as_flat_str().is_none());
    }
    // text() has never applied the separate bounded-concatenation limit.
    let large = Cell::Text("x".repeat(super::MAX_TEXT_BYTES + 1).into());
    let value = list(vec![large]);
    same(&value);
}

#[test]
fn coercion_public_list_append_keeps_output_unchanged_on_borrow_panic() {
    let child = Rc::new(RefCell::new(vec![Cell::Number(2.0)]));
    let value = list(vec![Cell::Number(1.0), Cell::List(child.clone())]);
    let _exclusive = child.borrow_mut();
    let mut out = String::from("unchanged😀");
    let outcome =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| value.append_text(&mut out)));
    assert!(outcome.is_err());
    assert_eq!(out, "unchanged😀");
}
