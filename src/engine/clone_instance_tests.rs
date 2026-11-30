//! Live instance differential against the frozen pre-constructor Clone/reset path.
//! The reference methods retain ordinary Sprite::clone and their complete old
//! reset, cap and publication logic. They never call clone_for_instance_base.
use super::*;

impl Engine {
    fn instance_old_clone(&mut self, source: usize, split: Option<(f64, f64)>) -> Result<()> {
        #[cfg(feature = "interp-profile")]
        let _profile = interp_profile::span("clone_sprite", &());
        ensure!(!self.sprites[source].stage, "the stage cannot be cloned");
        ensure!(
            self.program.semantics != RuntimeSemantics::Kitten4
                || self.sprites[source].clone_index == 0,
            "Kitten 4 clone body cannot clone itself"
        );
        if !self.sprites[source].alive {
            return Ok(());
        }
        let origin = self.sprites[source].origin;
        if self.program.semantics == RuntimeSemantics::Kitten4 {
            // Official iNFq clone_entity: per-entity, per-frame guard uses >300,
            // so the 301st creation succeeds. This is NOT a live clone cap.
            let count = self.clone_counts.entry(origin).or_default();
            if *count > 300 {
                return Ok(());
            }
            *count += 1;
        }
        let live = {
            #[cfg(feature = "interp-profile")]
            let _profile = interp_profile::span("clone_scan", &());
            self.clone_index.slots(origin).len()
        };
        if self.program.semantics != RuntimeSemantics::Kitten4 && live >= 300 {
            return Ok(());
        }
        // Official RuntimeDataImpl/clone_created evicts the oldest clone when
        // per_entity_clone_limit (512 in Kitten 4) is exceeded, not the newest.
        if self.program.semantics == RuntimeSemantics::Kitten4
            && live >= 512
            && let Some(oldest) = self
                .clone_index
                .slots(origin)
                .iter()
                .copied()
                .min_by_key(|&i| (self.sprites[i].clone_index, i))
        {
            self.instance_old_delete(oldest);
        }
        self.clone_serial += 1;
        let mut sprite = self.sprites[source].clone();
        sprite.variables = self.copy_actor_variables(source);
        sprite.id = format!("{}#{}", self.sprites[origin].id, self.clone_serial);
        sprite.clone_index = live as u32 + 1;
        if self.program.semantics == RuntimeSemantics::Kitten4 {
            let order = self.clone_orders.entry(origin).or_default();
            *order += 1;
            sprite.clone_index = *order;
        }
        sprite.empty_code = self.program.semantics == RuntimeSemantics::Kitten4 && split.is_none();
        if let Some((x, y)) = split {
            sprite.x = if x.is_nan() { 0.0 } else { x };
            sprite.y = if y.is_nan() { 0.0 } else { y };
        }
        sprite.pen = false;
        sprite.pen_listeners = 0;
        sprite.fill_path = None;
        if split.is_some() {
            // Official clone-state.bcm: a fresh brush, not a copy of the source.
            sprite.size = 1.0;
            sprite.color = [0.0, 0.0, 0.0, 1.0];
            sprite.hsv = [0.0, 0.0, 0.0];
        }
        let index = if let Some(slot) = self.free_slots.pop() {
            self.sprites[slot] = sprite;
            slot
        } else {
            self.sprites.push(sprite);
            self.dirty.push(true);
            self.sprites.len() - 1
        };
        self.dirty[index] = true;
        self.clone_index.insert(origin, index);
        if self.program.semantics == RuntimeSemantics::Kitten4 {
            self.clone_legacy_physics_body(source, index);
        }
        self.clones += 1;
        let extends_pen = self.pen_layer > 0
            && self.order.get(self.pen_layer - 1).is_some_and(|&target| {
                target == source
                    || self
                        .clone_layers
                        .get(&origin)
                        .is_some_and(|chain| chain.contains(&target))
            });
        // Official clone_actor: legacy projects append at the top; >=4.1.0
        // inserts above the latest still-linked clone, or above the original.
        // KN retains its own directly-behind-source policy.
        let at = if self.program.semantics == RuntimeSemantics::Kitten4 {
            if self.program.linked_clone_layers {
                let chain = self.clone_layers.entry(origin).or_default();
                let anchor = chain.last().copied().unwrap_or(source);
                chain.push(index);
                self.order
                    .iter()
                    .position(|&i| i == anchor)
                    .map_or(self.order.len(), |i| i + 1)
            } else {
                self.order.len()
            }
        } else {
            self.order.iter().position(|&i| i == source).unwrap_or(0)
        };
        self.order.insert(at, index);
        if self.program.semantics == RuntimeSemantics::Kitten4
            && self.pen_layer > 0
            && (at < self.pen_layer || extends_pen)
        {
            self.pen_layer += 1;
        }
        if self.program.semantics == RuntimeSemantics::KnCurrent && at < self.pen_layer {
            self.pen_layer += 1;
        }
        self.order_dirty = true;
        for script in 0..self.program.scripts.len() {
            let event = &self.program.scripts[script].event;
            let starts = if split.is_some() {
                matches!(
                    event,
                    ScriptEvent::Start | ScriptEvent::K4GlobalStart | ScriptEvent::K4SceneActivate
                )
            } else {
                matches!(event, ScriptEvent::CloneStart)
            };
            if starts
                && self.program.scripts[script].actor == origin
                && let Some(task) = self.spawn(script, index)
                && self.program.semantics == RuntimeSemantics::KnCurrent
            {
                self.ready.push_back(task);
            }
        }
        Ok(())
    }
    fn instance_old_delete(&mut self, index: usize) {
        // Actual deletion also serves immediate scene/cap cleanup. Never let
        // an old motion target a clone slot reused later in this same tick.
        self.kn_motion.retain(|motion| motion.actor != index);
        self.k4_pending_disposals.retain(|&actor| actor != index);
        if !self.sprites[index].alive {
            return;
        }
        self.bump_state.retain(|&(_, actor), _| actor != index);
        self.remove_physics_body(index);
        for task in 0..self.tasks.len() {
            if self.tasks[task].actor == index {
                self.finish_task(task);
            }
        }
        let sprite = &mut self.sprites[index];
        self.clone_index.remove(sprite.origin, index);
        sprite.alive = false;
        sprite.variables.clear();
        // Reusable slots must not retain a deleted clone's potentially large
        // unfinished contour, rendered text or speech bubble until reuse. K4
        // reaches this boundary only after its deferred disposal has completed.
        sprite.fill_path = None;
        sprite.text = None;
        sprite.dialog = None;
        sprite.visible = false;
        self.removed.push(sprite.id.clone());
        if self
            .order
            .iter()
            .position(|&i| i == index)
            .is_some_and(|at| at < self.pen_layer)
        {
            self.pen_layer -= 1;
        }
        self.order.retain(|&i| i != index);
        if let Some(chain) = self.clone_layers.get_mut(&self.sprites[index].origin) {
            chain.retain(|&i| i != index);
        }
        self.order_dirty = true;
        // Original indices are stable program references, never reusable slots.
        if self.sprites[index].clone_index > 0 {
            self.free_slots.push(index);
            self.clones -= 1;
        }
    }
}

