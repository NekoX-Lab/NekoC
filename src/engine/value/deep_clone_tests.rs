//! Frozen tree-memo oracle; graph observations include cycles and alias edges.
use super::{Cell, List, Text};
use crate::engine::kn_lists;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
};

fn legacy_clone(value: &Cell) -> Cell {
    fn copy(value: &Cell, seen: &mut BTreeMap<(bool, usize), Cell>) -> Cell {
        let key = match value {
            Cell::List(v) => (false, Rc::as_ptr(v) as usize),
            Cell::Object(v) => (true, Rc::as_ptr(v) as usize),
            Cell::Midi(id) => return Cell::Midi(Rc::new(copy(id, seen))),
            _ => return value.clone(),
        };
        if let Some(value) = seen.get(&key) {
            return value.clone();
        }
        match value {
            Cell::List(v) => {
                let out = Rc::new(RefCell::new(Vec::new()));
                let cell = Cell::List(out.clone());
                seen.insert(key, cell.clone());
                *out.borrow_mut() = v.borrow().iter().map(|v| copy(v, seen)).collect();
                cell
            }
            Cell::Object(v) => {
                let out = Rc::new(RefCell::new(Vec::new()));
                let cell = Cell::Object(out.clone());
                seen.insert(key, cell.clone());
                *out.borrow_mut() = v
                    .borrow()
                    .iter()
                    .map(|(key, value)| (key.clone(), copy(value, seen)))
                    .collect();
                cell
            }
            _ => unreachable!(),
        }
    }
    copy(value, &mut BTreeMap::new())
}

fn legacy_items(source: &List) -> Vec<Cell> {
    let Cell::List(snapshot) = legacy_clone(&Cell::List(source.clone())) else {
        unreachable!()
    };
    match Rc::try_unwrap(snapshot) {
        Ok(items) => items.into_inner(),
        Err(snapshot) => snapshot.borrow().clone(),
    }
}

fn list(items: Vec<Cell>) -> List {
    Rc::new(RefCell::new(items))
}

fn graph_key(value: &Cell) -> Option<(u8, usize)> {
    match value {
        Cell::List(v) => Some((0, Rc::as_ptr(v) as usize)),
        Cell::Object(v) => Some((1, Rc::as_ptr(v) as usize)),
        Cell::Midi(v) => Some((2, Rc::as_ptr(v) as usize)),
        _ => None,
    }
}

#[derive(Debug, PartialEq)]
enum GraphValue {
    Number(u64),
    Bool(bool),
    Text(String),
    Null,
    Undefined,
    Costume(usize, String),
    Node(usize),
}

#[derive(Debug, PartialEq)]
enum GraphNode {
    Pending,
    List(Vec<GraphValue>),
    Object(Vec<(String, GraphValue)>),
    Midi(GraphValue),
}

#[derive(Debug, PartialEq)]
struct Graph {
    roots: Vec<GraphValue>,
    nodes: Vec<GraphNode>,
}

fn graph(values: &[Cell]) -> (Graph, BTreeSet<(u8, usize)>) {
    fn visit(
        value: &Cell,
        seen: &mut BTreeMap<(u8, usize), usize>,
        nodes: &mut Vec<GraphNode>,
    ) -> GraphValue {
        let Some(key) = graph_key(value) else {
            return match value {
                Cell::Number(value) => GraphValue::Number(value.to_bits()),
                Cell::Bool(value) => GraphValue::Bool(*value),
                Cell::Text(_) => GraphValue::Text(value.text()),
                Cell::Null => GraphValue::Null,
                Cell::Undefined => GraphValue::Undefined,
                Cell::Costume(value) => {
                    GraphValue::Costume(Rc::as_ptr(value).cast::<()>() as usize, value.to_string())
                }
                _ => unreachable!(),
            };
        };
        if let Some(id) = seen.get(&key) {
            return GraphValue::Node(*id);
        }
        let id = nodes.len();
        seen.insert(key, id);
        nodes.push(GraphNode::Pending);
        let node = match value {
            Cell::List(items) => GraphNode::List(
                items
                    .borrow()
                    .iter()
                    .map(|value| visit(value, seen, nodes))
                    .collect(),
            ),
            Cell::Object(items) => GraphNode::Object(
                items
                    .borrow()
                    .iter()
                    .map(|(key, value)| (key.clone(), visit(value, seen, nodes)))
                    .collect(),
            ),
            Cell::Midi(value) => GraphNode::Midi(visit(value, seen, nodes)),
            _ => unreachable!(),
        };
        nodes[id] = node;
        GraphValue::Node(id)
    }
    let mut seen = BTreeMap::new();
    let mut nodes = Vec::new();
    let roots = values
        .iter()
        .map(|value| visit(value, &mut seen, &mut nodes))
        .collect();
    (Graph { roots, nodes }, seen.into_keys().collect())
}

