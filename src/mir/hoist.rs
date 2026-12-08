//! 循环不变读外提（LICM）与 warp 区域只读外提：
//!
//! 1. **全局变量读外提**：针对用户全局变量（非 `__` 库变量、非 `LOCAL_PREFIXES`）或
//!    确认由 TS 前端生成的普通全局（如 `__nekocObjectHeap`、`__flow_*`、`__objectTarget*`、
//!    `__nekocClass_*`、`__nekocMap_*` 等）。只要整份报告内所有写该变量的积木都在同一
//!    非并发事件脚本 `S`（`on_running_group_activated`，且有 `mirror` 克隆时不处理角色脚本）
//!    内、没有任何过程定义写它、且没有 `tell`/`show_hide_variables`/不可达/非读写引用，
//!    则允许在 `S` 中任意不含写该变量积木、不含写它的过程调用、且无未知/扩展积木的循环 `L`
//!    （嵌套循环取最外层满足条件的 `L`）前插入 `影子 = 全局`，并将 `L` 子树（`DO` 与条件）
//!    内的读改读影子变量（静态读次数在每轮路径 ≥ 1 或全子树 ≥ 2）。其他脚本或过程只读
//!    该变量不影响正确性。
//! 2. **列表长度外提**：`list_length(列表)` 同样在满足列表无别名逃逸（所有引用都是直接列表
//!    积木输入，不在 `tell`/`show_hide_list`/不可达/非静态引用中）、所有写列表积木都在 `S`
//!    内且不在 `L` 子树及被调过程中、`L` 内无动态列表写且出现循环内 `list_length` 读时，
//!    在 `L` 前插入 `影子 = list_length(列表)` 并改写 `L` 内的 `list_length`。
//! 3. **安全 `warp` 区域外提**：未命中外层循环的安全 `warp` 区域（不含异步/让出/未知积木
//!    或含让出的过程调用）仍可对其内部 ≥ 2 次静态读的候选变量或含内层循环的 `list_length`
//!    在 `warp` 开头外提。
//!
//! 影子变量使用 [`LOCAL_PREFIXES`] 前缀并确认可被 [`super::storage::promote_temporaries`]
//! 提升为脚本变量；无法提升或遇到不确定积木时保守跳过。
use super::cse::collect_used_names;
use super::sink::{
    body_head, collect_sprite_workspace_indices, collect_tell_body_field, has_mirror_block,
    is_loop, is_non_concurrent_hat, is_user_variable,
};
use super::storage::{
    LOCAL_PREFIXES, Workspace, body_of, collect, is_descriptor, promotable_variables, subtree,
    write_back,
};
use super::{Graph, Slot};
use crate::runtime::helpers::attr_value;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

fn is_control_stmt(kind: &str) -> bool {
    matches!(
        kind,
        "controls_if"
            | "warp"
            | "repeat_n_times"
            | "repeat_forever"
            | "repeat_forever_until"
            | "controls_while"
            | "traverse_number"
    )
}

fn is_safe_sync_stmt(kind: &str) -> bool {
    matches!(
        kind,
        "variables_set"
            | "change_variables"
            | "script_variables"
            | "list_append"
            | "list_insert_value"
            | "replace_list_item"
            | "delete_list_item"
            | "list_copy"
            | "show_hide_list"
            | "break"
            | "__break__"
            | "_break_statement"
            | "_continue_statement"
            | "_return_statement"
            | "procedures_2_return_value"
            | "self_go_forward"
            | "self_move_to"
            | "self_move_specify"
            | "self_move_specify_sprite"
            | "self_set_position_x"
            | "self_set_position_y"
            | "self_add_position_x"
            | "self_add_position_y"
            | "self_change_coordinate_x"
            | "self_change_coordinate_y"
            | "self_rotate"
            | "self_point_towards"
            | "self_face_to"
            | "self_face_to_sprite"
            | "self_bounce_off_edge"
            | "face_to_body_part"
            | "self_appear"
            | "set_scale"
            | "self_change_scale"
            | "set_width_height_scale"
            | "add_width_height_scale"
            | "self_set_effect"
            | "self_change_effect"
            | "clear_all_effects"
            | "kitten4_set_effect"
            | "self_flip"
            | "set_top_bottom_layer"
            | "self_change_layer"
            | "self_set_role_camp"
            | "self_set_rotation_type"
            | "clear_drawing"
            | "self_pen_down"
            | "self_pen_up"
            | "self_set_pen_size"
            | "self_change_pen_size"
            | "self_set_pen_color"
            | "self_set_pen_color_property"
            | "self_change_pen_color_property"
            | "pen_begin_path"
            | "pen_close_path"
            | "stamp"
            | "image_stamp"
            | "set_pen_layer"
            | "set_fill_style"
            | "self_prev_next_style"
            | "set_sprite_style"
            | "self_set_draggable"
            | "self_text_effect_color"
            | "self_text_effect_size"
            | "self_text_effect_text"
            | "set_timer_state"
            | "set_screen_transition"
            | "show_hide_timer"
            | "show_hide_variables"
            | "play_audio"
            | "stop_audio"
            | "set_volume_or_rate_2"
            | "change_volume_or_rate_2"
            | "close_self_dialog"
            | "console_log"
            | "kitten4_noop"
    )
}

