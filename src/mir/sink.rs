//! 全局写下沉（安全子集 + 单脚本调用过程）：
//! 对单个非并发事件脚本 `S` 及其独占的非递归被调过程集合 `P(S)` 独享、
//! 且无其他脚本/非独占或递归过程/显示积木/`tell`/不可达积木引用的全局变量
//! （用户变量或已确认的前端普通全局变量），在 `S` 开头加载到影子脚本变量，
//! `S` 和 `P(S)` 内的读写改写为影子变量，并在 `S` 末尾、显式让出/等待、
//! `S` 或 `P(S)` 内的 `stop`、调用 `P(S)` 以外过程前、非 warp 循环体末尾与
//! `break`/`continue` 前、以及最外层 warp 循环结束处插回全局变量；调用 `P(S)`
//! 内部过程前不再写回。一个过程只从有界 warp 循环体进入时，其内部的 warp
//! 循环将脏值传回调用者，统一在外层循环出口写回。
//! 同步广播接收脚本还可在每次进入时缓存循环读取的标量，前提是只有正在等待
//! 它结束的发送脚本能写入该变量。这类影子永远不会写回。
//!
//! 影子变量使用 [`LOCAL_PREFIXES`] 前缀并确保后续 [`super::storage::promote_temporaries`]
//! 能够将其提升为脚本变量；无法提升或控制流不确定时保守跳过。
use super::cse::collect_used_names;
use super::effects::{
    is_control_stmt, is_safe_sync_expr, is_safe_sync_stmt, is_yield_or_flow_stmt, parse_var_field,
};
pub(super) use super::storage::{
    Body, ExclusiveProcs, LOCAL_PREFIXES, Workspace, body_of, call_target, collect,
    collect_tell_body_field, has_mirror_block, is_descriptor, is_non_concurrent_hat,
    promotable_variables, subtree, write_back,
};
use super::{Graph, Slot};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

fn is_access(kind: &str) -> bool {
    matches!(kind, "variables_get" | "variables_set" | "change_variables")
}

fn is_write(kind: &str) -> bool {
    matches!(kind, "variables_set" | "change_variables")
}

pub(super) fn is_user_variable(name: &str) -> bool {
    !name.is_empty()
        && !is_descriptor(name)
        && !name.starts_with("__")
        && !LOCAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

pub(super) fn is_frontend_global(name: &str) -> bool {
    if matches!(
        name,
        "__nekocObjectHeap" | "__nekoc_ready" | "__discard" | "__discardTimer"
    ) {
        return true;
    }
    for prefix in [
        "__objectTarget",
        "__tsfeatSequence",
        "__choiceValue",
        "__arrDestructure",
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
        }
    }
    if let Some(rest) = name.strip_prefix("__flow_") {
        let digits = rest
            .strip_suffix("_value")
            .or_else(|| rest.strip_suffix("_case"))
            .unwrap_or(rest);
        return !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    }
    name.starts_with("__nekocClass_")
        || name.starts_with("__nekocMap_")
        || name.starts_with("__tsfeatMethods")
        || name.starts_with("__nekoc_local_")
        || name.starts_with("__nekocBit_")
        || name.starts_with("__pd_")
        || name.starts_with("__pf_")
        || name.starts_with("__pc_")
}

pub(super) fn is_sinkable_var_name(name: &str) -> bool {
    !name.is_empty()
        && !is_descriptor(name)
        && !LOCAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
        && (!name.starts_with("__") || is_frontend_global(name))
}

pub(super) fn is_loop(kind: &str) -> bool {
    matches!(
        kind,
        "repeat_n_times"
            | "repeat_forever"
            | "repeat_forever_until"
            | "controls_while"
            | "traverse_number"
    )
}

fn is_break(kind: &str) -> bool {
    matches!(kind, "break" | "__break__" | "_break_statement")
}

fn is_continue(kind: &str) -> bool {
    kind == "_continue_statement"
}

fn is_allowed_statement_block(kind: &str) -> bool {
    matches!(
        kind,
        "controls_if"
            | "warp"
            | "repeat_n_times"
            | "repeat_forever"
            | "repeat_forever_until"
            | "controls_while"
            | "traverse_number"
            | "tell"
            | "sync_tell"
    )
}

fn is_terminating_stmt(graph: &Graph, id: &str) -> bool {
    let kind = graph.kind(id);
    if matches!(
        kind,
        "restart"
            | "dispose_clone"
            | "kitten4_dispose"
            | "_return_statement"
            | "procedures_2_return_value"
    ) {
        return true;
    }
    kind == "stop" && matches!(graph.field(id, "scope"), "0" | "" | "1" | "3")
}

fn is_async_or_call_leaf(kind: &str) -> bool {
    matches!(
        kind,
        super::EXTERNAL_ACCESS
            | "procedures_2_callreturn"
            | "nekoc_extension_reporter"
            | "nekoc_extension_boolean"
            | "get_voice_volume"
            | "microbit_accelerometer"
            | "microbit_compass_heading"
            | "microbit_light_level"
            | "microbit_magnetometer"
            | "microbit_rotation"
            | "microbit_sound_level"
            | "microbit_temperature"
            | "_object_set"
            | "_execute"
    )
}

fn expr_has_call_or_async(graph: &Graph, root: &str) -> bool {
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        if is_async_or_call_leaf(graph.kind(&id)) {
            return true;
        }
        for edge in graph.edges(&id) {
            if matches!(edge.slot(), Slot::Input(_)) {
                pending.push(edge.child.clone());
            }
        }
    }
    false
}

fn is_yield_or_call_stmt_kind(kind: &str) -> bool {
    kind == super::EXTERNAL_ACCESS
        || kind.starts_with("microbit_")
        || matches!(
            kind,
            "wait"
                | "wait_until"
                | "self_broadcast"
                | "self_broadcast_with_param"
                | "self_broadcast_and_wait"
                | "self_ask"
                | "ask_and_choose"
                | "self_dialog"
                | "self_dialog_wait"
                | "create_stage_dialog"
                | "self_glide_to"
                | "self_glide_coordinate"
                | "self_glide_coordinate_x"
                | "self_glide_coordinate_y"
                | "self_gradually_show_hide"
                | "self_stress_animation"
                | "self_appear_animation"
                | "play_audio_and_wait"
                | "play_word_audio_wait"
                | "play_words_audio_wait"
                | "tell"
                | "sync_tell"
                | "stop"
                | "restart"
                | "dispose_clone"
                | "kitten4_dispose"
                | "switch_to_screen"
                | "_return_statement"
                | "procedures_2_return_value"
                | "procedures_2_callnoreturn"
                | "translate"
                | "show_hide_ranking"
                | "update_ranking"
                | "global_animation"
                | "set_camera_alpha"
                | "set_webcam_alpha"
                | "open_hide_camera"
                | "open_close_webcam"
                | "voice_recognition"
                | "ai_chat_ask"
                | "new_conversation"
                | "set_system_preset"
                | "ai_text_actor"
                | "ai_text_photo"
                | "enable_face_detect_by_actor"
                | "enable_face_detect_by_photo"
                | "enable_object_detect_by_actor"
                | "enable_object_detect_by_photo"
                | "evaluate_actor_style"
                | "evaluate_camera"
                | "evaluate_photo"
                | "kids_move_right"
                | "kids_move_left"
                | "kids_move_up"
                | "kids_move_down"
                | "nekoc_extension_call"
                | "kitten4_play_video_until_end"
                | "kitten4_shake"
                | "kitten4_entity_visibility"
                | "wand_reset_position"
                | "set_robot_master_light_color"
                | "set_robot_master_light_color_duration"
                | "stop_robot_master_light"
                | "set_robot_master_motor_power_rotation"
                | "set_robot_master_motor_power_rotation_duration"
                | "change_robot_master_motor_power"
                | "stop_robot_master_motor"
                | "set_robot2_master_motor_power_rotation"
                | "set_robot2_master_motor_power_rotation_duration"
                | "change_robot2_master_motor_power"
                | "stop_robot2_master_motor"
                | "when"
        )
}