struct Pair {
    candidate: Engine,
    reference: Engine,
    origins: Vec<usize>,
}

fn engine(semantics: RuntimeSemantics, linked: bool) -> Engine {
    let mut document = crate::studio::document::Document::blank();
    let scene = document.value()["scenes"]["sortList"][0]
        .as_str()
        .unwrap()
        .to_owned();
    document.add_actor(&scene).unwrap();
    let mut program = Program::compile(document.value()).unwrap();
    program.semantics = semantics;
    program.linked_clone_layers = linked;
    program.ops = vec![Op::Halt];
    program.sources = vec!["instance-terminal".into()];
    program.scripts.clear();
    for (actor, sprite) in program.sprites.iter().enumerate() {
        if !sprite.stage {
            for (suffix, event) in [
                ("start", ScriptEvent::Start),
                ("clone", ScriptEvent::CloneStart),
            ] {
                program.scripts.push(Script {
                    start: 0,
                    hat: format!("instance-{suffix}-{actor}"),
                    actor,
                    event,
                });
            }
        }
    }
    program.actor_variable_names = (0..12).map(|i| format!("instance-variable-{i}")).collect();
    let mut engine = Engine::new(program);
    engine.disable_jit();
    engine.use_virtual_clock();
    engine.set_random_seed(53);
    engine.start();
    engine
}