// Collect every owner first, then break cycles with no traversal borrow alive.
fn clear_graph(values: &[Cell]) {
    let mut pending = values.to_vec();
    let mut seen = BTreeSet::new();
    let mut containers = Vec::new();
    while let Some(value) = pending.pop() {
        let Some(key) = graph_key(&value) else {
            continue;
        };
        if !seen.insert(key) {
            continue;
        }
        match &value {
            Cell::List(items) => pending.extend(items.borrow().iter().cloned()),
            Cell::Object(items) => {
                pending.extend(items.borrow().iter().map(|(_, value)| value.clone()));
            }
            Cell::Midi(inner) => pending.push(inner.as_ref().clone()),
            _ => unreachable!(),
        }
        containers.push(value);
    }
    for value in containers {
        match value {
            Cell::List(items) => items.borrow_mut().clear(),
            Cell::Object(items) => items.borrow_mut().clear(),
            _ => {}
        }
    }
}

fn check_clone(source: &Cell) -> Cell {
    let (source_graph, source_keys) = graph(std::slice::from_ref(source));
    let expected = legacy_clone(source);
    let actual = source.deep_clone();
    let (expected_graph, expected_keys) = graph(std::slice::from_ref(&expected));
    let (actual_graph, actual_keys) = graph(std::slice::from_ref(&actual));
    assert_eq!(actual_graph, expected_graph);
    assert!(source_keys.is_disjoint(&actual_keys));
    assert!(expected_keys.is_disjoint(&actual_keys));
    assert_eq!(graph(std::slice::from_ref(source)).0, source_graph);
    clear_graph(&[expected]);
    actual
}

fn check_items(source: &List) {
    let (source_graph, source_keys) = graph(&[Cell::List(source.clone())]);
    let expected = legacy_items(source);
    let actual = kn_lists::copy_items(source);
    assert_eq!(graph(&actual).0, graph(&expected).0);
    assert!(source_keys.is_disjoint(&graph(&actual).1));
    assert_eq!(graph(&[Cell::List(source.clone())]).0, source_graph);
    clear_graph(&expected);
    clear_graph(&actual);
}

#[test]
fn scalar_clone_preserves_bits_handles_and_rope_cache_state() {
    for bits in [
        0,
        1,
        (-0.0f64).to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        0x7ff8_0123_4567_89ab,
        0xfff8_fedc_ba98_7654,
    ] {
        let Cell::Number(cloned) = Cell::Number(f64::from_bits(bits)).deep_clone() else {
            panic!("expected a number");
        };
        assert_eq!(cloned.to_bits(), bits);
    }
    for value in [
        Cell::Bool(false),
        Cell::Bool(true),
        Cell::Null,
        Cell::Undefined,
    ] {
        assert!(value.equals(&value.deep_clone()));
    }
    let costume: Rc<str> = "costume 猫😀".into();
    let Cell::Costume(cloned) = Cell::Costume(costume.clone()).deep_clone() else {
        panic!("expected a costume");
    };
    assert!(Rc::ptr_eq(&costume, &cloned));
    let left: Text = "left 中😀".repeat(1024).into();
    let right: Text = "right e\u{301}".repeat(1024).into();
    let rope = Text::concat(&left, &right);
    let was_flat = rope.as_flat_str().is_some();
    let Cell::Text(cloned) = Cell::Text(rope.clone()).deep_clone() else {
        panic!("expected text");
    };
    assert_eq!(rope.as_flat_str().is_some(), was_flat);
    assert_eq!(cloned.as_flat_str().is_some(), was_flat);
    let mut original_text = String::new();
    let mut cloned_text = String::new();
    rope.append_to(&mut original_text);
    cloned.append_to(&mut cloned_text);
    assert_eq!(cloned_text, original_text);
    assert_eq!(cloned.as_flat_str().is_some(), was_flat);
}