fn expr_has_external_call_or_async(graph: &Graph, root: &str, p_set: &BTreeSet<String>) -> bool {
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        let kind = graph.kind(&id);
        if kind == "procedures_2_callreturn" {
            if !call_target(graph, &id).is_some_and(|t| p_set.contains(t)) {
                return true;
            }
        } else if is_async_or_call_leaf(kind) {
            return true;
        }
        for edge in graph.edges(&id) {
            if matches!(edge.slot(), Slot::Input(_)) {
                pending.push(edge.child.clone());
            }
        }
    }
    false
}

fn is_flush_before_stmt(
    graph: &Graph,
    stmt: &str,
    p_set: &BTreeSet<String>,
    in_proc: bool,
) -> bool {
    let kind = graph.kind(stmt);
    let skip_kind_flush = (in_proc
        && matches!(kind, "_return_statement" | "procedures_2_return_value"))
        || (kind == "procedures_2_callnoreturn"
            && call_target(graph, stmt).is_some_and(|t| p_set.contains(t)));
    if !skip_kind_flush && is_yield_or_call_stmt_kind(kind) {
        return true;
    }
    graph.edges(stmt).iter().any(|e| {
        matches!(e.slot(), Slot::Input(_))
            && expr_has_external_call_or_async(graph, &e.child, p_set)
    })
}

fn collect_calls_in_expr(
    graph: &Graph,
    root: &str,
    p_set: &BTreeSet<String>,
    out: &mut Vec<String>,
) {
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        if matches!(
            graph.kind(&id),
            "procedures_2_callreturn" | "procedures_2_callnoreturn"
        ) && let Some(target) = call_target(graph, &id)
            && p_set.contains(target)
        {
            out.push(target.to_owned());
        }
        for edge in graph.edges(&id) {
            if matches!(edge.slot(), Slot::Input(_)) {
                pending.push(edge.child.clone());
            }
        }
    }
}

fn collect_stmt_p_calls(graph: &Graph, stmt: &str, p_set: &BTreeSet<String>) -> Vec<String> {
    let mut calls = Vec::new();
    for edge in graph.edges(stmt) {
        if matches!(edge.slot(), Slot::Input(_)) {
            collect_calls_in_expr(graph, &edge.child, p_set, &mut calls);
        }
    }
    if graph.kind(stmt) == "procedures_2_callnoreturn"
        && let Some(target) = call_target(graph, stmt)
        && p_set.contains(target)
    {
        calls.push(target.to_owned());
    }
    calls
}

#[derive(Default)]
struct LoopCalls {
    // Profitability needs *any* call in a loop. Moving the writeback to
    // the caller requires *every* path to be inside a counted warp loop.
    in_loop: BTreeSet<String>,
    outside_counted_warp: BTreeSet<String>,
}

impl LoopCalls {
    fn nested(&self, proc_id: &str) -> bool {
        self.in_loop.contains(proc_id) && !self.outside_counted_warp.contains(proc_id)
    }
}

#[derive(Clone, Copy, Default)]
struct CallContext {
    in_loop: bool,
    in_warp: bool,
    counted_warp: bool,
}

fn collect_loop_calls(
    graph: &Graph,
    first: Option<&str>,
    initial: CallContext,
    p_set: &BTreeSet<String>,
    calls: &mut LoopCalls,
) {
    let mut stack = vec![(first.map(str::to_owned), initial)];
    let mut visited = HashSet::new();
    while let Some((head, ctx)) = stack.pop() {
        let mut current = head;
        while let Some(stmt) = current {
            if !visited.insert(stmt.clone()) {
                break;
            }
            // Calls in a loop's bounds execute before entering its body.
            for target in collect_stmt_p_calls(graph, &stmt, p_set) {
                if ctx.in_loop {
                    calls.in_loop.insert(target.clone());
                }
                if !ctx.counted_warp {
                    calls.outside_counted_warp.insert(target);
                }
            }
            let kind = graph.kind(&stmt);
            if !matches!(kind, "tell" | "sync_tell") {
                let mut child = ctx;
                if kind == "warp" {
                    child.in_warp = true;
                } else if is_loop(kind) {
                    child.in_loop = true;
                    child.counted_warp =
                        ctx.in_warp && matches!(kind, "repeat_n_times" | "traverse_number");
                }
                for edge in graph.edges(&stmt) {
                    if matches!(edge.slot(), Slot::Statement(_)) {
                        stack.push((Some(edge.child.clone()), child));
                    }
                }
            }
            current = graph.next(&stmt).map(str::to_owned);
        }
    }
}

fn compute_loop_calls(
    workspaces: &[Workspace],
    script: &(usize, String),
    p_set: &BTreeSet<String>,
    exclusive: &ExclusiveProcs,
) -> LoopCalls {
    let mut calls = LoopCalls::default();
    if p_set.is_empty() {
        return calls;
    }
    let s_graph = &workspaces[script.0].graph;
    collect_loop_calls(
        s_graph,
        body_head(s_graph, &script.1).as_deref(),
        CallContext::default(),
        p_set,
        &mut calls,
    );
    // The exclusive call graph is acyclic. Process all callers before
    // deciding whether a callee can delegate its loop-exit writebacks.
    for proc_id in exclusive.topo_order(p_set) {
        let (p_ws, p_root) = &exclusive.valid_procs[&proc_id];
        let p_graph = &workspaces[*p_ws].graph;
        collect_loop_calls(
            p_graph,
            body_head(p_graph, p_root).as_deref(),
            CallContext {
                in_loop: calls.in_loop.contains(&proc_id),
                in_warp: false,
                counted_warp: calls.nested(&proc_id),
            },
            p_set,
            &mut calls,
        );
    }
    calls
}