fn is_yield_or_flow_stmt(kind: &str) -> bool {
    matches!(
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
            | "stop"
            | "restart"
            | "dispose_clone"
            | "kitten4_dispose"
            | "switch_to_screen"
            | "global_animation"
    )
}

fn is_safe_sync_expr(kind: &str) -> bool {
    matches!(
        kind,
        "math_number"
            | "math_arithmetic"
            | "math_modulo"
            | "math_round"
            | "math_function"
            | "math_trig"
            | "math_arc_trig"
            | "math_trig_rad"
            | "math_number_property"
            | "divisible_by"
            | "random_num"
            | "logic_compare"
            | "logic_operation"
            | "logic_negate"
            | "logic_boolean"
            | "logic_ternary"
            | "text"
            | "text_join"
            | "text_length"
            | "text_select"
            | "text_contain"
            | "text_split"
            | "convert_type"
            | "isNaN"
            | "isFinite"
            | "variables_get"
            | "script_variables_value"
            | "script_variables_param"
            | "traverse_number_value"
            | "traverse_number_param"
            | "procedures_2_parameter"
            | "procedures_2_stable_parameter"
            | "procedures_2_actor_param"
            | "pure_list_get"
            | "list_get"
            | "list_item"
            | "list_length"
            | "list_index_of"
            | "list_is_exist"
            | "temporary_list"
            | "broadcast_input"
            | "get_screens"
            | "self_listen_value"
            | "self_listen_param"
            | "on_bump_actor_value"
            | "received_broadcast"
            | "check_key"
            | "mouse_down"
            | "get_mouse_info"
            | "get_answer"
            | "get_choice_and_index"
            | "timer"
            | "get_time"
            | "get_stage_info"
            | "coordinate_of_sprite"
            | "distance_to"
            | "get_orientation"
            | "style_of_sprite"
            | "appearance_of_sprite"
            | "effect_of_sprite"
            | "bump_into"
            | "out_of_boundary"
            | "bump_into_color"
            | "bump_into_body_part"
            | "get_clone_num"
            | "get_current_clone_index"
            | "get_clone_index_property"
            | "get_appearance_of_part"
            | "get_tilt_angle_of_face"
            | "self_get_position_x"
            | "self_get_position_y"
            | "self_get_rotation"
    )
}

fn is_frontend_global(name: &str) -> bool {
    if matches!(name, "__nekocObjectHeap" | "__nekoc_ready" | "__discard") {
        return true;
    }
    for prefix in [
        "__flow_",
        "__objectTarget",
        "__tsfeatSequence",
        "__choiceValue",
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
        }
    }
    name.starts_with("__nekocClass_")
        || name.starts_with("__nekocMap_")
        || name.starts_with("__tsfeatMethods")
        || name.starts_with("__nekoc_local_")
        || name.starts_with("__nekocBit_")
}

fn is_hoistable_var_name(name: &str) -> bool {
    !name.is_empty()
        && !is_descriptor(name)
        && !LOCAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
        && (!name.starts_with("__") || is_frontend_global(name))
}

fn static_list_name<'a>(graph: &'a Graph, id: &str) -> Option<&'a str> {
    matches!(graph.kind(id), "pure_list_get" | "list_get")
        .then(|| graph.field(id, "list"))
        .filter(|name| !name.is_empty())
}

fn list_write_input(kind: &str) -> Option<&'static str> {
    match kind {
        "list_append" | "list_insert_value" | "replace_list_item" | "delete_list_item" => {
            Some("list")
        }
        "list_copy" => Some("target_list"),
        _ => None,
    }
}

fn is_direct_list_input(graph: &Graph, id: &str) -> bool {
    let Some((parent, edge_idx)) = graph.incoming(id) else {
        return false;
    };
    let Some(edge) = graph.edges(&parent).get(edge_idx) else {
        return false;
    };
    let pkind = graph.kind(&parent);
    match edge.slot() {
        Slot::Input(ref slot) if slot == "list" => matches!(
            pkind,
            "list_length"
                | "list_item"
                | "list_index_of"
                | "list_is_exist"
                | "list_append"
                | "list_insert_value"
                | "replace_list_item"
                | "delete_list_item"
                | "list_copy"
        ),
        Slot::Input(ref slot) if slot == "target_list" => pkind == "list_copy",
        _ => false,
    }
}

