//! Differential cleanup tests against complete a3b0b389 frozen methods.
//! Only the reference method names and their internal delete calls are changed.
//! Reference advance is used only after pending disposals have been drained;
//! this suite independently compares disposal effects, not tick-entry timing.
use super::*;

impl Engine {
    fn cleanup_old_delete(&mut self, index: usize) {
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
        for chain in self.clone_layers.values_mut() {
            chain.retain(|&i| i != index);
        }
        self.order_dirty = true;
        // Original indices are stable program references, never reusable slots.
        if self.sprites[index].clone_index > 0 {
            self.free_slots.push(index);
            self.clones -= 1;
        }
    }

    fn cleanup_old_clone(&mut self, source: usize, split: Option<(f64, f64)>) -> Result<()> {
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
            self.cleanup_old_delete(oldest);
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

    fn cleanup_old_dispose(&mut self) {
        #[cfg(feature = "interp-profile")]
        let _profile = super::interp_profile::span("dispose_requested_entities", &());
        for actor in std::mem::take(&mut self.k4_pending_disposals) {
            self.cleanup_old_delete(actor);
        }
    }
    fn cleanup_old_switch_scene(&mut self, target: usize) {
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
                self.cleanup_old_delete(i);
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

struct Pair {
    candidate: Engine,
    reference: Engine,
    origins: Vec<usize>,
}

fn fixture(semantics: RuntimeSemantics) -> Engine {
    let mut document = crate::studio::document::Document::blank();
    let scene = document.value()["scenes"]["sortList"][0]
        .as_str()
        .unwrap()
        .to_owned();
    document.add_actor(&scene).unwrap();
    document.add_actor(&scene).unwrap();
    document.add_scene().unwrap();
    let mut program = Program::compile(document.value()).unwrap();
    program.semantics = semantics;
    program.linked_clone_layers = semantics == RuntimeSemantics::Kitten4;
    // Script construction follows trace_tests: one valid terminal PC suffices
    // for direct lifecycle operations and the final emitted-frame comparison.
    program.ops = vec![Op::Halt];
    program.sources = vec!["clone-cleanup-terminal".into()];
    let constant = program.constants.len();
    program.constants.push(Cell::Text("cleanup-poke".into()));
    let message = program.values.len();
    program.values.push(ValueExpr::Constant(constant));
    program.scripts.clear();
    for (actor, sprite) in program.sprites.iter().enumerate() {
        if !sprite.stage {
            program.scripts.push(Script {
                start: 0,
                hat: format!("cleanup-start-{actor}"),
                actor,
                event: ScriptEvent::Start,
            });
            program.scripts.push(Script {
                start: 0,
                hat: format!("cleanup-broadcast-{actor}"),
                actor,
                event: ScriptEvent::Broadcast(message, true),
            });
        }
    }
    program.actor_variable_names = vec!["scalar".into(), "list-a".into(), "list-b".into()];
    program.audio_resources = crate::audio::State::resources(&serde_json::json!({
        "audios":{"sortList":["cleanup-audio"],"audiosDict":{
            "cleanup-audio":{"name":"cleanup-audio","duration":100.0}
        }}
    }));
    let mut engine = Engine::new(program);
    engine.disable_jit();
    engine.use_virtual_clock();
    engine.set_random_seed(41);
    engine.start();
    seed_original_variables(&mut engine);
    engine.trace_blocks();
    engine
}

fn seed_original_variables(engine: &mut Engine) {
    for (index, sprite) in engine.sprites.iter_mut().enumerate() {
        if !sprite.stage {
            let list: List = Rc::new(RefCell::new(vec![
                Cell::Number(index as f64),
                Cell::Text("retained clone value".into()),
            ]));
            sprite.variables = [
                (0, Cell::Number(index as f64)),
                (1, Cell::List(list.clone())),
                (2, Cell::List(list)),
            ]
            .into_iter()
            .collect();
        }
    }
}

impl Pair {
    fn new() -> Self {
        Self::with_semantics(RuntimeSemantics::Kitten4)
    }

    fn with_semantics(semantics: RuntimeSemantics) -> Self {
        // Compile twice so reference and candidate share no mutable Cell heap.
        let candidate = fixture(semantics);
        let reference = fixture(semantics);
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
            a.debug_snapshot(),
            b.debug_snapshot(),
            "{phase}: public debug state"
        );
        assert_eq!(
            a.oracle_snapshot(0),
            b.oracle_snapshot(0),
            "{phase}: full live observation"
        );
        assert_eq!(
            a.jit_debug_snapshot(),
            b.jit_debug_snapshot(),
            "{phase}: cells/aliases/tasks"
        );
        assert_eq!(
            format!("{:?}", a.sprites),
            format!("{:?}", b.sprites),
            "{phase}: all slots, including dead storage"
        );
        for origin in 0..a.program.sprites.len() {
            assert_eq!(
                a.clone_index.slots(origin),
                b.clone_index.slots(origin),
                "{phase}: raw index order {origin}"
            );
        }
        assert_eq!(a.clone_layers, b.clone_layers, "{phase}: linked chains");
        assert_eq!(a.order, b.order, "{phase}: painter order");
        assert_eq!(a.scene_orders, b.scene_orders, "{phase}: saved scene order");
        assert_eq!(a.free_slots, b.free_slots, "{phase}: LIFO reusable slots");
        assert_eq!(a.removed, b.removed, "{phase}: deletion delta order");
        assert_eq!(a.dirty, b.dirty, "{phase}: dirty flags");
        assert_eq!(a.ready, b.ready, "{phase}: ready queue");
        assert_eq!(a.clone_counts, b.clone_counts, "{phase}: frame counts");
        assert_eq!(a.clone_orders, b.clone_orders, "{phase}: clone numbers");
        assert_eq!(
            a.k4_pending_disposals, b.k4_pending_disposals,
            "{phase}: queued disposal"
        );
        assert_eq!(a.bump_state, b.bump_state, "{phase}: bump ownership");
        assert_eq!(
            format!("{:?}", a.kn_motion),
            format!("{:?}", b.kn_motion),
            "{phase}: motion ownership"
        );
        assert_eq!(
            a.audio_waits, b.audio_waits,
            "{phase}: audio wait ownership"
        );
        assert_eq!(
            format!("{:?}", a.asks),
            format!("{:?}", b.asks),
            "{phase}: ask ownership"
        );
        assert_eq!(
            format!("{:?}", a.stage_dialogs),
            format!("{:?}", b.stage_dialogs),
            "{phase}: complete paginated dialog"
        );
        assert_eq!(
            format!("{:?}", a.audio_commands),
            format!("{:?}", b.audio_commands),
            "{phase}: audio cancellation commands"
        );
        assert_eq!(
            format!("{:?}", a.speech_commands),
            format!("{:?}", b.speech_commands),
            "{phase}: speech commands"
        );
        assert_eq!(a.oracle_events, b.oracle_events, "{phase}: ordered trace");
        assert_eq!(a.oracle_trace_truncated(), b.oracle_trace_truncated());
        assert_eq!(
            (
                a.pen_layer,
                a.video_above_pen,
                a.order_dirty,
                a.clones,
                a.clone_serial,
                a.next_task_id,
                a.next_ask,
                a.next_audio_wait,
                a.current_scene,
                a.running_scene
            ),
            (
                b.pen_layer,
                b.video_above_pen,
                b.order_dirty,
                b.clones,
                b.clone_serial,
                b.next_task_id,
                b.next_ask,
                b.next_audio_wait,
                b.current_scene,
                b.running_scene
            ),
            "{phase}: cleanup metadata"
        );
        for (left, right) in a.tasks.iter().zip(&b.tasks) {
            assert_eq!(format!("{:?}", left.anim), format!("{:?}", right.anim));
            assert_eq!(
                format!("{:?}", left.timeline),
                format!("{:?}", right.timeline)
            );
            assert_eq!(
                (
                    left.created,
                    left.script,
                    left.global_start,
                    left.kn_when,
                    left.bumped,
                    left.kn_wait.map(|(s, t)| (s.to_bits(), t.to_bits())),
                    left.anim.is_some(),
                    left.timeline.is_some()
                ),
                (
                    right.created,
                    right.script,
                    right.global_start,
                    right.kn_when,
                    right.bumped,
                    right.kn_wait.map(|(s, t)| (s.to_bits(), t.to_bits())),
                    right.anim.is_some(),
                    right.timeline.is_some()
                ),
                "{phase}: additional scheduler state"
            );
        }
        for (slot, (left, right)) in a.sprites.iter().zip(&b.sprites).enumerate() {
            if let (
                Some(Cell::List(a1)),
                Some(Cell::List(a2)),
                Some(Cell::List(b1)),
                Some(Cell::List(b2)),
            ) = (
                left.variables.get(&1),
                left.variables.get(&2),
                right.variables.get(&1),
                right.variables.get(&2),
            ) {
                // Existing per-variable deep_clone may split source aliases.
                // Preserve that topology while keeping both engines isolated.
                assert_eq!(
                    Rc::ptr_eq(a1, a2),
                    Rc::ptr_eq(b1, b2),
                    "{phase}: alias topology on slot {slot}"
                );
                assert!(
                    !Rc::ptr_eq(a1, b1),
                    "{phase}: engines must not share mutable list storage"
                );
            }
        }
        for engine in [a, b] {
            for (&origin, chain) in &engine.clone_layers {
                for &slot in chain {
                    assert!(engine.sprites[slot].alive);
                    assert_eq!(engine.sprites[slot].origin, origin);
                }
            }
        }
    }

    fn clone_actor(&mut self, source: usize, split: Option<(f64, f64)>) -> usize {
        let serial = self.candidate.clone_serial;
        self.candidate.clone_sprite(source, split).unwrap();
        self.reference.cleanup_old_clone(source, split).unwrap();
        assert_eq!(
            self.candidate.clone_serial,
            serial + 1,
            "fixture creation must succeed"
        );
        let id = format!(
            "{}#{}",
            self.candidate.sprites[self.candidate.sprites[source].origin].id,
            self.candidate.clone_serial
        );
        let slot = self
            .candidate
            .sprites
            .iter()
            .position(|s| s.alive && s.id == id)
            .unwrap();
        assert_eq!(self.reference.sprites[slot].id, id);
        slot
    }

    fn delete(&mut self, slot: usize) {
        self.candidate.delete_clone(slot);
        self.reference.cleanup_old_delete(slot);
        self.same("delete");
    }

    fn new_frame(&mut self) {
        self.candidate.clone_counts.clear();
        self.reference.clone_counts.clear();
    }

    fn request(&mut self, slot: usize) {
        self.candidate.request_entity_disposal(slot);
        self.reference.request_entity_disposal(slot);
        self.same("request, before entry disposal");
    }

    fn dispose(&mut self) {
        self.candidate.dispose_requested_entities();
        self.reference.cleanup_old_dispose();
        self.same("independent entry disposal phase");
    }

    fn frame(&mut self) {
        // Both entry phases already ran independently above. No remaining
        // candidate deletion can be reached through shared advance internals.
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
        let bytes_a = encode_frame(&a).unwrap();
        let bytes_b = encode_frame(&b).unwrap();
        let len_a = u32::from_le_bytes(bytes_a[..4].try_into().unwrap()) as usize;
        let len_b = u32::from_le_bytes(bytes_b[..4].try_into().unwrap()) as usize;
        let mut av: Value = serde_json::from_slice(&bytes_a[4..4 + len_a]).unwrap();
        let mut bv: Value = serde_json::from_slice(&bytes_b[4..4 + len_b]).unwrap();
        av.as_object_mut().unwrap().remove("execute_us");
        bv.as_object_mut().unwrap().remove("execute_us");
        assert_eq!(av, bv, "emitted frame, excluding measured execution time");
        assert_eq!(
            &bytes_a[4 + len_a..],
            &bytes_b[4 + len_b..],
            "wire pen tail"
        );
        assert_eq!(
            a.lines.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            b.lines.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "packed pen output"
        );
        self.candidate.recycle_lines(a.lines);
        self.reference.recycle_lines(b.lines);
        self.same("after emitted frame");
    }
}

fn attach_cleanup_effects(engine: &mut Engine, slot: usize) {
    let script = engine
        .program
        .scripts
        .iter()
        .position(|s| {
            s.actor == engine.sprites[slot].origin && matches!(s.event, ScriptEvent::Start)
        })
        .unwrap();
    let task = engine.spawn(script, slot).unwrap();
    let id = engine.tasks[task].id;
    engine.asks.push_back(AskRequest {
        id: engine.next_ask,
        sprite: engine.sprites[slot].id.clone(),
        question: "cleanup ownership".into(),
        choices: Some(vec!["yes".into()]),
        task: id,
    });
    engine.next_ask += 1;
    engine.stage_dialog(slot, usize::MAX, "page content ".repeat(200), task);
    let wait = engine.next_audio_wait;
    engine.next_audio_wait += 1;
    assert!(engine.audio.play(&Cell::Text("cleanup-audio".into()), wait));
    engine.audio_waits.push((id, wait));
    engine.tasks[task].pending += 1;
    engine.start_kn_glide(task, slot, 10.0, (1.0, 2.0), (3.0, 4.0));
    assert!(engine.kn_motion.iter().any(|motion| motion.actor == slot));
    engine.sprites[slot].fill_path = Some(vec![[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]]);
    engine.sprites[slot].text = Some(SpriteText {
        text: "retained text".into(),
        size: 12.0,
        color: "#123456".into(),
    });
    engine.sprites[slot].dialog = Some(Dialog {
        text: "retained bubble".into(),
        think: false,
    });
    engine.bump_state.insert((0, slot), Some(slot));
}

#[test]
fn origin_cleanup_preserves_other_chains_and_single_origin_scan_control() {
    let mut pair = Pair::new();
    let origins = pair.origins.clone();
    let mut by_origin = vec![vec![]; origins.len()];
    for _ in 0..6 {
        for (i, &origin) in origins.iter().enumerate() {
            by_origin[i].push(pair.clone_actor(origin, Some((i as f64, -0.0))));
        }
    }
    pair.same("interleaved origins");
    let all_visits: usize = pair.candidate.clone_layers.values().map(Vec::len).sum();
    let own_visits = pair.candidate.clone_layers[&origins[1]].len();
    assert!(all_visits > own_visits);
    for at in [0, 3, 5] {
        let untouched = pair.candidate.clone_layers[&origins[0]].clone();
        pair.delete(by_origin[1][at]);
        assert_eq!(pair.candidate.clone_layers[&origins[0]], untouched);
    }
    pair.frame();

    let mut single = Pair::new();
    let origin = single.origins[0];
    for _ in 0..16 {
        single.clone_actor(origin, None);
    }
    let old_visits: usize = single.candidate.clone_layers.values().map(Vec::len).sum();
    let candidate_visits = single.candidate.clone_layers[&origin].len();
    assert_eq!(
        old_visits, candidate_visits,
        "single-origin control has no predicate-scan reduction"
    );
    let slot = single.candidate.clone_layers[&origin][7];
    single.delete(slot);
    single.frame();
}

#[test]
fn origin_cleanup_slot_reuse_detachment_and_prototype_deletion() {
    let mut pair = Pair::new();
    let a = pair.origins[0];
    let b = pair.origins[1];
    let first = pair.clone_actor(a, Some((10.0, 20.0)));
    let middle = pair.clone_actor(a, Some((30.0, 40.0)));
    let last = pair.clone_actor(a, Some((50.0, 60.0)));
    pair.clone_actor(b, None);
    for e in [&mut pair.candidate, &mut pair.reference] {
        e.move_layer(middle, LayerMove::Relative(middle, true));
        assert!(
            e.clone_layers[&a].contains(&middle),
            "no-op layer move remains linked"
        );
        e.layer_with_pen(middle, false);
        assert!(!e.clone_layers[&a].contains(&middle));
        e.layer_with_pen(middle, true);
        e.move_layer(last, LayerMove::Front);
    }
    pair.same("pen crossing and layer detachment");
    attach_cleanup_effects(&mut pair.candidate, first);
    attach_cleanup_effects(&mut pair.reference, first);
    pair.same("owned task, retained contour, asks/dialog and live audio");
    pair.delete(first);
    assert!(pair.candidate.sprites[first].variables.is_empty());
    assert!(pair.candidate.sprites[first].fill_path.is_none());
    assert!(pair.candidate.sprites[first].text.is_none());
    assert!(pair.candidate.sprites[first].dialog.is_none());
    assert!(pair.candidate.asks.is_empty());
    assert!(pair.candidate.stage_dialogs.is_empty());
    assert!(pair.candidate.audio_waits.is_empty());
    assert!(
        pair.candidate
            .kn_motion
            .iter()
            .all(|motion| motion.actor != first)
    );
    assert!(!pair.candidate.audio_commands.is_empty());
    let reused = pair.clone_actor(b, None);
    assert_eq!(reused, first, "LIFO slot reused by a different origin");
    assert!(!pair.candidate.clone_layers[&a].contains(&reused));
    pair.delete(reused);
    let survivor = pair.clone_actor(a, None);
    let before = pair.candidate.clone_layers[&a].clone();
    pair.delete(a);
    assert_eq!(
        pair.candidate.clone_layers[&a], before,
        "deleting a prototype preserves live linked siblings"
    );
    assert!(!pair.candidate.free_slots.contains(&a));
    pair.delete(a); // Repeated deletion preserves the dead-slot early return.
    pair.delete(middle); // A detached live clone has no chain membership.
    pair.delete(last);
    pair.delete(survivor);
    pair.frame();
}

#[test]
fn origin_cleanup_cap_eviction_uses_frozen_creation_and_oldest_order() {
    let mut pair = Pair::new();
    let a = pair.origins[0];
    let b = pair.origins[1];
    for _ in 0..2 {
        pair.new_frame();
        for _ in 0..256 {
            pair.clone_actor(a, None);
            pair.clone_actor(b, None);
        }
        pair.same("fill independent 512 caps");
    }
    assert_eq!(pair.candidate.clone_index.slots(a).len(), 512);
    assert_eq!(pair.candidate.clone_index.slots(b).len(), 512);
    // Disturb swap_remove order and reuse its slot. Capacity eviction must use
    // min clone number, not the first member of the membership index.
    let hole = pair.candidate.clone_index.slots(a)[73];
    pair.delete(hole);
    pair.new_frame();
    pair.clone_actor(a, None);
    let oldest = *pair
        .candidate
        .clone_index
        .slots(a)
        .iter()
        .min_by_key(|&&i| (pair.candidate.sprites[i].clone_index, i))
        .unwrap();
    let victim_id = pair.candidate.sprites[oldest].id.clone();
    attach_cleanup_effects(&mut pair.candidate, oldest);
    attach_cleanup_effects(&mut pair.reference, oldest);
    let untouched = pair.candidate.clone_layers[&b].clone();
    pair.clone_actor(a, None); // Old clone_sprite calls old delete internally.
    pair.same("first eviction including task/audio/UI cleanup");
    assert!(pair.candidate.removed.contains(&victim_id));
    assert_eq!(pair.candidate.clone_layers[&b], untouched);
    for _ in 0..31 {
        pair.clone_actor(a, None);
        pair.clone_actor(b, None);
    }
    pair.same("repeated eviction with two origins");
    for origin in [a, b] {
        assert_eq!(pair.candidate.clone_index.slots(origin).len(), 512);
        assert_eq!(pair.candidate.clone_layers[&origin].len(), 512);
    }
    pair.frame();
}

#[test]
fn origin_cleanup_deferred_broadcast_waiters_and_restart() {
    let mut pair = Pair::new();
    let a = pair.origins[0];
    let b = pair.origins[1];
    let slot = pair.clone_actor(a, Some((11.0, 12.0)));
    pair.clone_actor(b, Some((21.0, 22.0)));
    attach_cleanup_effects(&mut pair.candidate, slot);
    attach_cleanup_effects(&mut pair.reference, slot);
    pair.request(slot);
    assert!(
        pair.candidate.sprites[slot].alive,
        "deferred actor survives until disposal entry"
    );
    assert!(
        !pair.candidate.sprites[slot].empty_code,
        "broadcast receiver is executable"
    );
    let before = pair.candidate.tasks.len();
    for e in [&mut pair.candidate, &mut pair.reference] {
        e.current_task = 0;
        e.broadcast(
            "cleanup-poke".into(),
            Cell::List(Rc::new(RefCell::new(vec![Cell::Number(9.0)]))),
            true,
        )
        .unwrap();
    }
    pair.same("same-frame broadcast after dispose request");
    assert!(
        pair.candidate.tasks[before..]
            .iter()
            .any(|t| t.actor == slot && !t.done && t.waiter.is_some()),
        "new receiver after request must be finished by actual deletion"
    );
    let parent_pending = pair.candidate.tasks[0].pending;
    pair.dispose();
    assert!(!pair.candidate.sprites[slot].alive);
    assert!(
        pair.candidate
            .tasks
            .iter()
            .filter(|t| t.actor == slot)
            .all(|t| t.done)
    );
    assert_eq!(pair.candidate.tasks[0].pending + 1, parent_pending);
    pair.frame();
    let pending = pair.clone_actor(b, Some((31.0, 32.0)));
    pair.request(pending);
    for e in [&mut pair.candidate, &mut pair.reference] {
        e.layer_with_pen(b, false); // Clear that prototype's linked chain.
        e.start();
        seed_original_variables(e);
    }
    pair.same("restart with pending disposal and detached chain");
    assert!(pair.candidate.clone_layers.is_empty());
    assert!(pair.candidate.k4_pending_disposals.is_empty());
    assert!(pair.candidate.free_slots.is_empty());
    assert_eq!(pair.candidate.clones, 0);
    let fresh = pair.clone_actor(a, None);
    pair.delete(fresh);
    pair.frame();
}

#[test]
fn origin_cleanup_kn_clone_of_clone_and_scene_exit() {
    let mut pair = Pair::with_semantics(RuntimeSemantics::KnCurrent);
    let a = pair.origins[0];
    let b = pair.origins[1];
    let child = pair.clone_actor(a, None);
    let grandchild = pair.clone_actor(child, None);
    pair.clone_actor(b, None);
    assert_eq!(pair.candidate.sprites[grandchild].origin, a);
    attach_cleanup_effects(&mut pair.candidate, grandchild);
    attach_cleanup_effects(&mut pair.reference, grandchild);
    pair.same("KN clone of clone");
    let target = (pair.candidate.current_scene + 1) % pair.candidate.program.scenes.len();
    assert_ne!(target, pair.candidate.current_scene);
    pair.candidate.switch_scene(target);
    pair.reference.cleanup_old_switch_scene(target);
    pair.same("independent old KN scene deletion loop");
    assert_eq!(pair.candidate.clones, 0);
    assert!(!pair.candidate.sprites[child].alive);
    assert!(!pair.candidate.sprites[grandchild].alive);
    pair.frame();
}

#[test]
fn origin_cleanup_k4_scene_return_preserves_linked_siblings() {
    let mut pair = Pair::new();
    let origin = pair.origins[0];
    pair.clone_actor(origin, Some((1.0, 2.0)));
    pair.clone_actor(origin, Some((3.0, 4.0)));
    let linked = pair.candidate.clone_layers[&origin].clone();
    let initial = pair.candidate.current_scene;
    let target = (initial + 1) % pair.candidate.program.scenes.len();
    pair.candidate.switch_scene(target);
    pair.reference.cleanup_old_switch_scene(target);
    pair.same("K4 off-scene linked clones persist");
    assert_eq!(pair.candidate.clone_layers[&origin], linked);
    assert!(
        linked
            .iter()
            .all(|&slot| pair.candidate.sprites[slot].alive)
    );
    pair.candidate.switch_scene(initial);
    pair.reference.cleanup_old_switch_scene(initial);
    pair.same("K4 return restores saved order and links");
    let fresh = pair.clone_actor(origin, None);
    assert_eq!(pair.candidate.clone_layers[&origin].last(), Some(&fresh));
    pair.same("K4 creation after scene return");
    pair.delete(linked[0]);
    pair.frame();
}