fn loop_written_vars_in_graph(
    graph: &Graph,
    root: &str,
    initial_in_loop: bool,
    candidates: &BTreeSet<String>,
    written: &mut BTreeSet<String>,
) {
    let mut pending: Vec<(String, bool)> = vec![(root.to_owned(), initial_in_loop)];
    let mut visited = HashSet::new();
    while let Some((id, in_loop)) = pending.pop() {
        if !visited.insert((id.clone(), in_loop)) || graph.block(&id).is_none() {
            continue;
        }
        if matches!(graph.kind(&id), "tell" | "sync_tell") {
            for edge in graph.edges(&id) {
                if !matches!(edge.slot(), Slot::Statement(_)) {
                    pending.push((edge.child.clone(), in_loop));
                }
            }
            continue;
        }
        if in_loop && is_write(graph.kind(&id)) {
            let name = graph.field(&id, "variable");
            if candidates.contains(name) {
                written.insert(name.to_owned());
            }
        }
        let child_in_loop_stmt = in_loop || is_loop(graph.kind(&id));
        for edge in graph.edges(&id) {
            let next_in_loop = match edge.slot() {
                Slot::Statement(_) => child_in_loop_stmt,
                Slot::Next | Slot::Input(_) | Slot::Unknown => in_loop,
            };
            pending.push((edge.child.clone(), next_in_loop));
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub candidates_by_root: BTreeMap<(usize, String), Vec<String>>,
    pub candidate_count: usize,
    pub loop_written_count: usize,
}

struct AnalyzedWorkspaces {
    analysis: Analysis,
    listener_reads: BTreeSet<String>,
    exclusive: ExclusiveProcs,
    procs_by_script: BTreeMap<(usize, String), BTreeSet<String>>,
    loop_calls: BTreeMap<(usize, String), LoopCalls>,
}

fn message<'a>(g: &'a Graph, id: &str) -> Option<&'a str> {
    let input = g.input(id, "message")?;
    let name = g.field(input, "message");
    (g.kind(input) == "broadcast_input" && g.edges(input).is_empty() && !matches!(name, "" | "?"))
        .then_some(name)
}

// A single start script can run several rounds of broadcast-and-wait. Its
// receivers run in parallel with one another, but no receiver can overlap
// *itself*. Check every sender, including procedures and unreachable blocks.
// Clones do not participate in the player's wait count.
fn serial_broadcasts(workspaces: &[Workspace]) -> HashMap<&str, (usize, String)> {
    let mut owners = HashMap::new();
    let mut blocked = HashSet::new();
    for (idx, ws) in workspaces.iter().enumerate() {
        let g = &ws.graph;
        let mut pending = HashMap::new();
        for id in g.blocks.keys() {
            match g.kind(id) {
                "self_broadcast" | "self_broadcast_with_param" | "self_broadcast_and_wait" => {
                    let Some(name) = message(g, id) else {
                        return HashMap::new();
                    };
                    if !ws.procedure && g.kind(id) == "self_broadcast_and_wait" {
                        pending.insert(id.as_str(), name);
                    } else {
                        blocked.insert(name);
                    }
                }
                "tell" | "sync_tell" | "stop" | "restart" | "switch_to_screen" => {
                    return HashMap::new();
                }
                kind if kind.starts_with("nekoc_extension_") => return HashMap::new(),
                _ => {}
            }
        }
        if pending.is_empty() {
            continue;
        }
        for root in g.roots() {
            if !is_non_concurrent_hat(g.kind(&root)) {
                continue;
            }
            for id in subtree(g, &root) {
                if let Some(name) = pending.remove(id.as_str()) {
                    let sender = (idx, root.clone());
                    if owners.get(name).is_some_and(|prior| prior != &sender) {
                        blocked.insert(name);
                    }
                    owners.insert(name, sender);
                }
            }
        }
        blocked.extend(pending.into_values());
    }
    owners.retain(|name, _| !blocked.contains(name));
    owners
}

// A concurrent script with an opaque effect could change a shared input
// without naming it. Check all workspaces, including procedure bodies.
fn known_listener_effects(workspaces: &[Workspace], exclusive: &ExclusiveProcs) -> bool {
    workspaces.iter().all(|ws| {
        let g = &ws.graph;
        g.blocks.keys().all(|id| {
            // The assembler resolves an existing ID before a name. A field
            // such as "kn-var-x" can alias "x" across different workspaces.
            if g.field(id, "variable").starts_with("kn-var-") {
                return false;
            }
            match g.kind(id) {
                "variables_get" => g.edges(id).is_empty(),
                "variables_set" | "change_variables" => {
                    matches!(parse_var_field(g.field(id, "variable")), Ok(Some(_)))
                }
                "procedures_2_callreturn" | "procedures_2_callnoreturn" => {
                    call_target(g, id).is_some_and(|p| exclusive.valid_procs.contains_key(p))
                }
                "self_listen" | "self_listen_with_param" => message(g, id).is_some(),
                "on_keydown"
                | "sprite_on_tap"
                | "when"
                | "on_bump_actor"
                | "on_bump_actor_param"
                | "procedures_2_defnoreturn"
                | "procedures_2_defreturn" => true,
                kind => {
                    is_non_concurrent_hat(kind)
                        || is_control_stmt(kind)
                        || is_safe_sync_stmt(kind)
                        || is_safe_sync_expr(kind)
                        || is_yield_or_flow_stmt(kind)
                }
            }
        })
    })
}

// A variables_get can also carry a mutable list. Only admit writes whose
// result is known to be scalar, even if a list is assigned on just one path.
fn scalar_write(g: &Graph, id: &str) -> bool {
    g.kind(id) == "change_variables"
        || g.input(id, "value").is_some_and(|v| {
            matches!(
                g.kind(v),
                "math_number"
                    | "math_arithmetic"
                    | "math_modulo"
                    | "math_round"
                    | "math_function"
                    | "logic_boolean"
                    | "logic_compare"
                    | "text"
                    | "text_join"
                    | "traverse_number_value"
                    | "random_num"
                    | "timer"
            )
        })
}

