//! Entry disposal differential against the full frozen pre-batch phase/delete.
//! Reference cap creation calls the frozen immediate delete as well.
use super::*;

impl Engine {
    fn disposal_old_delete(&mut self, index: usize) {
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
    fn disposal_old_clone(&mut self, source: usize, split: Option<(f64, f64)>) -> Result<()> {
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
            self.disposal_old_delete(oldest);
        }
        self.clone_serial += 1;
        let mut sprite = self.sprites[source].clone_for_instance_base();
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
    fn disposal_old_phase(&mut self) {
        #[cfg(feature = "interp-profile")]
        let _profile = super::interp_profile::span("dispose_requested_entities", &());
        for actor in std::mem::take(&mut self.k4_pending_disposals) {
            self.disposal_old_delete(actor);
        }
    }
}

struct Pair {
    candidate: Engine,
    reference: Engine,
    origins: Vec<usize>,
    offscene: usize,
}

fn engine(semantics: RuntimeSemantics) -> Engine {
    let mut document = crate::studio::document::Document::blank();
    let scene = document.value()["scenes"]["sortList"][0]
        .as_str()
        .unwrap()
        .to_owned();
    document.add_actor(&scene).unwrap();
    let other = document.add_scene().unwrap();
    document.add_actor(&other).unwrap();
    let mut program = Program::compile(document.value()).unwrap();
    program.semantics = semantics;
    program.linked_clone_layers = true;
    program.ops = vec![Op::Halt];
    program.sources = vec!["disposal-batch-terminal".into()];
    program.scripts = program
        .sprites
        .iter()
        .enumerate()
        .filter(|(_, sprite)| !sprite.stage)
        .map(|(actor, _)| Script {
            start: 0,
            actor,
            hat: format!("disposal-start-{actor}"),
            event: ScriptEvent::Start,
        })
        .collect();
    program.actor_variable_names = vec!["private-scalar".into(), "private-list".into()];
    program.audio_resources = crate::audio::State::resources(&serde_json::json!({
        "audios":{"sortList":["batch-audio"],"audiosDict":{
            "batch-audio":{"name":"batch-audio","duration":100.0}
        }}
    }));
    let mut engine = Engine::new(program);
    engine.disable_jit();
    engine.use_virtual_clock();
    engine.set_random_seed(61);
    engine.start();
    engine.trace_blocks();
    engine
}

fn physical_state(engine: &mut Engine) -> Vec<u64> {
    let mut state = vec![];
    for actor in 0..engine.sprites.len() {
        for property in [
            physics::Property::Speed,
            physics::Property::Direction,
            physics::Property::Mass,
            physics::Property::Friction,
            physics::Property::Restitution,
            physics::Property::Flexibility,
            physics::Property::Density,
        ] {
            // This getter does not create a missing body. Existing bodies are
            // observed at the same point on each side, including dead slots.
            state.push(engine.legacy_physics_property(actor, property).to_bits());
        }
    }
    state
}

impl Pair {
    fn new() -> Self {
        Self::with_semantics(RuntimeSemantics::Kitten4)
    }

    fn with_semantics(semantics: RuntimeSemantics) -> Self {
        let candidate = engine(semantics);
        let reference = engine(semantics);
        let origins = candidate
            .sprites
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (!s.stage && s.scene == candidate.current_scene).then_some(i))
            .collect();
        let offscene = candidate
            .sprites
            .iter()
            .position(|s| !s.stage && s.scene != candidate.current_scene)
            .unwrap();
        let mut pair = Self {
            candidate,
            reference,
            origins,
            offscene,
        };
        pair.same("initial");
        pair
    }

