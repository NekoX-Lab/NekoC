//! 跨过程副作用摘要、纯度判定与官方代价模型（供 `hoist` 与 `cse` 共用）。
//!
//! 1. 在调用图上用 Tarjan SCC 按逆拓扑序（自底向上）计算每个过程的传递效应：
//!    写入的全局变量、脚本变量、`traverse_number` 计数变量、修改的列表（含动态/别名写）、
//!    是否可能让出（等待、循环、广播、异步/流程控制积木等）以及是否含未知积木。
//!    递归 SCC 按不动点迭代；未收敛或遇到任何不确定情况保守标记为全效应。
//! 2. 统一定义纯表达式集合（排除随机数、计时器、传感器、鼠标/键盘、外部状态等）与
//!    官方代价模型（`variables_get(global)` 2.7、`list_item` 4.1、`list_length` 2.5、
//!    脚本变量读 0.63、脚本变量写 0.5、字面量 0、其余纯积木 1.0）。
use super::sink::is_loop;
use super::storage::{Workspace, call_target, is_descriptor};
use super::{Graph, Slot};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(super) fn is_control_stmt(kind: &str) -> bool {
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

pub(super) fn is_safe_sync_stmt(kind: &str) -> bool {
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

pub(super) fn is_yield_or_flow_stmt(kind: &str) -> bool {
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

pub(super) fn is_safe_sync_expr(kind: &str) -> bool {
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

/// 纯表达式积木：无副作用、不分配可变列表、不读外部状态（随机数、计时器、传感器、鼠标/键盘等）。
pub(super) fn is_pure_expr_kind(kind: &str) -> bool {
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
            | "convert_type"
            | "isNaN"
            | "isFinite"
            | "variables_get"
            | "script_variables_value"
            | "traverse_number_value"
            | "procedures_2_parameter"
            | "procedures_2_stable_parameter"
            | "pure_list_get"
            | "list_get"
            | "list_item"
            | "list_length"
            | "list_index_of"
            | "list_is_exist"
    )
}

pub(super) fn is_list_read_kind(kind: &str) -> bool {
    matches!(
        kind,
        "list_item" | "list_length" | "list_index_of" | "list_is_exist"
    )
}

pub(super) fn is_var_or_list_read_kind(kind: &str) -> bool {
    matches!(
        kind,
        "variables_get"
            | "script_variables_value"
            | "traverse_number_value"
            | "procedures_2_parameter"
            | "procedures_2_stable_parameter"
            | "list_item"
            | "list_length"
            | "list_index_of"
            | "list_is_exist"
    )
}

pub(super) fn valid_list_item_node(graph: &Graph, node: &str) -> bool {
    let item = graph.field(node, "item");
    let has_index = matches!(item, "last" | "first")
        || (matches!(item, "any" | "") && graph.input(node, "list_index").is_some());
    has_index && graph.input(node, "list").is_some()
}

pub(super) fn valid_list_read_node(graph: &Graph, node: &str) -> bool {
    match graph.kind(node) {
        "list_item" => valid_list_item_node(graph, node),
        "list_length" => graph.input(node, "list").is_some(),
        "list_index_of" | "list_is_exist" => {
            graph.input(node, "list").is_some() && graph.input(node, "list_item_value").is_some()
        }
        _ => false,
    }
}

pub(super) fn static_list_name<'a>(graph: &'a Graph, id: &str) -> Option<&'a str> {
    matches!(graph.kind(id), "pure_list_get" | "list_get")
        .then(|| graph.field(id, "list"))
        .filter(|name| !name.is_empty())
}

pub(super) fn list_write_input(kind: &str) -> Option<&'static str> {
    match kind {
        "list_append" | "list_insert_value" | "replace_list_item" | "delete_list_item" => {
            Some("list")
        }
        "list_copy" => Some("target_list"),
        _ => None,
    }
}

pub(super) const SCRIPT_VAR_WRITE_COST: f64 = 0.5;
pub(super) const SCRIPT_VAR_READ_COST: f64 = 0.63;

pub(super) fn block_eval_cost(
    graph: &Graph,
    node: &str,
    is_script_var: impl Fn(&str) -> bool,
) -> f64 {
    match graph.kind(node) {
        "math_number" | "logic_boolean" | "text" | "pure_list_get" | "list_get" => 0.0,
        "script_variables_value"
        | "traverse_number_value"
        | "procedures_2_parameter"
        | "procedures_2_stable_parameter" => SCRIPT_VAR_READ_COST,
        "variables_get" => {
            let name = graph.field(node, "variable");
            if is_descriptor(name) || is_script_var(name) {
                SCRIPT_VAR_READ_COST
            } else {
                2.7
            }
        }
        "list_item" => 4.1,
        "list_length" => 2.5,
        _ => 1.0,
    }
}