fn call_target<'a>(graph: &'a Graph, id: &str) -> Option<&'a str> {
    let block = graph.block(id)?;
    block
        .get("mutation")
        .and_then(Value::as_str)
        .and_then(|m| attr_value(m, "def_id"))
        .or_else(|| {
            block
                .get("fields")
                .and_then(|f| f.get("NAME"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty())
}

#[derive(Default)]
struct ProcSummary {
    written_vars: BTreeSet<String>,
    written_lists: BTreeSet<String>,
    dyn_list_write: bool,
    has_yield: bool,
    unsafe_effect: bool,
}

struct ProcAnalysis {
    summaries: HashMap<String, ProcSummary>,
}

impl ProcAnalysis {
    fn get(&self, target: &str) -> Option<&ProcSummary> {
        self.summaries.get(target)
    }
}

#[derive(Default)]
struct RawProcInfo {
    written_vars: BTreeSet<String>,
    written_lists: BTreeSet<String>,
    calls: BTreeSet<String>,
    dyn_list_write: bool,
    has_yield: bool,
    unsafe_effect: bool,
}

fn scan_proc_expr(
    graph: &Graph,
    expr_id: &str,
    visited: &mut HashSet<String>,
    out: &mut RawProcInfo,
) {
    if !visited.insert(expr_id.to_owned()) || graph.block(expr_id).is_none() {
        return;
    }
    let kind = graph.kind(expr_id);
    if matches!(
        kind,
        "procedures_2_callreturn" | "procedures_2_callnoreturn"
    ) {
        match call_target(graph, expr_id) {
            Some(target) => {
                out.calls.insert(target.to_owned());
            }
            None => out.unsafe_effect = true,
        }
    } else if !is_safe_sync_expr(kind) {
        out.unsafe_effect = true;
    }
    for edge in graph.edges(expr_id) {
        match edge.slot() {
            Slot::Input(_) => scan_proc_expr(graph, &edge.child, visited, out),
            _ => out.unsafe_effect = true,
        }
    }
}

fn scan_proc_chain(
    graph: &Graph,
    first: Option<&str>,
    stmt_guard: &mut HashSet<String>,
    expr_guard: &mut HashSet<String>,
    out: &mut RawProcInfo,
) {
    let mut current = first.map(str::to_owned);
    while let Some(stmt) = current {
        if !stmt_guard.insert(stmt.clone()) || graph.block(&stmt).is_none() {
            out.unsafe_effect = true;
            break;
        }
        let kind = graph.kind(&stmt);
        let has_stmt_slot = graph
            .edges(&stmt)
            .iter()
            .any(|e| matches!(e.slot(), Slot::Statement(_)));
        if kind == "procedures_2_callnoreturn" {
            match call_target(graph, &stmt) {
                Some(target) => {
                    out.calls.insert(target.to_owned());
                }
                None => out.unsafe_effect = true,
            }
            if has_stmt_slot {
                out.unsafe_effect = true;
            }
        } else if has_stmt_slot {
            if !is_control_stmt(kind) {
                out.unsafe_effect = true;
            }
        } else if is_yield_or_flow_stmt(kind) {
            out.has_yield = true;
        } else if !is_control_stmt(kind) && !is_safe_sync_stmt(kind) {
            out.unsafe_effect = true;
        }

        if matches!(kind, "variables_set" | "change_variables") {
            let name = graph.field(&stmt, "variable");
            if !name.is_empty() && !is_descriptor(name) {
                out.written_vars.insert(name.to_owned());
            }
        }
        if let Some(input_name) = list_write_input(kind) {
            match graph
                .input(&stmt, input_name)
                .and_then(|id| static_list_name(graph, id))
            {
                Some(name) => {
                    out.written_lists.insert(name.to_owned());
                }
                None => out.dyn_list_write = true,
            }
        }

        for edge in graph.edges(&stmt) {
            match edge.slot() {
                Slot::Input(_) => scan_proc_expr(graph, &edge.child, expr_guard, out),
                Slot::Statement(_) => {
                    if !matches!(kind, "tell" | "sync_tell") {
                        scan_proc_chain(graph, Some(&edge.child), stmt_guard, expr_guard, out);
                    }
                }
                Slot::Next => {}
                Slot::Unknown => out.unsafe_effect = true,
            }
        }

        current = graph.next(&stmt).map(str::to_owned);
    }
}

fn analyze_procedures(report: &Value) -> ProcAnalysis {
    let mut raw: HashMap<String, RawProcInfo> = HashMap::new();
    let Some(procs) = report.get("procedures").and_then(Value::as_array) else {
        return ProcAnalysis {
            summaries: HashMap::new(),
        };
    };

    for proc_val in procs {
        let Some(ws) = proc_val.get("workspaceData") else {
            continue;
        };
        let Some(graph) = Graph::lift(ws) else {
            continue;
        };
        let proc_id = proc_val
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                graph.roots().into_iter().find_map(|r| {
                    graph
                        .kind(&r)
                        .starts_with("procedures_2_def")
                        .then(|| graph.field(&r, "NAME").to_owned())
                        .filter(|s| !s.is_empty())
                })
            });
        let Some(proc_id) = proc_id else {
            continue;
        };
        let mut info = RawProcInfo::default();
        let mut stmt_guard = HashSet::new();
        let mut expr_guard = HashSet::new();
        for root in graph.roots() {
            if graph.kind(&root).starts_with("procedures_2_def") {
                for edge in graph.edges(&root) {
                    if matches!(edge.slot(), Slot::Statement(_)) {
                        scan_proc_chain(
                            &graph,
                            Some(&edge.child),
                            &mut stmt_guard,
                            &mut expr_guard,
                            &mut info,
                        );
                    }
                }
                if let Some(next) = graph.next(&root) {
                    scan_proc_chain(
                        &graph,
                        Some(next),
                        &mut stmt_guard,
                        &mut expr_guard,
                        &mut info,
                    );
                }
            } else {
                scan_proc_chain(
                    &graph,
                    Some(&root),
                    &mut stmt_guard,
                    &mut expr_guard,
                    &mut info,
                );
            }
        }
        raw.insert(proc_id, info);
    }

    let mut summaries = HashMap::new();
    for id in raw.keys() {
        let mut summary = ProcSummary::default();
        let mut visited = HashSet::new();
        let mut stack = vec![id.clone()];
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            let Some(info) = raw.get(&cur) else {
                summary.unsafe_effect = true;
                continue;
            };
            summary
                .written_vars
                .extend(info.written_vars.iter().cloned());
            summary
                .written_lists
                .extend(info.written_lists.iter().cloned());
            summary.dyn_list_write |= info.dyn_list_write;
            summary.has_yield |= info.has_yield;
            summary.unsafe_effect |= info.unsafe_effect;
            for callee in &info.calls {
                stack.push(callee.clone());
            }
        }
        summaries.insert(id.clone(), summary);
    }

    ProcAnalysis { summaries }
}