#[test]
fn graph_clone_sizes_match_tree_oracle_with_shared_distinct_nodes() {
    for count in [1, 2, 3, 4, 5, 8, 9, 12, 64] {
        let root = list(Vec::new());
        let children: Vec<Cell> = (1..count)
            .map(|i| {
                if i % 2 == 0 {
                    Cell::Object(Rc::new(RefCell::new(vec![(
                        "value".into(),
                        Cell::Number(7.0),
                    )])))
                } else {
                    Cell::List(list(vec![Cell::Number(7.0)]))
                }
            })
            .collect();
        root.borrow_mut().extend(children.iter().cloned());
        root.borrow_mut().extend(children.iter().rev().cloned());
        let source = Cell::List(root.clone());
        let actual = check_clone(&source);
        check_items(&root);
        clear_graph(&[source, actual]);
    }
}

#[test]
fn graph_memo_releases_unique_root_and_all_multilevel_shared_children() {
    let first = list(vec![Cell::Number(7.0)]);
    let second = list(vec![Cell::Number(11.0)]);
    let shared = Rc::new(RefCell::new(vec![
        ("first".into(), Cell::List(first.clone())),
        ("second".into(), Cell::List(second.clone())),
    ]));
    let left = list(vec![
        Cell::Object(shared.clone()),
        Cell::List(first.clone()),
    ]);
    let right = Rc::new(RefCell::new(vec![
        ("shared".into(), Cell::Object(shared.clone())),
        ("second".into(), Cell::List(second.clone())),
        ("left".into(), Cell::List(left.clone())),
    ]));
    // DFS memo order: root, left, shared, first, second, right.
    // Every edge points down this DAG; no descendant points to the root.
    let root = list(vec![
        Cell::List(left),
        Cell::Object(right),
        Cell::Object(shared),
        Cell::List(first),
        Cell::List(second),
    ]);
    let source = Cell::List(root.clone());
    let actual = check_clone(&source);
    assert_eq!(graph(std::slice::from_ref(&actual)).0.nodes.len(), 6);
    let Cell::List(snapshot) = actual else {
        unreachable!()
    };
    assert_eq!(Rc::strong_count(&snapshot), 1);
    let root_weak = Rc::downgrade(&snapshot);
    let (left_weak, right_weak, shared_weak, first_weak, second_weak) = {
        let items = snapshot.borrow();
        let (Cell::List(left), Cell::Object(right), Cell::Object(shared)) =
            (&items[0], &items[1], &items[2])
        else {
            unreachable!()
        };
        let (Cell::List(first), Cell::List(second)) = (&items[3], &items[4]) else {
            unreachable!()
        };
        (
            Rc::downgrade(left),
            Rc::downgrade(right),
            Rc::downgrade(shared),
            Rc::downgrade(first),
            Rc::downgrade(second),
        )
    };
    // This is the same ownership operation used by the frozen KN helper.
    let actual_items = match Rc::try_unwrap(snapshot) {
        Ok(items) => items.into_inner(),
        Err(_) => panic!("graph memo retained an otherwise unique root"),
    };
    assert!(root_weak.upgrade().is_none());
    let expected_items = legacy_items(&root);
    assert_eq!(graph(&actual_items).0, graph(&expected_items).0);
    let kn_items = kn_lists::copy_items(&root);
    assert_eq!(graph(&kn_items).0, graph(&expected_items).0);
    assert!(graph(&actual_items).1.is_disjoint(&graph(&kn_items).1));
    drop(actual_items);
    // No cyclic ownership exists, so every cloned child must now be released.
    assert!(left_weak.upgrade().is_none());
    assert!(right_weak.upgrade().is_none());
    assert!(shared_weak.upgrade().is_none());
    assert!(first_weak.upgrade().is_none());
    assert!(second_weak.upgrade().is_none());
}