// Clearing only the observation's shallow private table makes ordinary Debug
// safe for cyclic variable graphs. The live source is never modified.
fn sprite_state(sprite: &Sprite) -> (String, Vec<u64>) {
    let mut detached = sprite.clone();
    detached.variables.clear();
    let mut bits = vec![
        sprite.x.to_bits(),
        sprite.y.to_bits(),
        sprite.direction.to_bits(),
        sprite.scale.to_bits(),
        sprite.opacity.to_bits(),
        sprite.size_x.to_bits(),
        sprite.size_y.to_bits(),
        sprite.text_style.0.to_bits(),
        sprite.size.to_bits(),
    ];
    bits.extend(sprite.effects.iter().map(|n| n.to_bits()));
    bits.extend(sprite.hsv.iter().map(|n| n.to_bits()));
    bits.extend(sprite.color.iter().map(|n| u64::from(n.to_bits())));
    if let Some(n) = sprite.text_scale {
        bits.push(n.to_bits());
    }
    if let Some(text) = &sprite.text {
        bits.push(text.size.to_bits());
    }
    if let Some(color) = sprite.fill_color {
        bits.extend(color.iter().map(|n| u64::from(n.to_bits())));
    }
    if let Some(path) = &sprite.fill_path {
        bits.extend(path.iter().flatten().map(|n| n.to_bits()));
    }
    if let Some(mesh) = &sprite.soft_mesh {
        bits.extend(mesh.vertices.iter().flatten().map(|n| n.to_bits()));
    }
    (format!("{detached:?}"), bits)
}

fn animation_state(anim: &Option<Anim>) -> (String, Vec<u64>) {
    let mut bits = vec![];
    if let Some(Anim::EntityVisibility {
        start,
        duration,
        targets,
        ..
    }) = anim
    {
        bits.extend([start.to_bits(), duration.to_bits()]);
        bits.extend(targets.iter().map(|(_, opacity)| opacity.to_bits()));
    }
    (format!("{anim:?}"), bits)
}

fn list(cell: &Cell) -> List {
    match cell {
        Cell::List(list) => list.clone(),
        _ => panic!("fixture requires a list"),
    }
}

fn variable_list(engine: &Engine, actor: usize, slot: usize) -> List {
    list(engine.sprites[actor].variables.get(&slot).unwrap())
}

impl Pair {
    fn new(semantics: RuntimeSemantics, linked: bool) -> Self {
        // Separate compiles prevent shared mutable graph storage across engines.
        let candidate = engine(semantics, linked);
        let reference = engine(semantics, linked);
        let origins = candidate
            .sprites
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (!s.stage).then_some(i))
            .collect();
        let pair = Self {
            candidate,
            reference,
            origins,
        };
        pair.same("initial");
        pair
    }

    fn same(&self, phase: &str) {
        let a = &self.candidate;
        let b = &self.reference;
        assert_eq!(
            a.jit_debug_snapshot(),
            b.jit_debug_snapshot(),
            "{phase}: typed graph/task state"
        );
        assert_eq!(a.sprites.len(), b.sprites.len());
        for (left, right) in a.sprites.iter().zip(&b.sprites) {
            assert_eq!(
                sprite_state(left),
                sprite_state(right),
                "{phase}: full non-variable Sprite state/bits"
            );
        }
        assert_eq!(a.tasks.len(), b.tasks.len());
        for (left, right) in a.tasks.iter().zip(&b.tasks) {
            assert_eq!(
                animation_state(&left.anim),
                animation_state(&right.anim),
                "{phase}: Task.anim"
            );
            assert_eq!(
                (
                    left.created,
                    left.script,
                    left.global_start,
                    left.kn_when,
                    left.bumped
                ),
                (
                    right.created,
                    right.script,
                    right.global_start,
                    right.kn_when,
                    right.bumped
                )
            );
        }
        for origin in 0..a.program.sprites.len() {
            assert_eq!(
                a.clone_index.slots(origin),
                b.clone_index.slots(origin),
                "{phase}: raw membership order"
            );
        }
        assert_eq!(a.clone_layers, b.clone_layers, "{phase}: linked chains");
        assert_eq!(a.order, b.order, "{phase}: painter order");
        assert_eq!(a.scene_orders, b.scene_orders);
        assert_eq!(a.dirty, b.dirty);
        assert_eq!(a.free_slots, b.free_slots);
        assert_eq!(a.removed, b.removed);
        assert_eq!(a.ready, b.ready);
        assert_eq!(a.clone_counts, b.clone_counts);
        assert_eq!(a.clone_orders, b.clone_orders);
        assert_eq!(a.k4_pending_disposals, b.k4_pending_disposals);
        assert_eq!(a.input_targets, b.input_targets);
        assert_eq!(a.oracle_events, b.oracle_events);
        assert_eq!(
            (
                a.clone_serial,
                a.clones,
                a.pen_layer,
                a.order_dirty,
                a.next_task_id
            ),
            (
                b.clone_serial,
                b.clones,
                b.pen_layer,
                b.order_dirty,
                b.next_task_id
            )
        );
    }

    fn clone_actor(&mut self, source: usize, split: Option<(f64, f64)>) -> usize {
        let serial = self.candidate.clone_serial;
        self.candidate.clone_sprite(source, split).unwrap();
        self.reference.instance_old_clone(source, split).unwrap();
        assert_eq!(
            self.candidate.clone_serial,
            serial + 1,
            "fixture creation must succeed"
        );
        let slot = *self
            .candidate
            .clone_index
            .slots(self.candidate.sprites[source].origin)
            .last()
            .unwrap();
        // insert appends membership even when it publishes a reused slot.
        assert_eq!(
            self.candidate.sprites[slot].id,
            self.reference.sprites[slot].id
        );
        slot
    }

    fn delete(&mut self, actor: usize) {
        self.candidate.delete_clone(actor);
        self.reference.instance_old_delete(actor);
        self.same("delete");
    }

    fn clear_frame_counts(&mut self) {
        self.candidate.clone_counts.clear();
        self.reference.clone_counts.clear();
    }
}