fn analyze_workspaces(workspaces: &[Workspace], report: &Value) -> AnalyzedWorkspaces {
    let has_mirror = has_mirror_block(workspaces);
    let mut serial = None;
    let mut listener_senders = HashMap::new();
    let exclusive = ExclusiveProcs::build(workspaces);
    let mut procs_by_script: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();
    let mut proc_to_owner: HashMap<(usize, String), (usize, String)> = HashMap::new();

    for (ws_idx, ws) in workspaces.iter().enumerate() {
        if ws.procedure || (has_mirror && ws.sprite) {
            continue;
        }
        for root in ws.graph.roots() {
            if body_of(&ws.graph, &root).is_none() {
                continue;
            }
            if is_non_concurrent_hat(ws.graph.kind(&root)) {
                let script = (ws_idx, root);
                let mut p_set = exclusive.exclusive_procs_for(&script);
                p_set.retain(|p| {
                    let (p_ws, ref p_root) = exclusive.valid_procs[p];
                    let p_graph = &workspaces[p_ws].graph;
                    script_control_flow_safe(p_graph, body_head(p_graph, p_root).as_deref())
                });
                exclusive.prune_exclusive(&script, &mut p_set);
                for p in &p_set {
                    proc_to_owner.insert(exclusive.valid_procs[p].clone(), script.clone());
                }
                procs_by_script.insert(script, p_set);
            } else if !has_mirror
                && ws.graph.kind(&root) == "self_listen"
                && let Some(name) = message(&ws.graph, &root)
                && let Some(sender) = serial
                    .get_or_insert_with(|| serial_broadcasts(workspaces))
                    .get(name)
            {
                // Only the receiver's own globals can have writes sunk. Shared
                // reads require a separate proof below.
                // An exclusive comparison helper that only reads its arguments
                // cannot observe them. Flushing all dirty variables before such
                // a helper would reintroduce global writes on every iteration.
                let script = (ws_idx, root);
                listener_senders.insert(script.clone(), sender.clone());
                let mut helpers = exclusive.exclusive_procs_for(&script);
                helpers.retain(|p| {
                    let g = &workspaces[exclusive.valid_procs[p].0].graph;
                    g.blocks.keys().all(|id| {
                        let kind = g.kind(id);
                        (kind.starts_with("procedures_2_def")
                            || matches!(kind, "procedures_2_return_value" | "controls_if")
                            || super::effects::is_pure_expr_kind(kind))
                            && g.field(id, "variable").is_empty()
                            && g.field(id, "list").is_empty()
                    })
                });
                exclusive.prune_exclusive(&script, &mut helpers);
                procs_by_script.insert(script, helpers);
            }
        }
    }

    let mut owners: BTreeMap<String, BTreeSet<(usize, String)>> = BTreeMap::new();
    let mut pinned = BTreeSet::new();
    if !listener_senders.is_empty() && !known_listener_effects(workspaces, &exclusive) {
        listener_senders.clear();
    }
    let mut writers: HashMap<&str, Option<(usize, String)>> = HashMap::new();

    for (index, workspace) in workspaces.iter().enumerate() {
        let graph = &workspace.graph;
        let mut reachable = HashSet::new();
        for root in graph.roots() {
            collect_tell_body_field(graph, &root, "variable", &mut pinned);
            for id in subtree(graph, &root) {
                reachable.insert(id.clone());
                let Some(fields) = graph
                    .block(&id)
                    .and_then(|b| b.get("fields"))
                    .and_then(Value::as_object)
                else {
                    continue;
                };
                let Some(name) = fields.get("variable").and_then(Value::as_str) else {
                    continue;
                };
                if !is_access(graph.kind(&id))
                    || (!workspace.procedure && graph.kind(&root).starts_with("procedures_"))
                {
                    pinned.insert(name.to_owned());
                }
                if !listener_senders.is_empty() && is_write(graph.kind(&id)) {
                    // Do not map even an exclusive procedure back to its caller.
                    // A named global write must be in the sender's own script.
                    let writer = writers
                        .entry(name)
                        .or_insert_with(|| Some((index, root.clone())));
                    if !scalar_write(graph, &id)
                        || writer
                            .as_ref()
                            .is_some_and(|(i, r)| *i != index || r != &root)
                    {
                        *writer = None;
                    }
                }
                owners
                    .entry(name.to_owned())
                    .or_default()
                    .insert((index, root.clone()));
            }
        }
        for id in graph.ids() {
            if reachable.contains(&id) {
                continue;
            }
            if let Some(name) = graph
                .block(&id)
                .and_then(|b| b.get("fields"))
                .and_then(|f| f.get("variable"))
                .and_then(Value::as_str)
            {
                pinned.insert(name.to_owned());
            }
        }
    }

    let mut per_root: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();
    let mut listener_reads = BTreeSet::new();
    for (name, places) in &owners {
        if !is_sinkable_var_name(name) || pinned.contains(name) || places.is_empty() {
            continue;
        }
        // Only the exact sender is suspended for the full invocation. Other
        // receivers and even other start hats on that actor can run in parallel.
        if let Some(Some(writer)) = writers.get(name.as_str())
            && procs_by_script.contains_key(writer)
            && report
                .get("initialValues")
                .and_then(|values| values.get(name))
                .is_none_or(|v| v.is_number() || v.is_string() || v.is_boolean())
        {
            for place in places {
                if listener_senders.get(place) == Some(writer) {
                    per_root
                        .entry(place.clone())
                        .or_default()
                        .insert(name.clone());
                    listener_reads.insert(name.clone());
                }
            }
            if listener_reads.contains(name) {
                continue;
            }
        }
        let mut owner_script: Option<(usize, String)> = None;
        let mut ok = true;
        for place in places {
            let mapped = if !workspaces[place.0].procedure {
                procs_by_script.contains_key(place).then(|| place.clone())
            } else {
                proc_to_owner.get(place).cloned()
            };
            let Some(script) = mapped else {
                ok = false;
                break;
            };
            if let Some(ref existing) = owner_script {
                if existing != &script {
                    ok = false;
                    break;
                }
            } else {
                owner_script = Some(script);
            }
        }
        if ok && let Some(script) = owner_script {
            per_root.entry(script).or_default().insert(name.clone());
        }
    }

    let mut analysis = Analysis::default();
    let mut loop_calls = BTreeMap::new();
    for ((index, root), mut candidates) in per_root {
        let graph = &workspaces[index].graph;
        let root_var = graph.field(&root, "variable");
        if !root_var.is_empty() {
            candidates.remove(root_var);
        }
        if candidates.is_empty() {
            continue;
        }
        let script = (index, root.clone());
        let p_set = &procs_by_script[&script];
        let calls = compute_loop_calls(workspaces, &script, p_set, &exclusive);
        let mut loop_written = BTreeSet::new();
        loop_written_vars_in_graph(graph, &root, false, &candidates, &mut loop_written);
        for p in p_set {
            let (p_ws, ref p_root) = exclusive.valid_procs[p];
            loop_written_vars_in_graph(
                &workspaces[p_ws].graph,
                p_root,
                calls.in_loop.contains(p),
                &candidates,
                &mut loop_written,
            );
        }
        analysis.candidate_count += candidates.len();
        analysis.loop_written_count += loop_written.len();
        loop_calls.insert(script.clone(), calls);
        analysis
            .candidates_by_root
            .insert(script, candidates.into_iter().collect());
    }

    AnalyzedWorkspaces {
        analysis,
        listener_reads,
        exclusive,
        procs_by_script,
        loop_calls,
    }
}

/// 第一步分析：找出满足全部安全条件的候选全局变量，并统计候选变量数与循环体内写次数。
pub fn analyze(report: &Value) -> Analysis {
    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    analyze_workspaces(&workspaces, report).analysis
}

pub(super) fn body_head(graph: &Graph, root: &str) -> Option<String> {
    match body_of(graph, root)? {
        Body::Next => graph.next(root).map(str::to_owned),
        Body::Slot(slot) => graph.statement(root, &slot).map(str::to_owned),
    }
}

fn script_control_flow_safe(graph: &Graph, first: Option<&str>) -> bool {
    let mut stack: Vec<(Option<String>, usize)> = vec![(first.map(str::to_owned), 0)];
    let mut visited = HashSet::new();
    while let Some((head, loop_depth)) = stack.pop() {
        let mut current = head;
        let mut chain_guard = HashSet::new();
        while let Some(stmt) = current {
            if !chain_guard.insert(stmt.clone()) || !visited.insert(stmt.clone()) {
                return false;
            }
            let kind = graph.kind(&stmt);
            if matches!(
                kind,
                "repeat_forever_until" | "controls_while" | "wait_until"
            ) {
                let cond_name = if kind == "controls_while" {
                    "BOOL"
                } else {
                    "condition"
                };
                if graph
                    .input(&stmt, cond_name)
                    .is_some_and(|c| expr_has_call_or_async(graph, c))
                {
                    return false;
                }
            }
            if (is_break(kind) || is_continue(kind)) && loop_depth == 0 {
                return false;
            }
            let has_stmt_slot = graph
                .edges(&stmt)
                .iter()
                .any(|e| matches!(e.slot(), Slot::Statement(_)));
            if has_stmt_slot {
                if !is_allowed_statement_block(kind) {
                    return false;
                }
                if !matches!(kind, "tell" | "sync_tell") {
                    let next_depth = loop_depth + usize::from(is_loop(kind));
                    for edge in graph.edges(&stmt) {
                        if matches!(edge.slot(), Slot::Statement(_)) {
                            stack.push((Some(edge.child.clone()), next_depth));
                        }
                    }
                }
            }
            current = graph.next(&stmt).map(str::to_owned);
        }
    }
    true
}