#[test]
fn borrow_panics_release_partial_graph_owners_at_multiple_depths() {
    for blocked_index in [1, 3, 5] {
        let marker: Rc<str> = "partial graph owner marker".into();
        let children: Vec<_> = (0..6)
            .map(|_| list(vec![Cell::Costume(marker.clone())]))
            .collect();
        let mut items: Vec<_> = children.iter().cloned().map(Cell::List).collect();
        items.push(Cell::List(children[0].clone()));
        let root = list(items);
        let source = Cell::List(root.clone());
        let before = graph(std::slice::from_ref(&source)).0;
        let owners_before = Rc::strong_count(&marker);
        let guard = children[blocked_index].borrow_mut();
        for legacy in [false, true] {
            let result = catch_unwind(AssertUnwindSafe(|| {
                if legacy {
                    legacy_clone(&source)
                } else {
                    source.deep_clone()
                }
            }));
            assert!(result.is_err());
            assert_eq!(Rc::strong_count(&marker), owners_before);
        }
        drop(guard);
        assert_eq!(graph(std::slice::from_ref(&source)).0, before);
        let actual = check_clone(&source);
        let Cell::List(snapshot) = actual else {
            unreachable!()
        };
        assert_eq!(Rc::strong_count(&snapshot), 1);
        let weak = Rc::downgrade(&snapshot);
        drop(snapshot);
        assert!(weak.upgrade().is_none());
        assert_eq!(Rc::strong_count(&marker), owners_before);
    }
}

#[test]
fn nonroot_cycles_and_cross_property_aliases_keep_unique_root() {
    let child = list(vec![Cell::Number(7.0)]);
    let object = Rc::new(RefCell::new(vec![(
        "shared".into(),
        Cell::List(child.clone()),
    )]));
    child.borrow_mut().push(Cell::List(child.clone()));
    child.borrow_mut().push(Cell::Object(object.clone()));
    let root = list(vec![
        Cell::List(child.clone()),
        Cell::Object(object),
        Cell::List(child),
    ]);
    let source = Cell::List(root.clone());
    let actual = check_clone(&source);
    let Cell::List(snapshot) = &actual else {
        unreachable!()
    };
    // All memo owners are gone; the child cycle does not keep the root alive.
    assert_eq!(Rc::strong_count(snapshot), 1);
    let first = match &snapshot.borrow()[0] {
        Cell::List(first) => first.clone(),
        _ => unreachable!(),
    };
    first.borrow_mut().push(Cell::Number(11.0));
    let shared = match &snapshot.borrow()[2] {
        Cell::List(shared) => shared.clone(),
        _ => unreachable!(),
    };
    assert_eq!(shared.borrow().len(), 4);
    let source_child = match &root.borrow()[0] {
        Cell::List(child) => child.clone(),
        _ => unreachable!(),
    };
    assert_eq!(source_child.borrow().len(), 3);
    check_items(&root);
    clear_graph(&[source, actual]);
}