// Drain container edges so test-only cyclic fixtures do not leak after success
// or assertion unwinding. Neither construction path uses this cleanup helper.
impl Drop for Pair {
    fn drop(&mut self) {
        for engine in [&mut self.candidate, &mut self.reference] {
            let mut pending: Vec<_> = engine
                .sprites
                .iter()
                .flat_map(|s| s.variables.iter().map(|(_, v)| v.clone()))
                .collect();
            let mut seen = BTreeSet::new();
            while let Some(cell) = pending.pop() {
                match cell {
                    Cell::List(list) if seen.insert((false, Rc::as_ptr(&list) as usize)) => {
                        pending.extend(list.borrow_mut().drain(..));
                    }
                    Cell::Object(object) if seen.insert((true, Rc::as_ptr(&object) as usize)) => {
                        pending.extend(object.borrow_mut().drain(..).map(|(_, v)| v));
                    }
                    Cell::Midi(value) => pending.push((*value).clone()),
                    _ => {}
                }
            }
        }
    }
}

fn rich_fields(sprite: &mut Sprite) {
    sprite.name = "live \"source\" costume/text".into();
    sprite.style = Some("instance-style-b".into());
    sprite.styles = vec![
        "instance-style-a".into(),
        "instance-style-b".into(),
        "instance-style-c".into(),
    ];
    sprite.camp = RoleCamp::Custom("arbitrary camp value".into());
    sprite.x = -0.0;
    sprite.y = f64::from_bits(0x7ff8_0000_0000_0042);
    sprite.direction = f64::NEG_INFINITY;
    sprite.scale = -120.0;
    sprite.visible = true;
    sprite.opacity = 0.375;
    sprite.effects = [1.0, -0.0, 3.0, 4.0, f64::INFINITY, 6.0, 7.0, 8.0];
    sprite.k4_twist_enabled = true;
    sprite.size_x = -80.0;
    sprite.size_y = f64::from_bits(0x7ff8_0000_0000_0084);
    sprite.flip_x = true;
    sprite.flip_y = true;
    sprite.rotation_type = 1;
    sprite.dialog = Some(Dialog {
        text: "full thought bubble \nowned text".into(),
        think: true,
    });
    sprite.draggable = true;
    sprite.text = Some(SpriteText {
        text: "rendered live text".into(),
        size: -0.0,
        color: "#123456".into(),
    });
    sprite.text_style = (f64::from_bits(0x7ff8_0000_0000_0108), 0x123456);
    sprite.text_scale = Some(-0.0);
    sprite.soft_mesh = Some(SoftMesh {
        vertices: vec![
            [1.0, -0.0, 0.0, 1.0],
            [2.0, 3.0, 1.0, 1.0],
            [f64::from_bits(0x7ff8_0000_0000_0210), 4.0, 0.0, 0.0],
        ],
        triangles: vec![[0, 1, 2]],
    });
    sprite.pen = true;
    sprite.pen_listeners = 7;
    sprite.color = [-0.0, 0.25, 0.5, 0.75];
    sprite.hsv = [123.0, 0.5, -0.0];
    sprite.size = -3.5;
    sprite.fill_color = Some([0.25, -0.0, 0.75, 1.0]);
    sprite.fill_path = Some((0..257).map(|i| [i as f64, -(i as f64)]).collect());
}