    fn same(&mut self, phase: &str) {
        assert_eq!(
            physical_state(&mut self.candidate),
            physical_state(&mut self.reference),
            "{phase}: registered physics properties/membership"
        );
        let a = &self.candidate;
        let b = &self.reference;
        assert_eq!(a.debug_snapshot(), b.debug_snapshot(), "{phase}: debug");
        assert_eq!(
            a.oracle_snapshot(0),
            b.oracle_snapshot(0),
            "{phase}: all live actors/variables"
        );
        assert_eq!(
            a.jit_debug_snapshot(),
            b.jit_debug_snapshot(),
            "{phase}: typed graph/tasks"
        );
        assert_eq!(
            format!("{:?}", a.sprites),
            format!("{:?}", b.sprites),
            "{phase}: complete slots including dead retained storage"
        );
        assert_eq!(a.tasks.len(), b.tasks.len());
        for (left, right) in a.tasks.iter().zip(&b.tasks) {
            assert_eq!(format!("{:?}", left.anim), format!("{:?}", right.anim));
            assert_eq!(
                format!("{:?}", left.timeline),
                format!("{:?}", right.timeline)
            );
        }
        for origin in 0..a.program.sprites.len() {
            assert_eq!(
                a.clone_index.slots(origin),
                b.clone_index.slots(origin),
                "{phase}: raw clone membership"
            );
        }
        assert_eq!(a.order, b.order, "{phase}: exact stable order");
        assert_eq!(
            a.scene_orders, b.scene_orders,
            "{phase}: saved orders including unrelated stale entries"
        );
        assert_eq!(a.pen_layer, b.pen_layer, "{phase}: pen boundary");
        assert_eq!(a.clone_layers, b.clone_layers);
        assert_eq!(a.removed, b.removed);
        assert_eq!(a.free_slots, b.free_slots);
        assert_eq!(a.dirty, b.dirty);
        assert_eq!(a.order_dirty, b.order_dirty);
        assert_eq!(a.ready, b.ready);
        assert_eq!(a.clone_counts, b.clone_counts);
        assert_eq!(a.clone_orders, b.clone_orders);
        assert_eq!(a.k4_pending_disposals, b.k4_pending_disposals);
        assert_eq!(a.bump_state, b.bump_state);
        assert_eq!(format!("{:?}", a.kn_motion), format!("{:?}", b.kn_motion));
        assert_eq!(format!("{:?}", a.asks), format!("{:?}", b.asks));
        assert_eq!(
            format!("{:?}", a.stage_dialogs),
            format!("{:?}", b.stage_dialogs)
        );
        assert_eq!(a.audio_waits, b.audio_waits);
        assert_eq!(
            format!("{:?}", a.audio_commands),
            format!("{:?}", b.audio_commands)
        );
        assert_eq!(
            format!("{:?}", a.speech_commands),
            format!("{:?}", b.speech_commands)
        );
        assert_eq!(a.oracle_events, b.oracle_events);
        assert_eq!(
            (
                a.clone_serial,
                a.clones,
                a.next_task_id,
                a.next_ask,
                a.next_audio_wait,
                a.current_scene,
                a.running_scene,
                a.video_above_pen
            ),
            (
                b.clone_serial,
                b.clones,
                b.next_task_id,
                b.next_ask,
                b.next_audio_wait,
                b.current_scene,
                b.running_scene,
                b.video_above_pen
            )
        );
    }

    fn clone_actor(&mut self, origin: usize, split: Option<(f64, f64)>) -> usize {
        let serial = self.candidate.clone_serial;
        self.candidate.clone_sprite(origin, split).unwrap();
        self.reference.disposal_old_clone(origin, split).unwrap();
        assert_eq!(self.candidate.clone_serial, serial + 1);
        let actor = *self
            .candidate
            .clone_index
            .slots(self.candidate.sprites[origin].origin)
            .last()
            .unwrap();
        assert_eq!(
            self.candidate.sprites[actor].id,
            self.reference.sprites[actor].id
        );
        actor
    }

    fn queue(&mut self, actors: &[usize]) {
        self.candidate.k4_pending_disposals = actors.to_vec();
        self.reference.k4_pending_disposals = actors.to_vec();
    }

    fn entry(&mut self) {
        self.candidate.dispose_requested_entities_at_entry();
        self.reference.disposal_old_phase();
        self.same("complete entry phase");
    }

    fn immediate(&mut self, actor: usize) {
        self.candidate.delete_clone(actor);
        self.reference.disposal_old_delete(actor);
        self.same("immediate deletion");
    }

