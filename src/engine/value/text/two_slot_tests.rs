//! Actual append_to against the frozen original one-Vec traversal.
//! This private child module adds no public API or release instrumentation.
use super::Text;
use std::{cell::Cell, collections::BTreeSet, marker::PhantomData, rc::Rc};

#[derive(Clone, Copy)]
struct VisitState {
    target: usize,
    visits: usize,
    only_root: bool,
    forbidden: [Option<usize>; 2],
    forbidden_visits: usize,
}

thread_local! {
    static VISITS: Cell<Option<VisitState>> = const { Cell::new(None) };
}

struct Scope {
    previous: Option<VisitState>,
    _thread_bound: PhantomData<Rc<()>>,
}

impl Scope {
    fn new(root: &Text) -> Self {
        Self::avoiding(root, [None, None])
    }

    fn avoiding(root: &Text, forbidden: [Option<usize>; 2]) -> Self {
        let previous = VISITS.with(|slot| {
            slot.replace(Some(VisitState {
                target: Rc::as_ptr(&root.0) as usize,
                visits: 0,
                only_root: true,
                forbidden,
                forbidden_visits: 0,
            }))
        });
        Self {
            previous,
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let _ = VISITS.try_with(|slot| slot.set(self.previous));
    }
}

// Fixed cfg(test) hook; no generic observer or release instrumentation.
pub(super) fn record(current: &Text) {
    let Some(mut state) = VISITS.try_with(Cell::get).ok().flatten() else {
        return;
    };
    let identity = Rc::as_ptr(&current.0) as usize;
    if state.forbidden.contains(&Some(identity)) {
        state.forbidden_visits += 1;
    }
    if identity == state.target {
        state.visits += 1;
    } else {
        state.only_root = false;
    }
    let _ = VISITS.try_with(|slot| slot.set(Some(state)));
}

fn observed_append(root: &Text, out: &mut String) -> VisitState {
    let scope = Scope::new(root);
    root.append_to(out); // actual candidate/public path, not a copied candidate
    let state = VISITS.with(Cell::get).expect("active observation");
    drop(scope);
    state
}

// Independent oracle is the original one-Vec loop, copied from source hash
// 5cfdd4118a6678d8903237c31a63f4104c8f042ad4ef526ddf67cf84d53409c6.
// It is never used by the proposed production implementation.
fn original_append(root: &Text, out: &mut String) {
    let mut pending = Vec::new();
    let mut current = root;
    loop {
        if let Some(flat) = current.0.flat.get() {
            out.push_str(flat);
        } else if let Some((left, right)) = &current.0.children {
            pending.push(right);
            current = left;
            continue;
        }
        match pending.pop() {
            Some(next) => current = next,
            None => break,
        }
    }
}

// Records the existing cache identity of each real Node without Deref/as_ref,
// flattening, cloning Text owners or recursively walking shared DAGs.
fn cache_snapshot(root: &Text) -> Vec<(usize, Option<usize>)> {
    let mut seen = BTreeSet::new();
    let mut pending = vec![root];
    let mut result = Vec::new();
    while let Some(current) = pending.pop() {
        let identity = Rc::as_ptr(&current.0) as usize;
        if !seen.insert(identity) {
            continue;
        }
        result.push((
            identity,
            current.0.flat.get().map(|flat| flat.as_ptr() as usize),
        ));
        if let Some((left, right)) = &current.0.children {
            pending.extend([left, right]);
        }
    }
    result.sort_unstable();
    result
}

fn check(root: &Text, bytes: &str, only_root: bool) {
    let before = cache_snapshot(root);
    for prefix in ["", "prefix>", "前🧪\0"] {
        let expected = format!("{prefix}{bytes}");
        for capacity in [0, prefix.len(), expected.len(), expected.len() + 64] {
            let mut old = String::with_capacity(capacity);
            old.push_str(prefix);
            original_append(root, &mut old);
            assert_eq!(old.as_bytes(), expected.as_bytes());
            assert_eq!(cache_snapshot(root), before);

            let mut actual = String::with_capacity(capacity);
            actual.push_str(prefix);
            let previous_capacity = actual.capacity();
            let previous_pointer = actual.as_ptr();
            let visits = observed_append(root, &mut actual);
            assert_eq!(actual.as_bytes(), old.as_bytes());
            assert_eq!(actual.as_bytes(), expected.as_bytes());
            assert_eq!(actual.capacity(), old.capacity());
            if previous_capacity >= expected.len() {
                assert_eq!(actual.capacity(), previous_capacity);
                assert_eq!(actual.as_ptr(), previous_pointer);
            }
            assert!(visits.visits >= 1);
            if only_root {
                assert_eq!(visits.visits, 1);
                assert!(visits.only_root);
            } else {
                assert!(!visits.only_root);
            }
            assert_eq!(cache_snapshot(root), before);
            assert!(VISITS.with(|slot| slot.get().is_none()));
        }
    }
}

fn join(a: &Text, b: &Text) -> Text {
    Text::concat(a, b)
}

#[test]
fn first_second_overflow_and_slot_refill_preserve_dfs_order() {
    let a = Text::from("A");
    let b = Text::from("B");
    let c = Text::from("C");
    let d = Text::from("D");
    let e = Text::from("E");
    let f = Text::from("F");
    let ab = join(&a, &b);
    let abc = join(&ab, &c); // max pending 2: inline-only boundary
    let abcd = join(&abc, &d); // max pending 3: first overflow push
    let cd = join(&c, &d);
    let cde = join(&cd, &e);
    let mixed = join(&join(&ab, &cde), &f);
    // mixed: spill B -> pop slot cde -> refill second E -> spill D -> F.
    for (root, expected) in [
        (&ab, "AB"),
        (&abc, "ABC"),
        (&abcd, "ABCD"),
        (&mixed, "ABCDEF"),
    ] {
        assert!(root.0.flat.get().is_none());
        check(root, expected, false);
        assert!(root.0.flat.get().is_none());
    }
    let mut repeated = mixed.clone();
    for _ in 0..8 {
        repeated = join(&repeated, &mixed);
    }
    check(&repeated, &"ABCDEF".repeat(9), false);
}

#[test]
fn shared_dag_unicode_empty_and_existing_prefix_match_original() {
    let shared = join(&Text::from("猫"), &Text::from("😀\0"));
    let dag = join(&shared, &shared);
    let (left, right) = dag.0.children.as_ref().unwrap();
    assert!(Rc::ptr_eq(&left.0, &right.0));
    assert!(shared.0.flat.get().is_none());
    check(&dag, "猫😀\0猫😀\0", false);
    check(&Text::from(""), "", true);
    check(
        &Text::from("é e\u{301} 𐀀 🧪\0終"),
        "é e\u{301} 𐀀 🧪\0終",
        true,
    );
    assert!(shared.0.flat.get().is_none());
}

#[test]
fn actual_cached_root_uses_cache_without_visiting_retained_children() {
    let root = join(
        &join(&Text::from("猫"), &Text::from("🧪")),
        &Text::from("\0e\u{301}"),
    );
    assert!(root.0.flat.get().is_none());
    assert_eq!(root.as_ref(), "猫🧪\0e\u{301}"); // cache this real Node
    let root_weak = Rc::downgrade(&root.0);
    let (left_weak, right_weak) = {
        let (left, right) = root.0.children.as_ref().unwrap();
        (Rc::downgrade(&left.0), Rc::downgrade(&right.0))
    };
    let cached = root.0.flat.get().unwrap().clone();
    check(&root, "猫🧪\0e\u{301}", true);
    assert!(root.0.children.is_some()); // cache did not erase the real children
    assert!(Rc::ptr_eq(root.0.flat.get().unwrap(), &cached));
    drop(root);
    assert!(root_weak.upgrade().is_none());
    assert!(left_weak.upgrade().is_none());
    assert!(right_weak.upgrade().is_none());
}

#[test]
fn cached_internal_node_bypasses_its_real_retained_children() {
    let middle = join(&Text::from("左😀"), &Text::from("右\0"));
    let root = join(&middle, &Text::from("終e\u{301}"));
    let (stored_middle, _) = root.0.children.as_ref().unwrap();
    assert!(Rc::ptr_eq(&stored_middle.0, &middle.0));
    // Cache after attaching it, so for_concat cannot replace it with a leaf.
    assert_eq!(middle.as_ref(), "左😀右\0");
    assert!(middle.0.children.is_some());
    let before = cache_snapshot(&root);
    let forbidden = {
        let (left, right) = middle.0.children.as_ref().unwrap();
        [
            Some(Rc::as_ptr(&left.0) as usize),
            Some(Rc::as_ptr(&right.0) as usize),
        ]
    };
    let mut old = String::from("prefix🧪:");
    original_append(&root, &mut old);
    let mut actual = String::from("prefix🧪:");
    let scope = Scope::avoiding(&root, forbidden);
    root.append_to(&mut actual);
    let state = VISITS.with(Cell::get).unwrap();
    drop(scope);
    assert_eq!(actual, "prefix🧪:左😀右\0終e\u{301}");
    assert_eq!(actual, old);
    assert_eq!(state.visits, 1);
    assert!(!state.only_root);
    assert_eq!(state.forbidden_visits, 0);
    assert_eq!(cache_snapshot(&root), before);
    assert!(VISITS.with(|slot| slot.get().is_none()));
}

#[test]
fn deep_left_right_and_alternating_trees_match_original_without_cache_writes() {
    for shape in 0..3 {
        let unit = Text::from("猫🧪\0");
        let mut root = unit.clone();
        for at in 0..2048 {
            root = if shape == 1 || shape == 2 && at % 2 == 0 {
                join(&unit, &root)
            } else {
                join(&root, &unit)
            };
        }
        let expected = "猫🧪\0".repeat(2049);
        assert!(root.0.flat.get().is_none());
        check(&root, &expected, false);
    }
}

#[test]
fn optional_observation_restores_state_after_panic() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    assert!(VISITS.with(|slot| slot.get().is_none()));
    let root = Text::from("root");
    let failed = catch_unwind(AssertUnwindSafe(|| {
        let _scope = Scope::new(&root);
        record(&root);
        panic!("check test-only scope cleanup");
    }));
    assert!(failed.is_err());
    assert!(VISITS.with(|slot| slot.get().is_none()));
}