fn graph_variables(sprite: &mut Sprite) {
    let shared: List = Rc::new(RefCell::new(vec![Cell::Number(3.0)]));
    let root: List = Default::default();
    root.borrow_mut().extend([
        Cell::List(shared.clone()),
        Cell::List(shared.clone()),
        Cell::List(root.clone()),
        Cell::Midi(Rc::new(Cell::List(root.clone()))),
    ]);
    let object: value::Object = Default::default();
    object.borrow_mut().extend([
        ("first".into(), Cell::List(shared.clone())),
        ("second".into(), Cell::List(shared)),
        ("list".into(), Cell::List(root.clone())),
        ("self".into(), Cell::Object(object.clone())),
    ]);
    sprite.variables = [
        (0, Cell::Number(-0.0)),
        (1, Cell::List(root.clone())),
        (2, Cell::List(root.clone())),
        (3, Cell::Object(object)),
        (4, Cell::Midi(Rc::new(Cell::List(root)))),
        (
            5,
            Cell::concat(&Cell::Text("left".into()), &Cell::Text("right".into())),
        ),
        (6, Cell::Costume(Rc::from("costume-identity"))),
        (7, Cell::Undefined),
        (8, Cell::Null),
    ]
    .into_iter()
    .collect();
}

#[test]
fn clone_instance_complete_live_fields_match_ordinary_clone_resets() {
    for semantics in [RuntimeSemantics::KnCurrent, RuntimeSemantics::Kitten4] {
        for split in [
            None,
            Some((f64::NAN, -0.0)),
            Some((f64::INFINITY, f64::NEG_INFINITY)),
        ] {
            let mut pair = Pair::new(semantics, true);
            let origin = pair.origins[0];
            for engine in [&mut pair.candidate, &mut pair.reference] {
                rich_fields(&mut engine.sprites[origin]);
                engine.sprites[origin].variables = [(0, Cell::Text("private live text".into()))]
                    .into_iter()
                    .collect();
                engine.trace_blocks();
            }
            let source_before = sprite_state(&pair.candidate.sprites[origin]);
            let cloned = pair.clone_actor(origin, split);
            pair.same("complete field/Clone-reset matrix");
            assert_eq!(sprite_state(&pair.candidate.sprites[origin]), source_before);
            let sprite = &pair.candidate.sprites[cloned];
            assert!(sprite.fill_path.is_none());
            assert!(!sprite.pen);
            assert_eq!(sprite.pen_listeners, 0);
            assert_eq!(sprite.fill_color, pair.candidate.sprites[origin].fill_color);
            assert!(sprite.dialog.as_ref().unwrap().think);
            assert_eq!(sprite.styles.len(), 3);
            assert_eq!(sprite.camp.id(), Some("arbitrary camp value"));
            assert!(sprite.soft_mesh.is_some());
            assert!(sprite.flip_x && sprite.flip_y);
            assert_eq!(sprite.text_scale.unwrap().to_bits(), (-0.0f64).to_bits());
            if split.is_some() {
                assert_eq!(sprite.size.to_bits(), 1.0f64.to_bits());
                assert_eq!(sprite.color, [0.0, 0.0, 0.0, 1.0]);
                assert_eq!(sprite.hsv, [0.0, 0.0, 0.0]);
            }
            if split.is_some_and(|(x, _)| x.is_nan()) {
                assert_eq!(sprite.x.to_bits(), 0.0f64.to_bits());
                assert_eq!(sprite.y.to_bits(), (-0.0f64).to_bits());
            }
        }
    }
}