    fn frame(&mut self) {
        // The deletion phases were independently compared before stepping.
        // Shared advance runs with empty pending queues; this is an emitted
        // output check, not a second independent scheduler implementation.
        assert!(self.candidate.k4_pending_disposals.is_empty());
        assert!(self.reference.k4_pending_disposals.is_empty());
        let a = self
            .candidate
            .advance(1.0 / 60.0, 100_000, Duration::from_secs(1))
            .unwrap();
        let b = self
            .reference
            .advance(1.0 / 60.0, 100_000, Duration::from_secs(1))
            .unwrap();
        let wire = |frame: &Frame| {
            let bytes = encode_frame(frame).unwrap();
            let n = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
            let mut metadata: Value = serde_json::from_slice(&bytes[4..4 + n]).unwrap();
            metadata.as_object_mut().unwrap().remove("execute_us");
            (metadata, bytes[4 + n..].to_vec())
        };
        assert_eq!(
            wire(&a),
            wire(&b),
            "all wire fields and pen bytes except measured execution time"
        );
        self.candidate.recycle_lines(a.lines);
        self.reference.recycle_lines(b.lines);
        self.same("after encoded frame");
    }
}

fn effects(engine: &mut Engine, actor: usize) {
    let script = engine
        .program
        .scripts
        .iter()
        .position(|s| s.actor == engine.sprites[actor].origin)
        .unwrap();
    let task = engine.spawn(script, actor).unwrap();
    let id = engine.tasks[task].id;
    engine.asks.push_back(AskRequest {
        id: engine.next_ask,
        sprite: engine.sprites[actor].id.clone(),
        question: "batch-owned ask".into(),
        choices: None,
        task: id,
    });
    engine.next_ask += 1;
    engine.stage_dialog(actor, usize::MAX, "dialog page ".repeat(120), task);
    let wait = engine.next_audio_wait;
    engine.next_audio_wait += 1;
    assert!(engine.audio.play(&Cell::Text("batch-audio".into()), wait));
    engine.audio_waits.push((id, wait));
    engine.tasks[task].pending += 1;
    engine.start_kn_glide(task, actor, 10.0, (1.0, 2.0), (3.0, 4.0));
    engine.bump_state.insert((0, actor), Some(actor));
    engine.sprites[actor].variables = [
        (0, Cell::Text("retained private scalar".into())),
        (
            1,
            Cell::List(Rc::new(RefCell::new(vec![Cell::Number(9.0)]))),
        ),
    ]
    .into_iter()
    .collect();
    engine.sprites[actor].fill_path = Some(vec![[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]]);
    engine.sprites[actor].dialog = Some(Dialog {
        text: "live bubble".into(),
        think: true,
    });
    engine.sprites[actor].text = Some(SpriteText {
        text: "live text".into(),
        size: 12.0,
        color: "#123456".into(),
    });
    assert!(
        engine.physics_property(actor, physics::Property::Friction) > 0.0,
        "fixture must register a nonempty physics body"
    );
}

fn panic_text(error: Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = error.downcast_ref::<String>() {
        text.clone()
    } else if let Some(text) = error.downcast_ref::<&str>() {
        (*text).into()
    } else {
        "non-text panic".into()
    }
}