#[derive(Default)]
struct AccessCounts {
    reads: usize,
    writes: usize,
    loop_read: bool,
    loop_written: bool,
}

fn count_accesses(
    graph: &Graph,
    first: Option<&str>,
    candidates: &[String],
    in_loop: bool,
    counts: &mut BTreeMap<String, AccessCounts>,
) {
    let candidate_set: HashSet<&str> = candidates.iter().map(String::as_str).collect();
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let kind = graph.kind(&stmt);
        // While/until conditions are evaluated on every iteration. Counted
        // loop bounds are evaluated once, outside their own loop body.
        let repeated = in_loop || matches!(kind, "controls_while" | "repeat_forever_until");
        let mut expr_pending: Vec<String> = graph
            .edges(&stmt)
            .iter()
            .filter(|e| matches!(e.slot(), Slot::Input(_)))
            .map(|e| e.child.clone())
            .collect();
        while let Some(expr_id) = expr_pending.pop() {
            if graph.kind(&expr_id) == "variables_get" {
                let name = graph.field(&expr_id, "variable");
                if candidate_set.contains(name) {
                    let entry = counts.entry(name.to_owned()).or_default();
                    entry.reads += 1;
                    entry.loop_read |= repeated;
                }
            }
            for edge in graph.edges(&expr_id) {
                if matches!(edge.slot(), Slot::Input(_)) {
                    expr_pending.push(edge.child.clone());
                }
            }
        }
        if is_write(kind) {
            let name = graph.field(&stmt, "variable");
            if candidate_set.contains(name) {
                let entry = counts.entry(name.to_owned()).or_default();
                entry.writes += 1;
                if in_loop {
                    entry.loop_written = true;
                }
                if kind == "change_variables" {
                    entry.reads += 1;
                }
            }
        }
        if !matches!(kind, "tell" | "sync_tell") {
            let child_in_loop = in_loop || is_loop(kind);
            for edge in graph.edges(&stmt) {
                if matches!(edge.slot(), Slot::Statement(_)) {
                    count_accesses(graph, Some(&edge.child), candidates, child_in_loop, counts);
                }
            }
        }
        current = graph.next(&stmt).map(str::to_owned);
    }
}

fn profitable(counts: &AccessCounts) -> bool {
    counts.writes > 0 && (counts.loop_written || counts.writes >= 2 || counts.reads >= 2)
}

fn rewrite_body_accesses(
    graph: &mut Graph,
    first: Option<&str>,
    var_to_shadow: &BTreeMap<String, String>,
) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let mut expr_pending: Vec<String> = graph
            .edges(&stmt)
            .iter()
            .filter(|e| matches!(e.slot(), Slot::Input(_)))
            .map(|e| e.child.clone())
            .collect();
        while let Some(expr_id) = expr_pending.pop() {
            if graph.kind(&expr_id) == "variables_get" {
                let name = graph.field(&expr_id, "variable").to_owned();
                if let Some(shadow) = var_to_shadow.get(&name)
                    && let Some(fields) = graph
                        .blocks
                        .get_mut(&expr_id)
                        .and_then(|b| b.get_mut("fields"))
                        .and_then(Value::as_object_mut)
                {
                    fields.insert("variable".into(), json!(shadow));
                }
            }
            for edge in graph.edges(&expr_id) {
                if matches!(edge.slot(), Slot::Input(_)) {
                    expr_pending.push(edge.child.clone());
                }
            }
        }
        if is_write(graph.kind(&stmt)) {
            let name = graph.field(&stmt, "variable").to_owned();
            if let Some(shadow) = var_to_shadow.get(&name)
                && let Some(fields) = graph
                    .blocks
                    .get_mut(&stmt)
                    .and_then(|b| b.get_mut("fields"))
                    .and_then(Value::as_object_mut)
            {
                fields.insert("variable".into(), json!(shadow));
            }
        }
        if !matches!(graph.kind(&stmt), "tell" | "sync_tell") {
            let slots: Vec<String> = graph
                .edges(&stmt)
                .iter()
                .filter(|e| matches!(e.slot(), Slot::Statement(_)))
                .map(|e| e.child.clone())
                .collect();
            for head in slots {
                rewrite_body_accesses(graph, Some(&head), var_to_shadow);
            }
        }
        current = graph.next(&stmt).map(str::to_owned);
    }
}

pub(super) fn build_copy_stmt_with_prefix(
    graph: &mut Graph,
    prefix: &str,
    target: &str,
    source: &str,
) -> String {
    let set_id = graph.fresh_id(&format!("{prefix}-set-"));
    let mut set_block = Map::new();
    set_block.insert("type".into(), json!("variables_set"));
    set_block.insert("fields".into(), json!({"variable": target}));
    set_block.insert("is_output".into(), json!(false));
    graph.add_block(&set_id, set_block);

    let get_id = graph.fresh_id(&format!("{prefix}-get-"));
    let mut get_block = Map::new();
    get_block.insert("type".into(), json!("variables_get"));
    get_block.insert("fields".into(), json!({"variable": source}));
    get_block.insert("is_output".into(), json!(true));
    graph.add_block(&get_id, get_block);

    graph.connect_input(&set_id, &get_id, "value");
    set_id
}

fn build_copy_stmt(graph: &mut Graph, target: &str, source: &str) -> String {
    build_copy_stmt_with_prefix(graph, "kn-sink", target, source)
}

#[derive(Clone, Copy)]
struct LoopCtx {
    in_warp: bool,
    in_warp_loop: bool,
    innermost_loop_is_warp: Option<bool>,
}

#[derive(Clone, Copy)]
struct ProcessEnv<'a> {
    vars: &'a [String],
    shadows: &'a [String],
    shadow_to_idx: &'a BTreeMap<String, usize>,
    p_set: &'a BTreeSet<String>,
    writes_on_return: &'a HashMap<String, Vec<bool>>,
    passthrough_on_return: &'a HashMap<String, bool>,
    in_proc: bool,
    emit: bool,
}

struct ProcessState<'a> {
    dirty: &'a mut Vec<bool>,
    passthrough: &'a mut bool,
    exit_dirty: &'a mut [bool],
    exit_passthrough: &'a mut bool,
    break_dirty: &'a mut [bool],
    break_passthrough: &'a mut bool,
    continue_dirty: &'a mut [bool],
    continue_passthrough: &'a mut bool,
    entry_dirty: &'a mut HashMap<String, Vec<bool>>,
}

fn flush_before(
    graph: &mut Graph,
    before: &str,
    vars: &[String],
    shadows: &[String],
    dirty: &mut [bool],
    emit: bool,
) {
    for i in 0..vars.len() {
        if dirty[i] {
            if emit {
                let flush = build_copy_stmt(graph, &vars[i], &shadows[i]);
                graph.insert_before(before, &flush);
            }
            dirty[i] = false;
        }
    }
}

fn flush_after(
    graph: &mut Graph,
    tail: &mut Option<String>,
    vars: &[String],
    shadows: &[String],
    dirty: &mut [bool],
    emit: bool,
) {
    let Some(mut anchor) = tail.clone() else {
        return;
    };
    for i in 0..vars.len() {
        if dirty[i] {
            if emit {
                let flush = build_copy_stmt(graph, &vars[i], &shadows[i]);
                graph.insert_after(&anchor, &flush);
                anchor = flush;
            }
            dirty[i] = false;
        }
    }
    *tail = Some(anchor);
}