#[test]
fn clone_instance_graph_aliases_cycles_and_live_clone_source_match_old() {
    let mut pair = Pair::new(RuntimeSemantics::KnCurrent, false);
    let origin = pair.origins[0];
    for engine in [&mut pair.candidate, &mut pair.reference] {
        rich_fields(&mut engine.sprites[origin]);
        graph_variables(&mut engine.sprites[origin]);
    }
    let first = pair.clone_actor(origin, None);
    let second = pair.clone_actor(origin, None);
    pair.same("cyclic/shared graph cloning");
    for engine in [&mut pair.candidate, &mut pair.reference] {
        let source = variable_list(engine, origin, 1);
        let one = variable_list(engine, first, 1);
        let other_variable = variable_list(engine, first, 2);
        let other_clone = variable_list(engine, second, 1);
        assert!(!Rc::ptr_eq(&source, &one));
        assert!(
            !Rc::ptr_eq(&one, &other_variable),
            "old per-variable memo splits aliases"
        );
        assert!(!Rc::ptr_eq(&one, &other_clone));
        let child = list(&one.borrow()[0]);
        assert!(Rc::ptr_eq(&child, &list(&one.borrow()[1])));
        assert!(
            Rc::ptr_eq(&one, &list(&one.borrow()[2])),
            "root cycle preserved"
        );
        child.borrow_mut().push(Cell::Number(99.0));
        assert_eq!(list(&source.borrow()[0]).borrow().len(), 1);
        assert_eq!(list(&other_variable.borrow()[0]).borrow().len(), 1);
        assert_eq!(list(&other_clone.borrow()[0]).borrow().len(), 1);
        engine.sprites[first]
            .dialog
            .as_mut()
            .unwrap()
            .text
            .push_str(" clone mutation");
    }
    assert!(
        !Rc::ptr_eq(
            &variable_list(&pair.candidate, first, 1),
            &variable_list(&pair.reference, first, 1)
        ),
        "two engines must not share mutable graph storage"
    );
    pair.same("clone graph mutation stays isolated");
    let grandchild = pair.clone_actor(first, None);
    assert_eq!(pair.candidate.sprites[grandchild].origin, origin);
    assert_eq!(
        list(&variable_list(&pair.candidate, grandchild, 1).borrow()[0])
            .borrow()
            .len(),
        2,
        "clone-of-clone copies that live clone's modified graph"
    );
    pair.same("KN live clone-of-clone source");
}

#[test]
fn clone_instance_refmut_panic_preserves_source_and_old_partial_effects() {
    let mut pair = Pair::new(RuntimeSemantics::Kitten4, true);
    let origin = pair.origins[0];
    for engine in [&mut pair.candidate, &mut pair.reference] {
        rich_fields(&mut engine.sprites[origin]);
        let root: List = Rc::new(RefCell::new(vec![Cell::Number(1.0)]));
        engine.sprites[origin].variables = [(0, Cell::Number(3.0)), (1, Cell::List(root))]
            .into_iter()
            .collect();
    }
    let before_fields = sprite_state(&pair.candidate.sprites[origin]);
    let before_graph = pair.candidate.jit_debug_snapshot();
    let a = variable_list(&pair.candidate, origin, 1);
    let b = variable_list(&pair.reference, origin, 1);
    let owners_a = Rc::strong_count(&a);
    let owners_b = Rc::strong_count(&b);
    let mut borrow_a = a.borrow_mut();
    let mut borrow_b = b.borrow_mut();
    let actual = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pair.candidate.clone_sprite(origin, None)
    }));
    let expected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pair.reference.instance_old_clone(origin, None)
    }));
    assert!(
        actual.is_err() && expected.is_err(),
        "both deep copies must encounter the live RefMut"
    );
    borrow_a.push(Cell::Null);
    borrow_b.push(Cell::Null);
    assert!(matches!(borrow_a.pop(), Some(Cell::Null)));
    assert!(matches!(borrow_b.pop(), Some(Cell::Null)));
    drop(borrow_a);
    drop(borrow_b);
    assert_eq!(Rc::strong_count(&a), owners_a);
    assert_eq!(Rc::strong_count(&b), owners_b);
    assert_eq!(sprite_state(&pair.candidate.sprites[origin]), before_fields);
    assert_eq!(
        pair.candidate.jit_debug_snapshot(),
        before_graph,
        "source graph/tasks unchanged after releasing the guard"
    );
    // Old clone creation already changed these counters before the borrow panic.
    // This test deliberately does not promise whole-operation rollback.
    assert_eq!(pair.candidate.clone_serial, 1);
    assert_eq!(pair.candidate.clone_counts[&origin], 1);
    assert_eq!(pair.candidate.clones, 0);
    pair.same("borrow panic preserves source and existing partial counter effects");
    a.borrow_mut().push(Cell::Number(2.0));
    b.borrow_mut().push(Cell::Number(2.0));
    let cloned = pair.clone_actor(origin, None);
    assert_eq!(variable_list(&pair.candidate, cloned, 1).borrow().len(), 2);
    pair.same("creation succeeds after RefMut is released");
}