#[test]
fn disposal_batch_zero_pen_exact_membership_mixed_origins_and_side_effects() {
    let mut pair = Pair::new();
    let a = pair.origins[0];
    let b = pair.origins[1];
    let unrelated_dead = pair.clone_actor(a, Some((1.0, 2.0)));
    let queued_dead = pair.clone_actor(b, Some((3.0, 4.0)));
    let one = pair.clone_actor(a, Some((5.0, 6.0)));
    let two = pair.clone_actor(b, Some((7.0, 8.0)));
    let sibling = pair.clone_actor(a, None);
    pair.immediate(unrelated_dead);
    pair.immediate(queued_dead);
    let offscene = pair.offscene;
    let stage = pair.candidate.program.scenes[pair.candidate.current_scene].stage;
    for engine in [&mut pair.candidate, &mut pair.reference] {
        // Both stale actors must remain: one is not queued and one returns dead.
        engine
            .order
            .extend([unrelated_dead, queued_dead, usize::MAX]);
        engine.order.push(one); // Exact retain also removes duplicate occurrences.
        effects(engine, one);
        effects(engine, two);
    }
    let saved = pair.candidate.scene_orders.clone();
    pair.queue(&[queued_dead, one, two, one, offscene, stage, a]);
    pair.entry();
    assert_eq!(pair.candidate.pen_layer, 0);
    assert!(pair.candidate.order.contains(&unrelated_dead));
    assert!(pair.candidate.order.contains(&queued_dead));
    assert!(pair.candidate.order.contains(&usize::MAX));
    assert!(!pair.candidate.order.contains(&one));
    assert!(!pair.candidate.order.contains(&two));
    assert!(pair.candidate.sprites[sibling].alive);
    assert!(
        pair.candidate.clone_layers[&a].contains(&sibling),
        "prototype delete preserves live linked siblings"
    );
    assert_eq!(
        pair.candidate.scene_orders, saved,
        "offscene saved order is not opportunistically cleaned"
    );
    assert!(pair.candidate.audio_waits.is_empty());
    assert!(pair.candidate.asks.is_empty());
    assert!(pair.candidate.stage_dialogs.is_empty());
    assert!(!pair.candidate.audio_commands.is_empty());
    assert_eq!(
        pair.candidate
            .legacy_physics_property(one, physics::Property::Friction),
        0.0
    );
    assert_eq!(
        pair.candidate
            .legacy_physics_property(two, physics::Property::Friction),
        0.0
    );
}

#[test]
fn disposal_batch_nonzero_pen_uses_old_sequential_positions_and_zero_immediate_path() {
    for pen in [0, 2] {
        let mut pair = Pair::new();
        let origin = pair.origins[0];
        let a = pair.clone_actor(origin, None);
        let b = pair.clone_actor(origin, None);
        let c = pair.clone_actor(origin, None);
        for engine in [&mut pair.candidate, &mut pair.reference] {
            engine.order = vec![a, b, c];
            engine.pen_layer = pen;
        }
        pair.queue(&[a, b]);
        pair.entry();
        assert_eq!(pair.candidate.order, vec![c]);
        assert_eq!(
            pair.candidate.pen_layer, 0,
            "[a,b,c], pen=2 must shrink twice under the fallback"
        );
        pair.immediate(c); // Ordinary zero-pen path skips only a pure position read.
        assert!(pair.candidate.order.is_empty());
    }
}

#[test]
fn disposal_batch_zero_records_single_record_and_dead_fallbacks_preserve_stale_order() {
    let mut pair = Pair::new();
    let origin = pair.origins[0];
    let dead = pair.clone_actor(origin, None);
    let live = pair.clone_actor(origin, None);
    pair.immediate(dead);
    for engine in [&mut pair.candidate, &mut pair.reference] {
        engine.order.push(dead);
    }
    pair.queue(&[]);
    pair.entry();
    pair.queue(&[dead]);
    pair.entry();
    pair.queue(&[dead, dead, dead]);
    pair.entry();
    assert!(pair.candidate.order.contains(&dead));
    pair.queue(&[dead, live, dead]);
    pair.entry();
    assert!(pair.candidate.order.contains(&dead));
    assert!(!pair.candidate.order.contains(&live));
}

#[test]
fn disposal_batch_unwind_before_order_point_flushes_only_completed_prefix() {
    let mut pair = Pair::new();
    let origin = pair.origins[0];
    let completed = pair.clone_actor(origin, Some((1.0, 2.0)));
    let unconsumed = pair.clone_actor(origin, Some((3.0, 4.0)));
    pair.queue(&[completed, usize::MAX, unconsumed]);
    let actual = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pair.candidate.dispose_requested_entities_at_entry()
    }));
    let expected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pair.reference.disposal_old_phase()
    }));
    assert_eq!(
        panic_text(actual.unwrap_err()),
        panic_text(expected.unwrap_err())
    );
    pair.same("invalid-index unwind after a completed prefix");
    assert!(!pair.candidate.order.contains(&completed));
    assert!(pair.candidate.sprites[unconsumed].alive);
    assert!(pair.candidate.order.contains(&unconsumed));
    assert!(
        pair.candidate.k4_pending_disposals.is_empty(),
        "old take discards the unconsumed tail on unwind"
    );
}

