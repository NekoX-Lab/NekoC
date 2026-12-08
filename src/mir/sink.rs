//! 全局写下沉（安全子集）：只对单个非并发事件脚本独享、且无过程/显示/其他脚本引用的
//! 用户全局变量，在脚本开头加载到影子脚本变量，脚本内改写为读写影子变量，并在脚本末尾、
//! 显式让出/等待、过程调用、非 warp 循环体末尾与 warp 循环结束处插回全局变量。
//!
//! 影子变量使用 [`LOCAL_PREFIXES`] 前缀并确保后续 [`super::storage::promote_temporaries`]
//! 能够将其提升为脚本变量；无法提升或控制流不确定时保守跳过。
use super::cse::collect_used_names;
use super::storage::{
    Body, LOCAL_PREFIXES, Workspace, body_of, collect, is_descriptor, promotable_variables,
    subtree, write_back,
};
use super::{Graph, Slot};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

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

pub(super) fn is_non_concurrent_hat(kind: &str) -> bool {
    kind == "on_running_group_activated"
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
        "procedures_2_callreturn"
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
    kind.starts_with("microbit_")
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

fn is_flush_before_stmt(graph: &Graph, stmt: &str) -> bool {
    let kind = graph.kind(stmt);
    if is_yield_or_call_stmt_kind(kind) {
        return true;
    }
    graph
        .edges(stmt)
        .iter()
        .any(|e| matches!(e.slot(), Slot::Input(_)) && expr_has_call_or_async(graph, &e.child))
}

pub(super) fn has_mirror_block(workspaces: &[Workspace]) -> bool {
    workspaces.iter().any(|w| {
        w.graph.ids().into_iter().any(|id| {
            matches!(
                w.graph.kind(&id),
                "mirror" | "start_as_clone" | "start_as_a_mirror"
            )
        })
    })
}

pub(super) fn collect_sprite_workspace_indices(
    value: &Value,
    in_sprites: bool,
    index: &mut usize,
    out: &mut HashSet<usize>,
) {
    match value {
        Value::Object(map) => {
            if map.get("workspaceData").and_then(Graph::lift).is_some() {
                if in_sprites {
                    out.insert(*index);
                }
                *index += 1;
            }
            for (key, child) in map {
                if key != "workspaceData" {
                    collect_sprite_workspace_indices(
                        child,
                        in_sprites || key == "sprites",
                        index,
                        out,
                    );
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_sprite_workspace_indices(item, in_sprites, index, out);
            }
        }
        _ => {}
    }
}

pub(super) fn collect_tell_body_field(
    graph: &Graph,
    root: &str,
    field: &str,
    pinned: &mut BTreeSet<String>,
) {
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        if matches!(graph.kind(&id), "tell" | "sync_tell") {
            for edge in graph.edges(&id) {
                if matches!(edge.slot(), Slot::Statement(_)) {
                    for inner in subtree(graph, &edge.child) {
                        if let Some(name) = graph
                            .block(&inner)
                            .and_then(|b| b.get("fields"))
                            .and_then(|f| f.get(field))
                            .and_then(Value::as_str)
                        {
                            pinned.insert(name.to_owned());
                        }
                    }
                }
            }
        }
        for edge in graph.edges(&id) {
            pending.push(edge.child.clone());
        }
    }
}

fn loop_written_vars(graph: &Graph, root: &str, candidates: &BTreeSet<String>) -> BTreeSet<String> {
    let mut written = BTreeSet::new();
    let mut pending: Vec<(String, bool)> = vec![(root.to_owned(), false)];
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
    written
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub candidates_by_root: BTreeMap<(usize, String), Vec<String>>,
    pub candidate_count: usize,
    pub loop_written_count: usize,
}

/// 第一步分析：找出满足全部安全条件的候选全局变量，并统计候选变量数与循环体内写次数。
pub fn analyze(report: &Value) -> Analysis {
    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    let has_mirror = has_mirror_block(&workspaces);
    let mut sprite_workspaces = HashSet::new();
    let mut idx = 0;
    collect_sprite_workspace_indices(report, false, &mut idx, &mut sprite_workspaces);

    let mut owners: BTreeMap<String, BTreeSet<(usize, String)>> = BTreeMap::new();
    let mut pinned = BTreeSet::new();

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
                if workspace.procedure
                    || !is_access(graph.kind(&id))
                    || graph.kind(&root).starts_with("procedures_")
                {
                    pinned.insert(name.to_owned());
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
    for (name, places) in &owners {
        if !is_user_variable(name) || pinned.contains(name) || places.len() != 1 {
            continue;
        }
        let place = places.iter().next().unwrap().clone();
        per_root.entry(place).or_default().insert(name.clone());
    }

    let mut analysis = Analysis::default();
    for ((index, root), mut candidates) in per_root {
        let graph = &workspaces[index].graph;
        if workspaces[index].procedure
            || body_of(graph, &root).is_none()
            || !is_non_concurrent_hat(graph.kind(&root))
            || (has_mirror && sprite_workspaces.contains(&index))
        {
            continue;
        }
        let root_var = graph.field(&root, "variable");
        if !root_var.is_empty() {
            candidates.remove(root_var);
        }
        if candidates.is_empty() {
            continue;
        }
        let loop_written = loop_written_vars(graph, &root, &candidates);
        analysis.candidate_count += candidates.len();
        analysis.loop_written_count += loop_written.len();
        analysis
            .candidates_by_root
            .insert((index, root), candidates.into_iter().collect());
    }

    analysis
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
                    counts.entry(name.to_owned()).or_default().reads += 1;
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

fn stmt_writes_by_index(
    graph: &Graph,
    stmt: &str,
    shadow_to_idx: &BTreeMap<String, usize>,
    out: &mut [bool],
) {
    let mut stack = vec![stmt.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = stack.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        if is_write(graph.kind(&id))
            && let Some(&idx) = shadow_to_idx.get(graph.field(&id, "variable"))
        {
            out[idx] = true;
        }
        if !matches!(graph.kind(&id), "tell" | "sync_tell") {
            for edge in graph.edges(&id) {
                if matches!(edge.slot(), Slot::Statement(_)) {
                    let mut cur = Some(edge.child.clone());
                    while let Some(s) = cur {
                        stack.push(s.clone());
                        cur = graph.next(&s).map(str::to_owned);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct LoopCtx {
    in_warp: bool,
    in_warp_loop: bool,
    innermost_loop_is_warp: Option<bool>,
}

fn flush_before(
    graph: &mut Graph,
    before: &str,
    vars: &[String],
    shadows: &[String],
    dirty: &mut [bool],
    indices: &[usize],
) {
    for &i in indices {
        if dirty[i] {
            let flush = build_copy_stmt(graph, &vars[i], &shadows[i]);
            graph.insert_before(before, &flush);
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
) {
    let Some(mut anchor) = tail.clone() else {
        return;
    };
    for i in 0..vars.len() {
        if dirty[i] {
            let flush = build_copy_stmt(graph, &vars[i], &shadows[i]);
            graph.insert_after(&anchor, &flush);
            anchor = flush;
            dirty[i] = false;
        }
    }
    *tail = Some(anchor);
}

fn process_chain(
    graph: &mut Graph,
    first: Option<&str>,
    vars: &[String],
    shadows: &[String],
    shadow_to_idx: &BTreeMap<String, usize>,
    dirty: &mut Vec<bool>,
    ctx: LoopCtx,
) -> Option<String> {
    let all_indices: Vec<usize> = (0..vars.len()).collect();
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

        if is_flush_before_stmt(graph, &stmt)
            || (is_loop(&kind) && !ctx.in_warp)
            || ((is_break(&kind) || is_continue(&kind))
                && ctx.innermost_loop_is_warp == Some(false))
        {
            flush_before(graph, &stmt, vars, shadows, dirty, &all_indices);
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
            for head in branches {
                let mut branch_dirty = dirty.clone();
                process_chain(
                    graph,
                    Some(&head),
                    vars,
                    shadows,
                    shadow_to_idx,
                    &mut branch_dirty,
                    ctx,
                );
                branch_dirties.push(branch_dirty);
            }
            for (i, slot_dirty) in dirty.iter_mut().enumerate() {
                let any_branch = branch_dirties.iter().any(|b| b[i]);
                *slot_dirty = if has_else {
                    any_branch
                } else {
                    *slot_dirty || any_branch
                };
            }
        } else if kind == "warp" {
            if let Some(do_head) = graph.statement(&stmt, "DO").map(str::to_owned) {
                process_chain(
                    graph,
                    Some(&do_head),
                    vars,
                    shadows,
                    shadow_to_idx,
                    dirty,
                    LoopCtx {
                        in_warp: true,
                        ..ctx
                    },
                );
            }
        } else if is_loop(&kind) {
            let mut body_writes = vec![false; vars.len()];
            stmt_writes_by_index(graph, &stmt, shadow_to_idx, &mut body_writes);
            let mut body_dirty: Vec<bool> = if ctx.in_warp {
                dirty
                    .iter()
                    .zip(body_writes.iter())
                    .map(|(&d, &w)| d || w)
                    .collect()
            } else {
                dirty.clone()
            };
            let mut body_tail = graph
                .statement(&stmt, "DO")
                .map(str::to_owned)
                .and_then(|h| {
                    process_chain(
                        graph,
                        Some(&h),
                        vars,
                        shadows,
                        shadow_to_idx,
                        &mut body_dirty,
                        LoopCtx {
                            in_warp: ctx.in_warp,
                            in_warp_loop: ctx.in_warp,
                            innermost_loop_is_warp: Some(ctx.in_warp),
                        },
                    )
                });
            if !ctx.in_warp {
                flush_after(graph, &mut body_tail, vars, shadows, &mut body_dirty);
                dirty.fill(false);
            } else if !ctx.in_warp_loop {
                let mut post_flush = body_dirty;
                flush_after(graph, &mut tail, vars, shadows, &mut post_flush);
                for (i, (&d, &w)) in dirty.clone().iter().zip(body_writes.iter()).enumerate() {
                    if d || w {
                        dirty[i] = false;
                    }
                }
            } else {
                for (i, d) in dirty.iter_mut().enumerate() {
                    *d = *d || body_dirty[i];
                }
            }
        } else if is_write(&kind) {
            if let Some(&idx) = shadow_to_idx.get(graph.field(&stmt, "variable")) {
                dirty[idx] = true;
            }
        } else if is_terminating_stmt(graph, &stmt) {
            dirty.fill(false);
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

/// 对整份报告跑全局写下沉，返回成功下沉的全局变量个数。
pub fn sink_globals(report: &mut Value) -> usize {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let analysis = analyze(report);
    if analysis.candidates_by_root.is_empty() {
        return 0;
    }

    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    let mut used_names = collect_used_names(&initial, &workspaces);
    let mut next_id = 0;
    let mut sunk = 0;

    for ((index, root), candidates) in analysis.candidates_by_root {
        let first = body_head(&workspaces[index].graph, &root);
        if first.is_none() || !script_control_flow_safe(&workspaces[index].graph, first.as_deref())
        {
            continue;
        }
        let mut counts = BTreeMap::new();
        count_accesses(
            &workspaces[index].graph,
            first.as_deref(),
            &candidates,
            false,
            &mut counts,
        );
        let chosen: Vec<String> = candidates
            .into_iter()
            .filter(|name| counts.get(name).is_some_and(profitable))
            .collect();
        if chosen.is_empty() {
            continue;
        }

        let Some(body) = body_of(&workspaces[index].graph, &root) else {
            continue;
        };

        let mut trial = workspaces[index].graph.clone();
        let mut shadows = Vec::with_capacity(chosen.len());
        let mut var_to_shadow = BTreeMap::new();
        let mut shadow_to_idx = BTreeMap::new();
        for (i, var) in chosen.iter().enumerate() {
            let shadow = fresh_shadow_name(&mut used_names, &mut next_id);
            var_to_shadow.insert(var.clone(), shadow.clone());
            shadow_to_idx.insert(shadow.clone(), i);
            shadows.push(shadow);
        }

        rewrite_body_accesses(&mut trial, first.as_deref(), &var_to_shadow);

        let mut dirty = vec![false; chosen.len()];
        let mut script_tail = process_chain(
            &mut trial,
            first.as_deref(),
            &chosen,
            &shadows,
            &shadow_to_idx,
            &mut dirty,
            LoopCtx {
                in_warp: false,
                in_warp_loop: false,
                innermost_loop_is_warp: None,
            },
        );
        flush_after(&mut trial, &mut script_tail, &chosen, &shadows, &mut dirty);

        let mut after: Option<String> = None;
        for (var, shadow) in chosen.iter().zip(shadows.iter()) {
            let load = build_copy_stmt(&mut trial, shadow, var);
            match (&after, &body) {
                (Some(prev), _) => trial.insert_after(prev, &load),
                (None, Body::Next) => trial.insert_after(&root, &load),
                (None, Body::Slot(slot)) => trial.insert_first(&root, slot, &load),
            }
            after = Some(load);
        }

        // 确认 storage::promote_temporaries 一定能把所有影子变量提升成脚本变量。
        let saved = std::mem::replace(&mut workspaces[index].graph, trial);
        let promotable = promotable_variables(&initial, &workspaces);
        if shadows.iter().all(|s| promotable.contains(s)) {
            sunk += chosen.len();
        } else {
            workspaces[index].graph = saved;
        }
    }

    if sunk > 0 {
        write_back(report, &mut workspaces.iter_mut());
    }
    sunk
}