struct CandidatesByRoot {
    vars_by_root: BTreeMap<(usize, String), Vec<String>>,
    lists_by_root: BTreeMap<(usize, String), Vec<String>>,
}

fn analyze_candidates(report: &Value, workspaces: &[Workspace]) -> CandidatesByRoot {
    let has_mirror = has_mirror_block(workspaces);
    let mut sprite_workspaces = HashSet::new();
    let mut idx = 0;
    collect_sprite_workspace_indices(report, false, &mut idx, &mut sprite_workspaces);

    let mut valid_roots: BTreeSet<(usize, String)> = BTreeSet::new();
    for (index, workspace) in workspaces.iter().enumerate() {
        if workspace.procedure || (has_mirror && sprite_workspaces.contains(&index)) {
            continue;
        }
        let graph = &workspace.graph;
        for root in graph.roots() {
            if body_of(graph, &root).is_some() && is_non_concurrent_hat(graph.kind(&root)) {
                valid_roots.insert((index, root));
            }
        }
    }

    let mut pinned_vars = BTreeSet::new();
    let mut var_writers: BTreeMap<String, BTreeSet<(usize, String)>> = BTreeMap::new();
    let mut all_vars = BTreeSet::new();

    let mut pinned_lists = BTreeSet::new();
    let mut list_writers: BTreeMap<String, BTreeSet<(usize, String)>> = BTreeMap::new();
    let mut all_lists = BTreeSet::new();

    for (index, workspace) in workspaces.iter().enumerate() {
        let graph = &workspace.graph;
        let mut reachable = HashSet::new();
        for root in graph.roots() {
            let is_proc = workspace.procedure || graph.kind(&root).starts_with("procedures_");
            collect_tell_body_field(graph, &root, "variable", &mut pinned_vars);
            collect_tell_body_field(graph, &root, "list", &mut pinned_lists);
            for id in subtree(graph, &root) {
                reachable.insert(id.clone());
                let kind = graph.kind(&id);

                if let Some(name) = graph
                    .block(&id)
                    .and_then(|b| b.get("fields"))
                    .and_then(|f| f.get("variable"))
                    .and_then(Value::as_str)
                {
                    all_vars.insert(name.to_owned());
                    if is_proc {
                        if kind != "variables_get" {
                            pinned_vars.insert(name.to_owned());
                        }
                    } else if matches!(kind, "variables_set" | "change_variables") {
                        var_writers
                            .entry(name.to_owned())
                            .or_default()
                            .insert((index, root.clone()));
                    } else if kind != "variables_get" {
                        pinned_vars.insert(name.to_owned());
                    }
                }

                if let Some(name) = graph
                    .block(&id)
                    .and_then(|b| b.get("fields"))
                    .and_then(|f| f.get("list"))
                    .and_then(Value::as_str)
                {
                    all_lists.insert(name.to_owned());
                    if !matches!(kind, "pure_list_get" | "list_get")
                        || !is_direct_list_input(graph, &id)
                    {
                        pinned_lists.insert(name.to_owned());
                    }
                }

                if let Some(input_name) = list_write_input(kind)
                    && let Some(name) = graph
                        .input(&id, input_name)
                        .and_then(|lid| static_list_name(graph, lid))
                {
                    all_lists.insert(name.to_owned());
                    if is_proc {
                        pinned_lists.insert(name.to_owned());
                    } else {
                        list_writers
                            .entry(name.to_owned())
                            .or_default()
                            .insert((index, root.clone()));
                    }
                }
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
                pinned_vars.insert(name.to_owned());
            }
            if let Some(name) = graph
                .block(&id)
                .and_then(|b| b.get("fields"))
                .and_then(|f| f.get("list"))
                .and_then(Value::as_str)
            {
                pinned_lists.insert(name.to_owned());
            }
        }
    }

    let mut vars_by_root: BTreeMap<(usize, String), Vec<String>> = BTreeMap::new();
    for var in &all_vars {
        if !is_hoistable_var_name(var) || pinned_vars.contains(var) {
            continue;
        }
        match var_writers.get(var) {
            Some(writers) if writers.len() == 1 => {
                let writer = writers.iter().next().unwrap();
                if valid_roots.contains(writer) {
                    let root_var = workspaces[writer.0].graph.field(&writer.1, "variable");
                    if root_var != var {
                        vars_by_root
                            .entry(writer.clone())
                            .or_default()
                            .push(var.clone());
                    }
                }
            }
            Some(_) => {}
            None => {
                for root in &valid_roots {
                    let root_var = workspaces[root.0].graph.field(&root.1, "variable");
                    if root_var != var {
                        vars_by_root
                            .entry(root.clone())
                            .or_default()
                            .push(var.clone());
                    }
                }
            }
        }
    }

    let mut lists_by_root: BTreeMap<(usize, String), Vec<String>> = BTreeMap::new();
    for list_name in &all_lists {
        if !is_user_variable(list_name) || pinned_lists.contains(list_name) {
            continue;
        }
        match list_writers.get(list_name) {
            Some(writers) if writers.len() == 1 => {
                let writer = writers.iter().next().unwrap();
                if valid_roots.contains(writer) {
                    lists_by_root
                        .entry(writer.clone())
                        .or_default()
                        .push(list_name.clone());
                }
            }
            Some(_) => {}
            None => {
                for root in &valid_roots {
                    lists_by_root
                        .entry(root.clone())
                        .or_default()
                        .push(list_name.clone());
                }
            }
        }
    }

    CandidatesByRoot {
        vars_by_root,
        lists_by_root,
    }
}