#[test]
fn clone_instance_linked_chains_reused_slots_and_guard_errors_match_old() {
    for linked in [false, true] {
        let mut pair = Pair::new(RuntimeSemantics::Kitten4, linked);
        let a = pair.origins[0];
        let b = pair.origins[1];
        let one = pair.clone_actor(a, Some((1.0, 2.0)));
        let two = pair.clone_actor(a, Some((3.0, 4.0)));
        pair.clone_actor(b, None);
        for engine in [&mut pair.candidate, &mut pair.reference] {
            engine.layer_with_pen(two, false);
            engine.layer_with_pen(two, true);
        }
        pair.delete(one);
        let reused = pair.clone_actor(b, None);
        assert_eq!(reused, one);
        pair.same("linked/legacy insertion, pen detachment and cross-origin reuse");
        let serial = pair.candidate.clone_serial;
        assert!(pair.candidate.clone_sprite(two, None).is_err());
        assert!(pair.reference.instance_old_clone(two, None).is_err());
        assert_eq!(pair.candidate.clone_serial, serial);
        pair.same("K4 clone body rejection");
        pair.candidate.clone_counts.insert(a, 301);
        pair.reference.clone_counts.insert(a, 301);
        pair.candidate.clone_sprite(a, None).unwrap();
        pair.reference.instance_old_clone(a, None).unwrap();
        assert_eq!(pair.candidate.clone_serial, serial);
        pair.same("K4 per-frame guard returns before construction");
    }
}

#[test]
fn clone_instance_cap_stale_self_fade_slot_matches_old_phase() {
    let mut pair = Pair::new(RuntimeSemantics::Kitten4, true);
    let origin = pair.origins[0];
    let first = pair.clone_actor(origin, Some((5.0, 6.0)));
    let owner = pair
        .candidate
        .tasks
        .iter()
        .position(|t| t.actor == first)
        .unwrap();
    for engine in [&mut pair.candidate, &mut pair.reference] {
        engine.start_entity_visibility(owner, first, vec![usize::MAX], 1.0, false);
    }
    // This is a controlled script/visibility-phase fixture. Count-map clearing
    // makes legal batches without claiming independent next-frame scheduling.
    for i in 0..511 {
        if i % 250 == 0 {
            pair.clear_frame_counts();
        }
        pair.clone_actor(origin, None);
    }
    assert_eq!(pair.candidate.clone_index.slots(origin).len(), 512);
    pair.clear_frame_counts();
    let old_id = pair.candidate.sprites[first].id.clone();
    let new_actor = pair.clone_actor(origin, Some((15.0, 16.0)));
    assert_eq!(
        new_actor, first,
        "cap deletion publishes the victim slot to LIFO reuse"
    );
    assert!(pair.candidate.removed.contains(&old_id));
    assert!(pair.candidate.tasks[owner].done);
    assert!(
        matches!(
            pair.candidate.tasks[owner].anim,
            Some(Anim::EntityVisibility { .. })
        ),
        "old done owner still carries its current-phase animation"
    );
    let before = pair.candidate.sprites[new_actor].opacity;
    pair.same("cap delete/reuse before visibility and before task compaction");
    for engine in [&mut pair.candidate, &mut pair.reference] {
        engine.time = 0.25;
        engine.tick_entity_visibility(0.25);
    }
    assert!(
        pair.candidate.sprites[new_actor].opacity < before,
        "old slot target contributes to the new occupant in this phase"
    );
    pair.same("unchanged stale-slot final-alpha behavior");
}