#[cfg(debug_assertions)]
#[test]
fn disposal_batch_waiter_underflow_before_order_point_does_not_record_live_actor() {
    let mut pair = Pair::new();
    let origin = pair.origins[0];
    let completed = pair.clone_actor(origin, Some((1.0, 2.0)));
    let early = pair.clone_actor(origin, Some((3.0, 4.0)));
    let later = pair.clone_actor(origin, Some((5.0, 6.0)));
    for engine in [&mut pair.candidate, &mut pair.reference] {
        let parent = engine.tasks[0].id;
        let task = engine.tasks.iter().position(|t| t.actor == early).unwrap();
        engine.tasks[0].pending = 0;
        engine.tasks[task].waiter = Some(parent);
    }
    pair.queue(&[completed, early, later]);
    let actual = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pair.candidate.dispose_requested_entities_at_entry()
    }));
    let expected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pair.reference.disposal_old_phase()
    }));
    assert_eq!(
        panic_text(actual.unwrap_err()),
        panic_text(expected.unwrap_err())
    );
    pair.same("waiter underflow before Sprite/order mutation");
    assert!(!pair.candidate.order.contains(&completed));
    assert!(pair.candidate.sprites[early].alive);
    assert!(pair.candidate.order.contains(&early));
    assert!(pair.candidate.sprites[later].alive);
}

#[cfg(debug_assertions)]
#[test]
fn disposal_batch_clone_counter_underflow_after_order_point_flushes_current_actor() {
    let mut pair = Pair::new();
    let origin = pair.origins[0];
    let current = pair.clone_actor(origin, Some((1.0, 2.0)));
    let later = pair.clone_actor(origin, Some((3.0, 4.0)));
    pair.candidate.clones = 0;
    pair.reference.clones = 0;
    pair.queue(&[current, later]);
    let actual = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pair.candidate.dispose_requested_entities_at_entry()
    }));
    let expected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pair.reference.disposal_old_phase()
    }));
    assert_eq!(
        panic_text(actual.unwrap_err()),
        panic_text(expected.unwrap_err())
    );
    pair.same("clone counter underflow after original retain point");
    assert!(!pair.candidate.sprites[current].alive);
    assert!(!pair.candidate.order.contains(&current));
    assert_eq!(pair.candidate.free_slots.last(), Some(&current));
    assert!(pair.candidate.sprites[later].alive);
    assert!(pair.candidate.order.contains(&later));
}