#[derive(Default)]
struct RegionScan {
    unsafe_region: bool,
    unsafe_warp: bool,
    written_vars: BTreeSet<String>,
    written_lists: BTreeSet<String>,
    any_dyn_list_written: bool,
    var_total_reads: BTreeMap<String, usize>,
    var_per_iter_reads: BTreeMap<String, usize>,
    var_in_inner_loop: BTreeSet<String>,
    var_get_ids: BTreeMap<String, Vec<String>>,
    list_len_total: BTreeMap<String, usize>,
    list_len_per_iter: BTreeSet<String>,
    list_len_in_inner_loop: BTreeSet<String>,
    list_len_ids: BTreeMap<String, Vec<String>>,
}

struct RegionScanner<'a> {
    graph: &'a Graph,
    procs: &'a ProcAnalysis,
    cand_vars: &'a HashSet<&'a str>,
    cand_lists: &'a HashSet<&'a str>,
    stmt_guard: HashSet<String>,
    expr_guard: HashSet<String>,
    scan: RegionScan,
}

impl RegionScanner<'_> {
    fn record_call(&mut self, id: &str) -> bool {
        let Some(target) = call_target(self.graph, id) else {
            self.scan.unsafe_region = true;
            return false;
        };
        let Some(summary) = self.procs.get(target) else {
            self.scan.unsafe_region = true;
            return false;
        };
        if summary.unsafe_effect {
            self.scan.unsafe_region = true;
            return false;
        }
        if summary.has_yield {
            self.scan.unsafe_warp = true;
        }
        self.scan
            .written_vars
            .extend(summary.written_vars.iter().cloned());
        self.scan
            .written_lists
            .extend(summary.written_lists.iter().cloned());
        if summary.dyn_list_write {
            self.scan.any_dyn_list_written = true;
        }
        true
    }

    fn scan_expr(&mut self, expr_id: &str, in_per_iter: bool, in_inner_loop: bool) -> bool {
        if !self.expr_guard.insert(expr_id.to_owned()) || self.graph.block(expr_id).is_none() {
            self.scan.unsafe_region = true;
            return false;
        }
        let kind = self.graph.kind(expr_id);
        if matches!(
            kind,
            "procedures_2_callreturn" | "procedures_2_callnoreturn"
        ) {
            if !self.record_call(expr_id) {
                return false;
            }
        } else if !is_safe_sync_expr(kind) {
            self.scan.unsafe_region = true;
            return false;
        }

        if kind == "variables_get" {
            let name = self.graph.field(expr_id, "variable");
            if self.cand_vars.contains(name) {
                *self
                    .scan
                    .var_total_reads
                    .entry(name.to_owned())
                    .or_default() += 1;
                if in_per_iter {
                    *self
                        .scan
                        .var_per_iter_reads
                        .entry(name.to_owned())
                        .or_default() += 1;
                }
                if in_inner_loop {
                    self.scan.var_in_inner_loop.insert(name.to_owned());
                }
                self.scan
                    .var_get_ids
                    .entry(name.to_owned())
                    .or_default()
                    .push(expr_id.to_owned());
            }
        } else if kind == "list_length"
            && let Some(list_id) = self.graph.input(expr_id, "list")
            && let Some(name) = static_list_name(self.graph, list_id)
            && self.cand_lists.contains(name)
        {
            *self.scan.list_len_total.entry(name.to_owned()).or_default() += 1;
            if in_per_iter {
                self.scan.list_len_per_iter.insert(name.to_owned());
            }
            if in_inner_loop {
                self.scan.list_len_in_inner_loop.insert(name.to_owned());
            }
            self.scan
                .list_len_ids
                .entry(name.to_owned())
                .or_default()
                .push(expr_id.to_owned());
        }

        for edge in self.graph.edges(expr_id) {
            match edge.slot() {
                Slot::Input(_) => {
                    if !self.scan_expr(&edge.child, in_per_iter, in_inner_loop) {
                        return false;
                    }
                }
                _ => {
                    self.scan.unsafe_region = true;
                    return false;
                }
            }
        }
        true
    }

    fn scan_stmt(&mut self, stmt: &str, in_per_iter: bool, in_inner_loop: bool) -> bool {
        if !self.stmt_guard.insert(stmt.to_owned()) || self.graph.block(stmt).is_none() {
            self.scan.unsafe_region = true;
            return false;
        }
        let kind = self.graph.kind(stmt);
        let has_stmt_slot = self
            .graph
            .edges(stmt)
            .iter()
            .any(|e| matches!(e.slot(), Slot::Statement(_)));
        if kind == "procedures_2_callnoreturn" {
            if has_stmt_slot || !self.record_call(stmt) {
                self.scan.unsafe_region = true;
                return false;
            }
        } else if has_stmt_slot {
            if !is_control_stmt(kind) {
                self.scan.unsafe_region = true;
                return false;
            }
        } else if is_yield_or_flow_stmt(kind) {
            self.scan.unsafe_warp = true;
        } else if !is_control_stmt(kind) && !is_safe_sync_stmt(kind) {
            self.scan.unsafe_region = true;
            return false;
        }

        if matches!(kind, "variables_set" | "change_variables") {
            let name = self.graph.field(stmt, "variable");
            if !name.is_empty() && !is_descriptor(name) {
                self.scan.written_vars.insert(name.to_owned());
            }
        }
        if let Some(input_name) = list_write_input(kind) {
            match self
                .graph
                .input(stmt, input_name)
                .and_then(|id| static_list_name(self.graph, id))
            {
                Some(name) => {
                    self.scan.written_lists.insert(name.to_owned());
                }
                None => self.scan.any_dyn_list_written = true,
            }
        }

        let child_is_loop = is_loop(kind);
        let child_per_iter = in_per_iter || child_is_loop;
        let child_inner_loop = in_inner_loop || child_is_loop;
        for edge in self.graph.edges(stmt) {
            match edge.slot() {
                Slot::Input(ref input_name) => {
                    let is_loop_cond = (kind == "repeat_forever_until"
                        && input_name == "condition")
                        || (kind == "controls_while" && input_name == "BOOL");
                    let expr_per_iter = in_per_iter || is_loop_cond;
                    let expr_inner_loop = in_inner_loop || is_loop_cond;
                    if !self.scan_expr(&edge.child, expr_per_iter, expr_inner_loop) {
                        return false;
                    }
                }
                Slot::Statement(_) => {
                    if !self.scan_chain(Some(&edge.child), child_per_iter, child_inner_loop) {
                        return false;
                    }
                }
                Slot::Next => {}
                Slot::Unknown => {
                    self.scan.unsafe_region = true;
                    return false;
                }
            }
        }
        true
    }

    fn scan_chain(&mut self, first: Option<&str>, in_per_iter: bool, in_inner_loop: bool) -> bool {
        let mut current = first.map(str::to_owned);
        while let Some(stmt) = current {
            if !self.scan_stmt(&stmt, in_per_iter, in_inner_loop) {
                return false;
            }
            current = self.graph.next(&stmt).map(str::to_owned);
        }
        true
    }
}