fn process_chain(
    graph: &mut Graph,
    first: Option<&str>,
    env: &ProcessEnv<'_>,
    state: &mut ProcessState<'_>,
    ctx: LoopCtx,
) -> Option<String> {
    let mut current = first.map(str::to_owned);
    let mut tail: Option<String> = None;
    let mut guard = HashSet::new();

    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let next = graph.next(&stmt).map(str::to_owned);
        let kind = graph.kind(&stmt).to_owned();
        tail = Some(stmt.clone());

        if is_flush_before_stmt(graph, &stmt, env.p_set, env.in_proc)
            || (is_loop(&kind) && !ctx.in_warp)
            || ((is_break(&kind) || is_continue(&kind))
                && ctx.innermost_loop_is_warp == Some(false))
        {
            flush_before(graph, &stmt, env.vars, env.shadows, state.dirty, env.emit);
            *state.passthrough = false;
        }

        let stmt_calls = collect_stmt_p_calls(graph, &stmt, env.p_set);
        if !stmt_calls.is_empty() {
            let n = env.vars.len();
            let mut union_calls_dirty = vec![false; n];
            for callee in &stmt_calls {
                if let Some(wr) = env.writes_on_return.get(callee) {
                    for (u, &w) in union_calls_dirty.iter_mut().zip(wr.iter()) {
                        *u |= w;
                    }
                }
            }
            for callee in &stmt_calls {
                let entry = state
                    .entry_dirty
                    .entry(callee.clone())
                    .or_insert_with(|| vec![false; n]);
                for i in 0..n {
                    if state.dirty[i] || (stmt_calls.len() > 1 && union_calls_dirty[i]) {
                        entry[i] = true;
                    }
                }
            }
            // 单次无条件调用会先写回全部入参脏集合：若过程在所有返回路径都必定写回过，
            // 调用点在过程返回后只需保留过程自身返回时可能仍脏的集合。
            let clears_caller_dirty = stmt_calls.len() == 1
                && kind != "controls_if"
                && env
                    .passthrough_on_return
                    .get(&stmt_calls[0])
                    .is_some_and(|&pt| !pt);
            if clears_caller_dirty {
                *state.dirty = union_calls_dirty;
                *state.passthrough = false;
            } else {
                for (d, &u) in state.dirty.iter_mut().zip(union_calls_dirty.iter()) {
                    *d |= u;
                }
            }
        }

        if kind == "controls_if" {
            let branches: Vec<String> = graph
                .edges(&stmt)
                .iter()
                .filter_map(|e| match e.slot() {
                    Slot::Statement(_) => Some(e.child.clone()),
                    _ => None,
                })
                .collect();
            let has_else = graph
                .edges(&stmt)
                .iter()
                .any(|e| e.slot() == Slot::Statement("ELSE".into()));
            let mut branch_dirties = Vec::with_capacity(branches.len());
            let mut branch_pts = Vec::with_capacity(branches.len());
            for head in branches {
                let mut branch_dirty = state.dirty.clone();
                let mut branch_pt = *state.passthrough;
                let mut branch_state = ProcessState {
                    dirty: &mut branch_dirty,
                    passthrough: &mut branch_pt,
                    exit_dirty: state.exit_dirty,
                    exit_passthrough: state.exit_passthrough,
                    break_dirty: state.break_dirty,
                    break_passthrough: state.break_passthrough,
                    continue_dirty: state.continue_dirty,
                    continue_passthrough: state.continue_passthrough,
                    entry_dirty: state.entry_dirty,
                };
                process_chain(graph, Some(&head), env, &mut branch_state, ctx);
                branch_dirties.push(branch_dirty);
                branch_pts.push(branch_pt);
            }
            for (i, slot_dirty) in state.dirty.iter_mut().enumerate() {
                let any_branch = branch_dirties.iter().any(|b| b[i]);
                *slot_dirty = if has_else {
                    any_branch
                } else {
                    *slot_dirty || any_branch
                };
            }
            let any_branch_pt = branch_pts.iter().any(|&p| p);
            *state.passthrough = if has_else {
                any_branch_pt
            } else {
                *state.passthrough || any_branch_pt
            };
        } else if kind == "warp" {
            if let Some(do_head) = graph.statement(&stmt, "DO").map(str::to_owned) {
                process_chain(
                    graph,
                    Some(&do_head),
                    env,
                    state,
                    LoopCtx {
                        in_warp: true,
                        ..ctx
                    },
                );
            }
        } else if is_loop(&kind) {
            let n = env.vars.len();
            let do_head = graph.statement(&stmt, "DO").map(str::to_owned);
            if !ctx.in_warp {
                let mut body_dirty = vec![false; n];
                let mut body_pt = false;
                let mut body_break = vec![false; n];
                let mut body_break_pt = false;
                let mut body_continue = vec![false; n];
                let mut body_continue_pt = false;
                let mut body_tail = do_head.and_then(|h| {
                    let mut body_state = ProcessState {
                        dirty: &mut body_dirty,
                        passthrough: &mut body_pt,
                        exit_dirty: state.exit_dirty,
                        exit_passthrough: state.exit_passthrough,
                        break_dirty: &mut body_break,
                        break_passthrough: &mut body_break_pt,
                        continue_dirty: &mut body_continue,
                        continue_passthrough: &mut body_continue_pt,
                        entry_dirty: state.entry_dirty,
                    };
                    process_chain(
                        graph,
                        Some(&h),
                        env,
                        &mut body_state,
                        LoopCtx {
                            in_warp: false,
                            in_warp_loop: false,
                            innermost_loop_is_warp: Some(false),
                        },
                    )
                });
                flush_after(
                    graph,
                    &mut body_tail,
                    env.vars,
                    env.shadows,
                    &mut body_dirty,
                    env.emit,
                );
                state.dirty.fill(false);
                *state.passthrough = false;
            } else if let Some(ref h) = do_head {
                let mut loop_entry = state.dirty.clone();
                let mut loop_entry_pt = *state.passthrough;
                let mut iter_env = *env;
                iter_env.emit = false;
                let (final_entry, final_entry_pt) = loop {
                    let mut iter_dirty = loop_entry.clone();
                    let mut iter_pt = loop_entry_pt;
                    let mut dummy_exit = vec![false; n];
                    let mut dummy_exit_pt = false;
                    let mut iter_break = vec![false; n];
                    let mut iter_break_pt = false;
                    let mut iter_continue = vec![false; n];
                    let mut iter_continue_pt = false;
                    let mut dummy_entry_dirty = HashMap::new();
                    let mut body_state = ProcessState {
                        dirty: &mut iter_dirty,
                        passthrough: &mut iter_pt,
                        exit_dirty: &mut dummy_exit,
                        exit_passthrough: &mut dummy_exit_pt,
                        break_dirty: &mut iter_break,
                        break_passthrough: &mut iter_break_pt,
                        continue_dirty: &mut iter_continue,
                        continue_passthrough: &mut iter_continue_pt,
                        entry_dirty: &mut dummy_entry_dirty,
                    };
                    process_chain(
                        graph,
                        Some(h),
                        &iter_env,
                        &mut body_state,
                        LoopCtx {
                            in_warp: true,
                            in_warp_loop: true,
                            innermost_loop_is_warp: Some(true),
                        },
                    );
                    let mut next_entry = state.dirty.clone();
                    for i in 0..n {
                        next_entry[i] |= iter_dirty[i] || iter_continue[i];
                    }
                    let next_pt = *state.passthrough || iter_pt || iter_continue_pt;
                    if next_entry == loop_entry && next_pt == loop_entry_pt {
                        break (loop_entry, loop_entry_pt);
                    }
                    loop_entry = next_entry;
                    loop_entry_pt = next_pt;
                };

                let mut body_dirty = final_entry;
                let mut body_pt = final_entry_pt;
                let mut body_break = vec![false; n];
                let mut body_break_pt = false;
                let mut body_continue = vec![false; n];
                let mut body_continue_pt = false;
                let mut body_state = ProcessState {
                    dirty: &mut body_dirty,
                    passthrough: &mut body_pt,
                    exit_dirty: state.exit_dirty,
                    exit_passthrough: state.exit_passthrough,
                    break_dirty: &mut body_break,
                    break_passthrough: &mut body_break_pt,
                    continue_dirty: &mut body_continue,
                    continue_passthrough: &mut body_continue_pt,
                    entry_dirty: state.entry_dirty,
                };
                process_chain(
                    graph,
                    Some(h),
                    env,
                    &mut body_state,
                    LoopCtx {
                        in_warp: true,
                        in_warp_loop: true,
                        innermost_loop_is_warp: Some(true),
                    },
                );

                let mut exit_d = if kind == "repeat_forever" {
                    body_break
                } else {
                    let mut d = state.dirty.clone();
                    for i in 0..n {
                        // A continue on the final iteration can leave the
                        // loop without taking the normal fallthrough path.
                        d[i] |= body_dirty[i] || body_break[i] || body_continue[i];
                    }
                    d
                };
                let exit_pt = if kind == "repeat_forever" {
                    body_break_pt
                } else {
                    *state.passthrough || body_pt || body_break_pt || body_continue_pt
                };

                if !ctx.in_warp_loop {
                    flush_after(
                        graph,
                        &mut tail,
                        env.vars,
                        env.shadows,
                        &mut exit_d,
                        env.emit,
                    );
                    state.dirty.fill(false);
                    *state.passthrough = false;
                } else {
                    *state.dirty = exit_d;
                    *state.passthrough = exit_pt;
                }
            } else if !ctx.in_warp_loop {
                flush_after(
                    graph,
                    &mut tail,
                    env.vars,
                    env.shadows,
                    state.dirty,
                    env.emit,
                );
                *state.passthrough = false;
            }
        } else if is_write(&kind) {
            if let Some(&idx) = env.shadow_to_idx.get(graph.field(&stmt, "variable")) {
                state.dirty[idx] = true;
            }
        } else if is_break(&kind) {
            if ctx.innermost_loop_is_warp == Some(true) {
                for (b, &d) in state.break_dirty.iter_mut().zip(state.dirty.iter()) {
                    *b |= d;
                }
                *state.break_passthrough |= *state.passthrough;
            }
            state.dirty.fill(false);
            *state.passthrough = false;
            break;
        } else if is_continue(&kind) {
            if ctx.innermost_loop_is_warp == Some(true) {
                for (c, &d) in state.continue_dirty.iter_mut().zip(state.dirty.iter()) {
                    *c |= d;
                }
                *state.continue_passthrough |= *state.passthrough;
            }
            state.dirty.fill(false);
            *state.passthrough = false;
            break;
        } else if is_terminating_stmt(graph, &stmt) {
            if env.in_proc
                && matches!(
                    kind.as_str(),
                    "_return_statement" | "procedures_2_return_value"
                )
            {
                for (e, &d) in state.exit_dirty.iter_mut().zip(state.dirty.iter()) {
                    *e |= d;
                }
                *state.exit_passthrough |= *state.passthrough;
            }
            state.dirty.fill(false);
            *state.passthrough = false;
            break;
        }

        current = next;
    }

    tail
}