#[test]
fn disposal_batch_following_cap_slot_reuse_scene_layer_and_wire_match_old() {
    let mut pair = Pair::new();
    let a = pair.origins[0];
    let b = pair.origins[1];
    let one = pair.clone_actor(a, Some((1.0, 2.0)));
    let two = pair.clone_actor(b, Some((3.0, 4.0)));
    let survivor = pair.clone_actor(a, Some((5.0, 6.0)));
    pair.queue(&[one, two]);
    pair.entry();
    let reused = pair.clone_actor(b, None);
    assert_eq!(reused, two);
    for engine in [&mut pair.candidate, &mut pair.reference] {
        engine.layer_with_pen(survivor, false);
        engine.layer_with_pen(survivor, true);
        engine.move_layer(reused, LayerMove::Front);
        engine
            .lines
            .extend([1.0, 2.0, 3.0, 4.0, 2.0, 1.0, 0.0, 0.0, 1.0]);
    }
    pair.same("post-batch reuse/layer operations");
    pair.frame();
    // Each batch is below the existing per-frame guard; this fixture clears
    // creation counts explicitly rather than claiming a complete time oracle.
    while pair.candidate.clone_index.slots(a).len() < 512 {
        pair.candidate.clone_counts.clear();
        pair.reference.clone_counts.clear();
        let remaining = 512 - pair.candidate.clone_index.slots(a).len();
        for _ in 0..remaining.min(250) {
            pair.clone_actor(a, None);
        }
    }
    let victim = *pair
        .candidate
        .clone_index
        .slots(a)
        .iter()
        .min_by_key(|&&i| (pair.candidate.sprites[i].clone_index, i))
        .unwrap();
    let old_id = pair.candidate.sprites[victim].id.clone();
    pair.candidate.clone_counts.clear();
    pair.reference.clone_counts.clear();
    let eviction_reuse = pair.clone_actor(a, None);
    assert_eq!(eviction_reuse, victim);
    assert!(pair.candidate.removed.contains(&old_id));
    pair.same("immediate capacity eviction remains outside batch mode");
    let initial = pair.candidate.current_scene;
    let target = (initial + 1) % pair.candidate.program.scenes.len();
    for engine in [&mut pair.candidate, &mut pair.reference] {
        engine.switch_scene(target);
        engine.switch_scene(initial);
    }
    pair.same("scene return after completed batch and cap eviction");
    pair.frame();
}

impl Engine {
    fn disposal_old_switch_scene(&mut self, target: usize) {
        // zi reattaches the shared media container at scene child index 1.
        self.video_above_pen = false;
        let old = self.current_scene;
        let deferred =
            self.program.semantics == RuntimeSemantics::Kitten4 && self.next_transition.is_some();
        let outgoing = deferred.then(|| self.transition_scene(old));
        // Visual scene ownership changes immediately, independently of the
        // callback-driven running group (a1xw/Nt and RegisterEvent adapter).
        self.scene_activation = deferred.then(|| {
            k4_drawing::SceneActivation::new(
                target,
                &self.next_transition.as_ref().unwrap().kind,
                self.time,
            )
        });
        for i in 0..self.sprites.len() {
            if self.program.semantics != RuntimeSemantics::Kitten4
                && self.sprites[i].alive
                && self.sprites[i].clone_index > 0
                && self.sprites[i].scene == old
            {
                self.disposal_old_delete(i);
            }
        }
        // Pen output of this frame was for the old scene's surface.
        self.lines.clear();
        self.text_stamps.clear();
        self.pen_fills.clear();
        self.pen_fill_points = 0;
        self.image_stamps.clear();
        self.clear = false;
        self.scene_orders[old] = std::mem::take(&mut self.order);
        self.order = self.scene_orders[target].clone();
        self.current_scene = target;
        if self.program.semantics == RuntimeSemantics::Kitten4 {
            self.input_targets.clear();
            self.input_clicks.clear();
        }
        self.order_dirty = true;
        self.scene_changed = true;
        self.transition = self.next_transition.clone();
        if let Some(transition) = &mut self.transition {
            transition.outgoing = outgoing;
        }
        for i in 0..self.sprites.len() {
            if self.sprites[i].scene == target && self.sprites[i].alive {
                self.dirty[i] = true;
            }
        }
        if !deferred {
            self.activate_scene(target);
        }
    }
}

#[test]
fn disposal_batch_kn_entry_then_immediate_scene_exit_uses_frozen_delete() {
    let mut pair = Pair::with_semantics(RuntimeSemantics::KnCurrent);
    let origin = pair.origins[0];
    let first = pair.clone_actor(origin, None);
    let second = pair.clone_actor(first, None);
    let survivor = pair.clone_actor(origin, None);
    pair.queue(&[first, second]);
    pair.entry();
    assert!(pair.candidate.sprites[survivor].alive);
    let target = (pair.candidate.current_scene + 1) % pair.candidate.program.scenes.len();
    pair.candidate.switch_scene(target);
    pair.reference.disposal_old_switch_scene(target);
    pair.same("KN scene exit immediately deletes surviving clones after batch");
    assert!(!pair.candidate.sprites[survivor].alive);
    assert_eq!(pair.candidate.clones, 0);
    pair.frame();
}