fn fresh_hoist_name(used_names: &mut HashSet<String>, next_id: &mut usize) -> String {
    loop {
        let candidate = format!("__nekoc_ts_hoist_{}", *next_id);
        *next_id += 1;
        if used_names.insert(candidate.clone()) {
            return candidate;
        }
    }
}

fn build_var_load(graph: &mut Graph, target: &str, source: &str) -> String {
    super::sink::build_copy_stmt_with_prefix(graph, "kn-hoist", target, source)
}

fn build_list_len_load(graph: &mut Graph, target: &str, list_name: &str) -> String {
    let set_id = graph.fresh_id("kn-hoist-set-");
    let mut set_block = Map::new();
    set_block.insert("type".into(), json!("variables_set"));
    set_block.insert("fields".into(), json!({"variable": target}));
    set_block.insert("is_output".into(), json!(false));
    graph.add_block(&set_id, set_block);

    let len_id = graph.fresh_id("kn-hoist-len-");
    let mut len_block = Map::new();
    len_block.insert("type".into(), json!("list_length"));
    len_block.insert("is_output".into(), json!(true));
    graph.add_block(&len_id, len_block);

    let list_id = graph.fresh_id("kn-hoist-list-");
    let mut list_block = Map::new();
    list_block.insert("type".into(), json!("pure_list_get"));
    list_block.insert("fields".into(), json!({"list": list_name}));
    list_block.insert("is_output".into(), json!(true));
    list_block.insert("is_shadow".into(), json!(true));
    graph.add_block(&list_id, list_block);

    graph.connect_input(&len_id, &list_id, "list");
    graph.connect_input(&set_id, &len_id, "value");
    set_id
}