fn fresh_shadow_name(used_names: &mut HashSet<String>, next_id: &mut usize) -> String {
    loop {
        let candidate = format!("__nekoc_ts_sink_{}", *next_id);
        *next_id += 1;
        if used_names.insert(candidate.clone()) {
            return candidate;
        }
    }
}

/// 对整份报告跑全局写下沉与同步接收脚本只读缓存，返回成功创建的影子变量数。
pub fn sink_globals(report: &mut Value) -> usize {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    let analyzed = analyze_workspaces(&workspaces, report);
    if analyzed.analysis.candidates_by_root.is_empty() {
        return 0;
    }

    let mut used_names = collect_used_names(&initial, &workspaces);
    let mut next_id = 0;
    let mut sunk = 0;

    for (script, candidates) in analyzed.analysis.candidates_by_root {
        let (index, ref root) = script;
        let first = body_head(&workspaces[index].graph, root);
        if first.is_none() || !script_control_flow_safe(&workspaces[index].graph, first.as_deref())
        {
            continue;
        }
        let p_set = analyzed
            .procs_by_script
            .get(&script)
            .cloned()
            .unwrap_or_default();
        let calls = &analyzed.loop_calls[&script];

        let mut counts = BTreeMap::new();
        count_accesses(
            &workspaces[index].graph,
            first.as_deref(),
            &candidates,
            false,
            &mut counts,
        );
        for p in &p_set {
            let (p_ws, ref p_root) = analyzed.exclusive.valid_procs[p];
            let p_graph = &workspaces[p_ws].graph;
            count_accesses(
                p_graph,
                body_head(p_graph, p_root).as_deref(),
                &candidates,
                calls.in_loop.contains(p),
                &mut counts,
            );
        }

        let chosen: Vec<String> = candidates
            .into_iter()
            .filter(|name| {
                counts.get(name).is_some_and(|c| {
                    if analyzed.listener_reads.contains(name) {
                        c.writes == 0 && c.loop_read
                    } else {
                        profitable(c)
                    }
                })
            })
            .collect();
        if chosen.is_empty() {
            continue;
        }
        let Some(body) = body_of(&workspaces[index].graph, root) else {
            continue;
        };

        let mut trials: BTreeMap<usize, Graph> = BTreeMap::new();
        trials.insert(index, workspaces[index].graph.clone());
        for p in &p_set {
            let (p_ws, _) = analyzed.exclusive.valid_procs[p];
            trials
                .entry(p_ws)
                .or_insert_with(|| workspaces[p_ws].graph.clone());
        }

        let mut shadows = Vec::with_capacity(chosen.len());
        let mut var_to_shadow = BTreeMap::new();
        let mut shadow_to_idx = BTreeMap::new();
        for (i, var) in chosen.iter().enumerate() {
            let shadow = fresh_shadow_name(&mut used_names, &mut next_id);
            var_to_shadow.insert(var.clone(), shadow.clone());
            shadow_to_idx.insert(shadow.clone(), i);
            shadows.push(shadow);
        }

        rewrite_body_accesses(
            trials.get_mut(&index).unwrap(),
            first.as_deref(),
            &var_to_shadow,
        );
        for p in &p_set {
            let (p_ws, ref p_root) = analyzed.exclusive.valid_procs[p];
            let p_graph = trials.get_mut(&p_ws).unwrap();
            let p_first = body_head(p_graph, p_root);
            rewrite_body_accesses(p_graph, p_first.as_deref(), &var_to_shadow);
        }

        let n = chosen.len();
        let topo = analyzed.exclusive.topo_order(&p_set);

        // 1. 计算从过程返回时各影子是否可能仍为脏，以及过程是否在所有返回路径都写回过。
        let mut writes_on_return: HashMap<String, Vec<bool>> = HashMap::new();
        let mut passthrough_on_return: HashMap<String, bool> = HashMap::new();
        for p in topo.iter().rev() {
            let (p_ws, ref p_root) = analyzed.exclusive.valid_procs[p];
            let p_graph = &mut trials.get_mut(&p_ws).unwrap().clone();
            let p_first = body_head(p_graph, p_root);
            let mut dirty = vec![false; n];
            let mut passthrough = true;
            let mut exit_dirty = vec![false; n];
            let mut exit_passthrough = false;
            let mut break_dirty = vec![false; n];
            let mut break_passthrough = false;
            let mut continue_dirty = vec![false; n];
            let mut continue_passthrough = false;
            let mut unused_entry = HashMap::new();
            let env = ProcessEnv {
                vars: &chosen,
                shadows: &shadows,
                shadow_to_idx: &shadow_to_idx,
                p_set: &p_set,
                writes_on_return: &writes_on_return,
                passthrough_on_return: &passthrough_on_return,
                in_proc: true,
                emit: false,
            };
            let mut state = ProcessState {
                dirty: &mut dirty,
                passthrough: &mut passthrough,
                exit_dirty: &mut exit_dirty,
                exit_passthrough: &mut exit_passthrough,
                break_dirty: &mut break_dirty,
                break_passthrough: &mut break_passthrough,
                continue_dirty: &mut continue_dirty,
                continue_passthrough: &mut continue_passthrough,
                entry_dirty: &mut unused_entry,
            };
            process_chain(
                p_graph,
                p_first.as_deref(),
                &env,
                &mut state,
                LoopCtx {
                    in_warp: false,
                    in_warp_loop: calls.nested(p),
                    innermost_loop_is_warp: None,
                },
            );
            for (e, &d) in exit_dirty.iter_mut().zip(dirty.iter()) {
                *e |= d;
            }
            exit_passthrough |= passthrough;
            writes_on_return.insert(p.clone(), exit_dirty);
            passthrough_on_return.insert(p.clone(), exit_passthrough);
        }

        // 2. 自顶向下在 S 与 P(S) 中插入写回。
        let mut entry_dirty: HashMap<String, Vec<bool>> = HashMap::new();
        {
            let s_graph = trials.get_mut(&index).unwrap();
            let mut dirty = vec![false; n];
            let mut passthrough = false;
            let mut unused_exit = vec![false; n];
            let mut unused_exit_pt = false;
            let mut unused_break = vec![false; n];
            let mut unused_break_pt = false;
            let mut unused_continue = vec![false; n];
            let mut unused_continue_pt = false;
            let env = ProcessEnv {
                vars: &chosen,
                shadows: &shadows,
                shadow_to_idx: &shadow_to_idx,
                p_set: &p_set,
                writes_on_return: &writes_on_return,
                passthrough_on_return: &passthrough_on_return,
                in_proc: false,
                emit: true,
            };
            let mut state = ProcessState {
                dirty: &mut dirty,
                passthrough: &mut passthrough,
                exit_dirty: &mut unused_exit,
                exit_passthrough: &mut unused_exit_pt,
                break_dirty: &mut unused_break,
                break_passthrough: &mut unused_break_pt,
                continue_dirty: &mut unused_continue,
                continue_passthrough: &mut unused_continue_pt,
                entry_dirty: &mut entry_dirty,
            };
            let mut script_tail = process_chain(
                s_graph,
                first.as_deref(),
                &env,
                &mut state,
                LoopCtx {
                    in_warp: false,
                    in_warp_loop: false,
                    innermost_loop_is_warp: None,
                },
            );
            flush_after(
                s_graph,
                &mut script_tail,
                &chosen,
                &shadows,
                &mut dirty,
                true,
            );
        }

        for p in &topo {
            let (p_ws, ref p_root) = analyzed.exclusive.valid_procs[p];
            let p_graph = trials.get_mut(&p_ws).unwrap();
            let p_first = body_head(p_graph, p_root);
            let mut dirty = entry_dirty
                .get(p)
                .cloned()
                .unwrap_or_else(|| vec![false; n]);
            let mut passthrough = false;
            let mut unused_exit = vec![false; n];
            let mut unused_exit_pt = false;
            let mut unused_break = vec![false; n];
            let mut unused_break_pt = false;
            let mut unused_continue = vec![false; n];
            let mut unused_continue_pt = false;
            let env = ProcessEnv {
                vars: &chosen,
                shadows: &shadows,
                shadow_to_idx: &shadow_to_idx,
                p_set: &p_set,
                writes_on_return: &writes_on_return,
                passthrough_on_return: &passthrough_on_return,
                in_proc: true,
                emit: true,
            };
            let mut state = ProcessState {
                dirty: &mut dirty,
                passthrough: &mut passthrough,
                exit_dirty: &mut unused_exit,
                exit_passthrough: &mut unused_exit_pt,
                break_dirty: &mut unused_break,
                break_passthrough: &mut unused_break_pt,
                continue_dirty: &mut unused_continue,
                continue_passthrough: &mut unused_continue_pt,
                entry_dirty: &mut entry_dirty,
            };
            process_chain(
                p_graph,
                p_first.as_deref(),
                &env,
                &mut state,
                LoopCtx {
                    in_warp: false,
                    in_warp_loop: calls.nested(p),
                    innermost_loop_is_warp: None,
                },
            );
        }

        let s_graph = trials.get_mut(&index).unwrap();
        let mut after: Option<String> = None;
        for (var, shadow) in chosen.iter().zip(shadows.iter()) {
            let load = build_copy_stmt(s_graph, shadow, var);
            match (&after, &body) {
                (Some(prev), _) => s_graph.insert_after(prev, &load),
                (None, Body::Next) => s_graph.insert_after(root, &load),
                (None, Body::Slot(slot)) => s_graph.insert_first(root, slot, &load),
            }
            after = Some(load);
        }

        // 确认 storage::promote_temporaries 一定能把所有影子变量提升成脚本变量。
        let mut saved: BTreeMap<usize, Graph> = BTreeMap::new();
        for (ws_idx, trial) in trials {
            saved.insert(
                ws_idx,
                std::mem::replace(&mut workspaces[ws_idx].graph, trial),
            );
        }
        // A receiver's shadows have globally fresh names and never leave its
        // workspace. Avoid rescanning every other actor for each receiver.
        let scope = if workspaces[index].graph.kind(root) == "self_listen" {
            std::slice::from_ref(&workspaces[index])
        } else {
            &workspaces
        };
        let promotable = promotable_variables(&initial, scope);
        if shadows.iter().all(|s| promotable.contains(s)) {
            sunk += chosen.len();
        } else {
            for (ws_idx, old_graph) in saved {
                workspaces[ws_idx].graph = old_graph;
            }
        }
    }

    if sunk > 0 {
        write_back(report, &mut workspaces.iter_mut());
    }
    sunk
}