#[test]
fn larger_graph_then_midi_root_back_reference_keeps_complete_snapshot() {
    let root = list(Vec::new());
    let first = list(vec![Cell::Number(1.0)]);
    let second = list(vec![Cell::Number(2.0)]);
    let third = list(vec![Cell::Number(3.0)]);
    // This fifth memo node must be registered before walking its root edge.
    let fifth = Rc::new(RefCell::new(vec![
        ("root".into(), Cell::Midi(Rc::new(Cell::List(root.clone())))),
        ("shared".into(), Cell::List(first.clone())),
    ]));
    let midi = Rc::new(Cell::List(first.clone()));
    root.borrow_mut().extend([
        Cell::List(first),
        Cell::List(second),
        Cell::List(third),
        Cell::Object(fifth),
        Cell::Midi(midi.clone()),
        Cell::Midi(midi),
    ]);
    let source = Cell::List(root.clone());
    let actual = check_clone(&source);
    let Cell::List(snapshot) = &actual else {
        unreachable!()
    };
    assert!(Rc::strong_count(snapshot) > 1);
    let items = snapshot.borrow();
    let (Cell::Midi(a), Cell::Midi(b)) = (&items[4], &items[5]) else {
        unreachable!()
    };
    assert!(!Rc::ptr_eq(a, b));
    let (Cell::List(a), Cell::List(b)) = (a.as_ref(), b.as_ref()) else {
        unreachable!()
    };
    assert!(Rc::ptr_eq(a, b));
    drop(items);
    check_items(&root);
    let fresh = check_clone(&source);
    assert!(
        graph(std::slice::from_ref(&actual))
            .1
            .is_disjoint(&graph(std::slice::from_ref(&fresh)).1)
    );
    clear_graph(&[source, actual, fresh]);
}

#[test]
fn object_and_nested_midi_roots_preserve_aliases_and_distinct_lists() {
    let shared = list(vec![
        Cell::Null,
        Cell::Undefined,
        Cell::Number(-0.0),
        Cell::Number(f64::from_bits(0x7ff8_0000_0000_0123)),
        Cell::Text("猫😀e\u{301}".into()),
    ]);
    let equal_but_distinct = list(shared.borrow().clone());
    let object = Rc::new(RefCell::new(vec![
        ("second".into(), Cell::List(shared.clone())),
        ("first".into(), Cell::List(shared.clone())),
        ("different".into(), Cell::List(equal_but_distinct)),
    ]));
    shared
        .borrow_mut()
        .push(Cell::Midi(Rc::new(Cell::Object(object.clone()))));
    let source = Cell::Object(object);
    let actual = check_clone(&source);
    let midi = Cell::Midi(Rc::new(Cell::Midi(Rc::new(source.clone()))));
    let cloned_midi = check_clone(&midi);
    assert!(
        graph(std::slice::from_ref(&actual))
            .1
            .is_disjoint(&graph(std::slice::from_ref(&cloned_midi)).1)
    );
    clear_graph(&[source, actual, midi, cloned_midi]);
}

#[test]
fn borrow_panics_preserve_target_and_allow_a_later_fresh_copy() {
    let child = list(vec![Cell::Number(8.0)]);
    let root = list(
        (0..5)
            .map(|i| Cell::List(list(vec![Cell::Number(i as f64)])))
            .chain([Cell::List(child.clone())])
            .collect(),
    );
    let target = list(vec![Cell::Text("untouched".into())]);
    let before = graph(&[Cell::List(target.clone())]).0;
    for blocked in [&root, &child] {
        let guard = blocked.borrow_mut();
        for legacy in [false, true] {
            let result = catch_unwind(AssertUnwindSafe(|| {
                let copied = if legacy {
                    legacy_items(&root)
                } else {
                    kn_lists::copy_items(&root)
                };
                *target.borrow_mut() = copied;
            }));
            assert!(result.is_err());
            assert_eq!(graph(&[Cell::List(target.clone())]).0, before);
        }
        drop(guard);
        check_items(&root);
    }
    let target_guard = target.borrow_mut();
    for legacy in [false, true] {
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                let copied = if legacy {
                    legacy_items(&root)
                } else {
                    kn_lists::copy_items(&root)
                };
                *target.borrow_mut() = copied;
            }))
            .is_err()
        );
    }
    drop(target_guard);
    assert_eq!(graph(&[Cell::List(target.clone())]).0, before);
    *target.borrow_mut() = kn_lists::copy_items(&root);
    assert_eq!(graph(&target.borrow()).0, graph(&legacy_items(&root)).0);
    let previous = graph(&[Cell::List(root.clone())]).0;
    let aliases = root.clone();
    let copied = kn_lists::copy_items(&root);
    *root.borrow_mut() = copied;
    assert_eq!(graph(&[Cell::List(aliases)]).0, previous);
    clear_graph(&[Cell::List(root), Cell::List(target)]);
}