#[allow(clippy::too_many_arguments)]
fn apply_region_hoist(
    workspaces: &mut [Workspace],
    index: usize,
    initial: &BTreeSet<String>,
    used_names: &mut HashSet<String>,
    next_id: &mut usize,
    region_id: &str,
    insert_into_do: bool,
    scan: &RegionScan,
    chosen_vars: &[String],
    chosen_lists: &[String],
) -> usize {
    if chosen_vars.is_empty() && chosen_lists.is_empty() {
        return 0;
    }

    let mut trial = workspaces[index].graph.clone();
    let mut new_shadows = Vec::with_capacity(chosen_vars.len() + chosen_lists.len());
    let mut load_stmts = Vec::with_capacity(chosen_vars.len() + chosen_lists.len());

    for var in chosen_vars {
        let shadow = fresh_hoist_name(used_names, next_id);
        if let Some(ids) = scan.var_get_ids.get(var) {
            for get_id in ids {
                if let Some(fields) = trial
                    .blocks
                    .get_mut(get_id)
                    .and_then(|b| b.get_mut("fields"))
                    .and_then(Value::as_object_mut)
                {
                    fields.insert("variable".into(), json!(shadow));
                }
            }
        }
        load_stmts.push(build_var_load(&mut trial, &shadow, var));
        new_shadows.push(shadow);
    }

    for list_name in chosen_lists {
        let shadow = fresh_hoist_name(used_names, next_id);
        if let Some(ids) = scan.list_len_ids.get(list_name) {
            for len_id in ids {
                trial.replace_with_literal(len_id, "variables_get", json!({"variable": shadow}));
                if let Some(block) = trial.blocks.get_mut(len_id) {
                    block.remove("is_shadow");
                }
            }
        }
        load_stmts.push(build_list_len_load(&mut trial, &shadow, list_name));
        new_shadows.push(shadow);
    }

    if insert_into_do {
        let mut after: Option<String> = None;
        for load in &load_stmts {
            match &after {
                Some(prev) => trial.insert_after(prev, load),
                None => trial.insert_first(region_id, "DO", load),
            }
            after = Some(load.clone());
        }
    } else {
        for load in &load_stmts {
            if !trial.insert_before(region_id, load) {
                return 0;
            }
        }
    }

    if !chosen_lists.is_empty() {
        trial.remove_unreachable();
    }

    // 确认 storage::promote_temporaries 一定能把所有影子变量提升成脚本变量。
    let saved = std::mem::replace(&mut workspaces[index].graph, trial);
    let promotable = promotable_variables(initial, workspaces);
    if new_shadows.iter().all(|s| promotable.contains(s)) {
        new_shadows.len()
    } else {
        workspaces[index].graph = saved;
        0
    }
}