pub(super) fn cse_profitable(cost: f64, k: usize) -> bool {
    if k < 2 {
        return false;
    }
    let kf = k as f64;
    SCRIPT_VAR_WRITE_COST + cost + kf * SCRIPT_VAR_READ_COST < kf * cost
}

pub(super) fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .iter()
                .map(|(k, v)| (k.clone(), canonical_json(v)))
                .collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

pub(super) fn node_expr_key(graph: &Graph, node: &str, child_keys: &[(String, String)]) -> String {
    let kind = graph.kind(node);
    let block = graph.block(node);
    let fields = block
        .and_then(|b| b.get("fields"))
        .map(canonical_json)
        .unwrap_or(Value::Null);
    let mutation = block
        .and_then(|b| b.get("mutation"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut key = format!("[{},{},{},[", json!(kind), fields, mutation);
    for (i, (input_name, child_key)) in child_keys.iter().enumerate() {
        if i > 0 {
            key.push(',');
        }
        key.push('[');
        key.push_str(&json!(input_name).to_string());
        key.push(',');
        key.push_str(child_key);
        key.push(']');
    }
    key.push_str("]]");
    key
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum VarRef {
    Global(String),
    Script(String),
}

pub(super) fn parse_var_field(raw: &str) -> Result<Option<VarRef>, ()> {
    if raw.is_empty() {
        return Ok(None);
    }
    if is_descriptor(raw) {
        let Ok(v) = serde_json::from_str::<Value>(raw) else {
            return Err(());
        };
        let Some(name) = v
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err(());
        };
        return Ok(Some(VarRef::Script(name.to_owned())));
    }
    Ok(Some(VarRef::Global(raw.to_owned())))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ProcSummary {
    pub(super) written_vars: BTreeSet<String>,
    pub(super) written_script_vars: BTreeSet<String>,
    pub(super) unknown_script_write: bool,
    pub(super) written_traverse_vars: BTreeSet<String>,
    pub(super) any_traverse_write: bool,
    pub(super) written_lists: BTreeSet<String>,
    pub(super) dyn_list_write: bool,
    pub(super) may_yield: bool,
    pub(super) unsafe_effect: bool,
}

impl ProcSummary {
    fn full_effect() -> Self {
        Self {
            written_vars: BTreeSet::new(),
            written_script_vars: BTreeSet::new(),
            unknown_script_write: true,
            written_traverse_vars: BTreeSet::new(),
            any_traverse_write: true,
            written_lists: BTreeSet::new(),
            dyn_list_write: true,
            may_yield: true,
            unsafe_effect: true,
        }
    }

    fn normalize(&mut self) {
        if self.unsafe_effect {
            self.unknown_script_write = true;
            self.any_traverse_write = true;
            self.dyn_list_write = true;
            self.may_yield = true;
        }
    }

    fn union_from(&mut self, other: &Self) -> bool {
        let mut changed = false;
        for v in &other.written_vars {
            changed |= self.written_vars.insert(v.clone());
        }
        for v in &other.written_script_vars {
            changed |= self.written_script_vars.insert(v.clone());
        }
        for v in &other.written_traverse_vars {
            changed |= self.written_traverse_vars.insert(v.clone());
        }
        for l in &other.written_lists {
            changed |= self.written_lists.insert(l.clone());
        }
        if other.unknown_script_write && !self.unknown_script_write {
            self.unknown_script_write = true;
            changed = true;
        }
        if other.any_traverse_write && !self.any_traverse_write {
            self.any_traverse_write = true;
            changed = true;
        }
        if other.dyn_list_write && !self.dyn_list_write {
            self.dyn_list_write = true;
            changed = true;
        }
        if other.may_yield && !self.may_yield {
            self.may_yield = true;
            changed = true;
        }
        if other.unsafe_effect && !self.unsafe_effect {
            self.unsafe_effect = true;
            self.normalize();
            changed = true;
        }
        changed
    }
}

pub(super) struct ProcAnalysis {
    summaries: HashMap<String, ProcSummary>,
}

impl ProcAnalysis {
    pub(super) fn get(&self, target: &str) -> Option<&ProcSummary> {
        self.summaries.get(target)
    }

    pub(super) fn analyze(workspaces: &[Workspace]) -> Self {
        let mut raw: BTreeMap<String, RawProcInfo> = BTreeMap::new();
        for ws in workspaces {
            if !ws.procedure {
                continue;
            }
            let Some(proc_id) = ws.proc_id.as_ref().filter(|s| !s.is_empty()) else {
                continue;
            };
            if raw.contains_key(proc_id) {
                raw.entry(proc_id.clone())
                    .or_default()
                    .summary
                    .unsafe_effect = true;
                continue;
            }
            let graph = &ws.graph;
            let roots = graph.roots();
            let mut info = RawProcInfo::default();
            if roots.len() != 1 || !graph.kind(&roots[0]).starts_with("procedures_2_def") {
                info.summary.unsafe_effect = true;
            }
            let mut stmt_guard = HashSet::new();
            let mut expr_guard = HashSet::new();
            for root in roots {
                if graph.kind(&root).starts_with("procedures_2_def") {
                    for edge in graph.edges(&root) {
                        match edge.slot() {
                            Slot::Statement(_) => scan_proc_chain(
                                graph,
                                Some(&edge.child),
                                &mut stmt_guard,
                                &mut expr_guard,
                                &mut info,
                            ),
                            Slot::Input(_) => {
                                scan_proc_expr(graph, &edge.child, &mut expr_guard, &mut info);
                            }
                            Slot::Next => {}
                            Slot::Unknown => info.summary.unsafe_effect = true,
                        }
                    }
                    if let Some(next) = graph.next(&root) {
                        scan_proc_chain(
                            graph,
                            Some(next),
                            &mut stmt_guard,
                            &mut expr_guard,
                            &mut info,
                        );
                    }
                } else {
                    scan_proc_chain(
                        graph,
                        Some(&root),
                        &mut stmt_guard,
                        &mut expr_guard,
                        &mut info,
                    );
                }
            }
            info.summary.normalize();
            raw.insert(proc_id.clone(), info);
        }

        let sccs = tarjan_sccs(&raw);
        let mut summaries: HashMap<String, ProcSummary> = HashMap::with_capacity(raw.len());

        for scc in sccs {
            let scc_set: HashSet<&str> = scc.iter().map(String::as_str).collect();
            let is_recursive = scc.len() > 1
                || scc
                    .first()
                    .is_some_and(|id| raw[id].calls.contains(id.as_str()));

            for id in &scc {
                let info = &raw[id];
                let mut sum = info.summary.clone();
                for callee in &info.calls {
                    if scc_set.contains(callee.as_str()) {
                        continue;
                    }
                    match summaries.get(callee) {
                        Some(cs) => {
                            sum.union_from(cs);
                        }
                        None => {
                            sum = ProcSummary::full_effect();
                            break;
                        }
                    }
                }
                sum.normalize();
                summaries.insert(id.clone(), sum);
            }

            if is_recursive {
                let max_iters = scc.len() * 4 + 8;
                let mut converged = false;
                for _ in 0..max_iters {
                    let mut changed = false;
                    for id in &scc {
                        let mut updated = summaries[id].clone();
                        for callee in &raw[id].calls {
                            if scc_set.contains(callee.as_str())
                                && let Some(cs) = summaries.get(callee)
                            {
                                changed |= updated.union_from(cs);
                            }
                        }
                        if changed {
                            updated.normalize();
                            summaries.insert(id.clone(), updated);
                        }
                    }
                    if !changed {
                        converged = true;
                        break;
                    }
                }
                if !converged {
                    for id in &scc {
                        summaries.insert(id.clone(), ProcSummary::full_effect());
                    }
                }
            }
        }

        Self { summaries }
    }
}

#[derive(Default)]
struct RawProcInfo {
    summary: ProcSummary,
    calls: BTreeSet<String>,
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
            None => out.summary.unsafe_effect = true,
        }
    } else if !is_safe_sync_expr(kind) {
        out.summary.unsafe_effect = true;
    }
    for edge in graph.edges(expr_id) {
        match edge.slot() {
            Slot::Input(_) => scan_proc_expr(graph, &edge.child, visited, out),
            _ => out.summary.unsafe_effect = true,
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
            out.summary.unsafe_effect = true;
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
                None => out.summary.unsafe_effect = true,
            }
            if has_stmt_slot {
                out.summary.unsafe_effect = true;
            }
        } else if has_stmt_slot {
            if !is_control_stmt(kind) {
                out.summary.unsafe_effect = true;
            }
            // 循环（包括 warp 内的循环）会在迭代边界让出。
            if is_loop(kind) {
                out.summary.may_yield = true;
            }
        } else if is_yield_or_flow_stmt(kind) {
            out.summary.may_yield = true;
        } else if !is_control_stmt(kind) && !is_safe_sync_stmt(kind) {
            out.summary.unsafe_effect = true;
        }

        if matches!(kind, "variables_set" | "change_variables") {
            match parse_var_field(graph.field(&stmt, "variable")) {
                Ok(Some(VarRef::Global(name))) => {
                    out.summary.written_vars.insert(name);
                }
                Ok(Some(VarRef::Script(name))) => {
                    out.summary.written_script_vars.insert(name);
                }
                Ok(None) | Err(()) => {
                    out.summary.unknown_script_write = true;
                    out.summary.unsafe_effect = true;
                }
            }
        } else if kind == "script_variables" {
            for edge in graph.edges(&stmt) {
                if matches!(edge.slot(), Slot::Input(_)) {
                    let child = &edge.child;
                    if graph.kind(child) == "script_variables_param" {
                        let name = graph.field(child, "TEXT");
                        if !name.is_empty() {
                            out.summary.written_script_vars.insert(name.to_owned());
                            continue;
                        }
                    }
                    out.summary.unknown_script_write = true;
                }
            }
        } else if kind == "traverse_number" {
            match graph.input(&stmt, "value") {
                Some(p) if graph.kind(p) == "traverse_number_param" => {
                    let name = graph.field(p, "TEXT");
                    if !name.is_empty() {
                        out.summary.written_traverse_vars.insert(name.to_owned());
                    } else {
                        out.summary.any_traverse_write = true;
                    }
                }
                _ => out.summary.any_traverse_write = true,
            }
        }

        if let Some(input_name) = list_write_input(kind) {
            match graph
                .input(&stmt, input_name)
                .and_then(|id| static_list_name(graph, id))
            {
                Some(name) => {
                    out.summary.written_lists.insert(name.to_owned());
                }
                None => out.summary.dyn_list_write = true,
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
                Slot::Unknown => out.summary.unsafe_effect = true,
            }
        }

        current = graph.next(&stmt).map(str::to_owned);
    }
}