#[allow(clippy::too_many_arguments)]
fn hoist_in_chain(
    workspaces: &mut [Workspace],
    index: usize,
    first: Option<&str>,
    procs: &ProcAnalysis,
    cand_vars: &[String],
    cand_lists: &[String],
    initial: &BTreeSet<String>,
    used_names: &mut HashSet<String>,
    next_id: &mut usize,
    guard: &mut HashSet<String>,
    hoisted: &mut usize,
) {
    let mut current = first.map(str::to_owned);
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) || workspaces[index].graph.block(&stmt).is_none() {
            break;
        }
        let next = workspaces[index].graph.next(&stmt).map(str::to_owned);
        let kind = workspaces[index].graph.kind(&stmt).to_owned();

        if is_loop(&kind) {
            let var_set: HashSet<&str> = cand_vars.iter().map(String::as_str).collect();
            let list_set: HashSet<&str> = cand_lists.iter().map(String::as_str).collect();
            let mut scanner = RegionScanner {
                graph: &workspaces[index].graph,
                procs,
                cand_vars: &var_set,
                cand_lists: &list_set,
                stmt_guard: HashSet::new(),
                expr_guard: HashSet::new(),
                scan: RegionScan::default(),
            };
            if scanner.scan_stmt(&stmt, false, false) && !scanner.scan.unsafe_region {
                let scan = scanner.scan;
                let chosen_vars: Vec<String> = cand_vars
                    .iter()
                    .filter(|v| {
                        !scan.written_vars.contains(*v)
                            && (scan.var_per_iter_reads.get(*v).copied().unwrap_or(0) >= 1
                                || scan.var_total_reads.get(*v).copied().unwrap_or(0) >= 2)
                    })
                    .cloned()
                    .collect();
                let chosen_lists: Vec<String> = if scan.any_dyn_list_written {
                    Vec::new()
                } else {
                    cand_lists
                        .iter()
                        .filter(|l| {
                            !scan.written_lists.contains(*l)
                                && (scan.list_len_per_iter.contains(*l)
                                    || scan.list_len_total.get(*l).copied().unwrap_or(0) >= 2)
                        })
                        .cloned()
                        .collect()
                };
                *hoisted += apply_region_hoist(
                    workspaces,
                    index,
                    initial,
                    used_names,
                    next_id,
                    &stmt,
                    false,
                    &scan,
                    &chosen_vars,
                    &chosen_lists,
                );
            }
        } else if kind == "warp"
            && let Some(do_head) = workspaces[index]
                .graph
                .statement(&stmt, "DO")
                .map(str::to_owned)
        {
            let var_set: HashSet<&str> = cand_vars.iter().map(String::as_str).collect();
            let list_set: HashSet<&str> = cand_lists.iter().map(String::as_str).collect();
            let mut scanner = RegionScanner {
                graph: &workspaces[index].graph,
                procs,
                cand_vars: &var_set,
                cand_lists: &list_set,
                stmt_guard: HashSet::new(),
                expr_guard: HashSet::new(),
                scan: RegionScan::default(),
            };
            if scanner.scan_chain(Some(&do_head), false, false)
                && !scanner.scan.unsafe_region
                && !scanner.scan.unsafe_warp
            {
                let scan = scanner.scan;
                let chosen_vars: Vec<String> = cand_vars
                    .iter()
                    .filter(|v| {
                        !scan.written_vars.contains(*v)
                            && (scan.var_in_inner_loop.contains(*v)
                                || scan.var_total_reads.get(*v).copied().unwrap_or(0) >= 2)
                    })
                    .cloned()
                    .collect();
                let chosen_lists: Vec<String> = if scan.any_dyn_list_written {
                    Vec::new()
                } else {
                    cand_lists
                        .iter()
                        .filter(|l| {
                            scan.list_len_in_inner_loop.contains(*l)
                                && !scan.written_lists.contains(*l)
                        })
                        .cloned()
                        .collect()
                };
                *hoisted += apply_region_hoist(
                    workspaces,
                    index,
                    initial,
                    used_names,
                    next_id,
                    &stmt,
                    true,
                    &scan,
                    &chosen_vars,
                    &chosen_lists,
                );
            }
        }

        if !matches!(kind.as_str(), "tell" | "sync_tell") && is_control_stmt(&kind) {
            let slot_heads: Vec<String> = workspaces[index]
                .graph
                .edges(&stmt)
                .iter()
                .filter(|e| matches!(e.slot(), Slot::Statement(_)))
                .map(|e| e.child.clone())
                .collect();
            for head in slot_heads {
                hoist_in_chain(
                    workspaces,
                    index,
                    Some(&head),
                    procs,
                    cand_vars,
                    cand_lists,
                    initial,
                    used_names,
                    next_id,
                    guard,
                    hoisted,
                );
            }
        }

        current = next;
    }
}

/// 对整份报告跑循环不变读外提（及安全 `warp` 区域外提），返回成功外提的全局变量与列表长度个数。
pub fn hoist_warp_reads(report: &mut Value) -> usize {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();

    let procs = analyze_procedures(report);
    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    let candidates = analyze_candidates(report, &workspaces);

    let mut roots: BTreeSet<(usize, String)> = BTreeSet::new();
    roots.extend(candidates.vars_by_root.keys().cloned());
    roots.extend(candidates.lists_by_root.keys().cloned());
    if roots.is_empty() {
        return 0;
    }

    let mut used_names = collect_used_names(&initial, &workspaces);
    let mut next_id = 0;
    let mut hoisted = 0;

    for (index, root) in roots {
        let cand_vars = candidates
            .vars_by_root
            .get(&(index, root.clone()))
            .cloned()
            .unwrap_or_default();
        let cand_lists = candidates
            .lists_by_root
            .get(&(index, root.clone()))
            .cloned()
            .unwrap_or_default();
        if cand_vars.is_empty() && cand_lists.is_empty() {
            continue;
        }
        let first = body_head(&workspaces[index].graph, &root);
        let mut guard = HashSet::new();
        hoist_in_chain(
            &mut workspaces,
            index,
            first.as_deref(),
            &procs,
            &cand_vars,
            &cand_lists,
            &initial,
            &mut used_names,
            &mut next_id,
            &mut guard,
            &mut hoisted,
        );
    }

    if hoisted > 0 {
        write_back(report, &mut workspaces.iter_mut());
    }
    hoisted
}