/// Tarjan 强连通分量分解，返回逆拓扑序（叶子/被调用者在先，调用者在后）。
fn tarjan_sccs(raw: &BTreeMap<String, RawProcInfo>) -> Vec<Vec<String>> {
    struct State<'a> {
        raw: &'a BTreeMap<String, RawProcInfo>,
        index: usize,
        indices: HashMap<String, usize>,
        lowlink: HashMap<String, usize>,
        on_stack: HashSet<String>,
        stack: Vec<String>,
        sccs: Vec<Vec<String>>,
    }

    fn strongconnect(v: &str, state: &mut State<'_>) {
        let v_idx = state.index;
        state.index += 1;
        state.indices.insert(v.to_owned(), v_idx);
        state.lowlink.insert(v.to_owned(), v_idx);
        state.stack.push(v.to_owned());
        state.on_stack.insert(v.to_owned());

        if let Some(info) = state.raw.get(v) {
            for w in &info.calls {
                if !state.raw.contains_key(w) {
                    continue;
                }
                if !state.indices.contains_key(w) {
                    strongconnect(w, state);
                    let low_w = state.lowlink[w];
                    let low_v = state.lowlink.get_mut(v).unwrap();
                    if low_w < *low_v {
                        *low_v = low_w;
                    }
                } else if state.on_stack.contains(w) {
                    let idx_w = state.indices[w];
                    let low_v = state.lowlink.get_mut(v).unwrap();
                    if idx_w < *low_v {
                        *low_v = idx_w;
                    }
                }
            }
        }

        if state.lowlink[v] == state.indices[v] {
            let mut scc = Vec::new();
            while let Some(w) = state.stack.pop() {
                state.on_stack.remove(&w);
                let done = w == v;
                scc.push(w);
                if done {
                    break;
                }
            }
            state.sccs.push(scc);
        }
    }

    let mut state = State {
        raw,
        index: 0,
        indices: HashMap::new(),
        lowlink: HashMap::new(),
        on_stack: HashSet::new(),
        stack: Vec::new(),
        sccs: Vec::new(),
    };

    for id in raw.keys() {
        if !state.indices.contains_key(id) {
            strongconnect(id, &mut state);
        }
    }

    state.sccs
}
