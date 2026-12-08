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
use crate::runtime::helpers::attr_value;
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

pub(super) fn is_direct_list_input(graph: &Graph, id: &str) -> bool {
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

/// 按官方 Kitten N 语义规范化列表常量下标：
/// 仅在确定官方与本地 `list_item` / `replace_list_item` 一致视作同一正整数 1-based 槽位时返回 `Some(slot)`；
/// `0`、负数、小数、非有限数、`"last"`/`"first"` 及非常量表达式均保守返回 `None`。
pub(super) fn normalized_const_list_slot(graph: &Graph, index_node: &str) -> Option<u64> {
    const MAX_SAFE_INT_F64: f64 = 9_007_199_254_740_991.0;
    const MAX_SAFE_INT_U64: u64 = 9_007_199_254_740_991;
    if !graph.edges(index_node).is_empty() {
        return None;
    }
    match graph.kind(index_node) {
        "math_number" => {
            let value = graph.block(index_node)?.get("fields")?.get("NUM")?;
            let n = value
                .as_f64()
                .or_else(|| value.as_str()?.trim().parse::<f64>().ok())?;
            (n.is_finite() && n >= 1.0 && n.fract() == 0.0 && n <= MAX_SAFE_INT_F64)
                .then_some(n as u64)
        }
        "text" => {
            let raw = graph
                .block(index_node)?
                .get("fields")?
                .get("TEXT")?
                .as_str()?;
            let s = raw.trim();
            let int_part = match s.split_once('.') {
                Some((i, f)) => {
                    if f.is_empty() || !f.bytes().all(|b| b == b'0') {
                        return None;
                    }
                    i
                }
                None => s,
            };
            if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n: u64 = int_part.parse().ok()?;
            (1..=MAX_SAFE_INT_U64).contains(&n).then_some(n)
        }
        _ => None,
    }
}

pub(super) fn list_item_const_slot(graph: &Graph, node: &str) -> Option<u64> {
    if !matches!(graph.field(node, "item"), "any" | "") {
        return None;
    }
    let idx_id = graph.input(node, "list_index")?;
    normalized_const_list_slot(graph, idx_id)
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
    let const_slot = (kind == "list_item")
        .then(|| list_item_const_slot(graph, node))
        .flatten();
    let fields = if const_slot.is_some() {
        json!({"item": "any"})
    } else {
        block
            .and_then(|b| b.get("fields"))
            .map(canonical_json)
            .unwrap_or(Value::Null)
    };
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
        if let Some(slot) = const_slot
            && input_name == "list_index"
        {
            key.push_str(&format!("[\"__list_slot\",{slot}]"));
        } else {
            key.push_str(child_key);
        }
        key.push(']');
    }
    key.push_str("]]");
    key
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum VarRef {
    Global(String),
    Script(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum ListTarget {
    /// 命名全局列表（`pure_list_get` / `list_get`）
    Static(String),
    /// 标量变量持有的列表引用（`variables_get` / `script_variables_value`）
    Var(VarRef),
    /// 过程参数持有的列表引用（`procedures_2_parameter` / `procedures_2_stable_parameter`）
    Param(String),
}

pub(super) fn list_param_key(graph: &Graph, id: &str) -> Option<String> {
    let mut id_attr = graph
        .block(id)
        .and_then(|b| b.get("mutation"))
        .and_then(Value::as_str)
        .and_then(|m| attr_value(m, "id"))
        .map(str::to_owned)
        .filter(|s| !s.is_empty());
    if id_attr.is_none() && graph.kind(id) == "procedures_2_stable_parameter" {
        id_attr = Some(id.to_owned());
    }
    if let Some(pid) = id_attr {
        return Some(format!("id:{pid}"));
    }
    let name = graph.field(id, "param_name");
    (!name.is_empty()).then(|| format!("name:{name}"))
}

pub(super) fn list_target_of(graph: &Graph, id: &str) -> Option<ListTarget> {
    match graph.kind(id) {
        "pure_list_get" | "list_get" => {
            let name = graph.field(id, "list");
            (!name.is_empty()).then(|| ListTarget::Static(name.to_owned()))
        }
        "variables_get" => match parse_var_field(graph.field(id, "variable")) {
            Ok(Some(v)) => Some(ListTarget::Var(v)),
            _ => None,
        },
        "script_variables_value" => {
            let name = graph.field(id, "TEXT");
            (!name.is_empty()).then(|| ListTarget::Var(VarRef::Script(name.to_owned())))
        }
        "procedures_2_parameter" | "procedures_2_stable_parameter" => {
            list_param_key(graph, id).map(ListTarget::Param)
        }
        _ => None,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ListSlotWrites {
    pub(super) const_slots: BTreeSet<u64>,
    pub(super) write_all: bool,
}

impl ListSlotWrites {
    fn merge_from(&mut self, other: &Self) -> bool {
        let mut changed = false;
        if other.write_all && !self.write_all {
            self.write_all = true;
            changed = true;
        }
        for &s in &other.const_slots {
            changed |= self.const_slots.insert(s);
        }
        changed
    }

    fn conflicts_with_slot(&self, read_slot: Option<u64>) -> bool {
        if self.write_all {
            return true;
        }
        match read_slot {
            Some(k) => self.const_slots.contains(&k),
            None => !self.const_slots.is_empty(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ListWriteEffects {
    pub(super) by_target: BTreeMap<ListTarget, ListSlotWrites>,
    pub(super) dyn_const_slots: BTreeSet<u64>,
    pub(super) dyn_write_all: bool,
}

impl ListWriteEffects {
    fn record_target_slot(&mut self, target: Option<ListTarget>, const_slot: Option<u64>) -> bool {
        match (target, const_slot) {
            (Some(t), Some(slot)) => self
                .by_target
                .entry(t)
                .or_default()
                .const_slots
                .insert(slot),
            (Some(t), None) => {
                let entry = self.by_target.entry(t).or_default();
                let changed = !entry.write_all;
                entry.write_all = true;
                changed
            }
            (None, Some(slot)) => self.dyn_const_slots.insert(slot),
            (None, None) => {
                let changed = !self.dyn_write_all;
                self.dyn_write_all = true;
                changed
            }
        }
    }

    fn merge_target_writes(&mut self, target: Option<ListTarget>, writes: &ListSlotWrites) -> bool {
        match target {
            Some(t) => self.by_target.entry(t).or_default().merge_from(writes),
            None => {
                let mut changed = false;
                if writes.write_all && !self.dyn_write_all {
                    self.dyn_write_all = true;
                    changed = true;
                }
                for &s in &writes.const_slots {
                    changed |= self.dyn_const_slots.insert(s);
                }
                changed
            }
        }
    }

    pub(super) fn mark_dyn_all(&mut self) {
        self.dyn_write_all = true;
    }

    pub(super) fn conflicts_with(
        &self,
        proc_root: Option<&(usize, String)>,
        read_target: Option<&ListTarget>,
        read_slot: Option<u64>,
        alias: &AliasCtx,
    ) -> bool {
        if alias.may_alias_dyn(proc_root, read_target) {
            if self.dyn_write_all {
                return true;
            }
            let dyn_hit = match read_slot {
                Some(k) => self.dyn_const_slots.contains(&k),
                None => !self.dyn_const_slots.is_empty(),
            };
            if dyn_hit {
                return true;
            }
        }
        self.by_target.iter().any(|(write_target, slot_writes)| {
            alias.may_alias(proc_root, read_target, write_target)
                && slot_writes.conflicts_with_slot(read_slot)
        })
    }
}

pub(super) fn record_list_write_stmt(graph: &Graph, stmt: &str, out: &mut ListWriteEffects) {
    let kind = graph.kind(stmt);
    let Some(input_name) = list_write_input(kind) else {
        return;
    };
    let target = graph
        .input(stmt, input_name)
        .and_then(|id| list_target_of(graph, id));
    let const_slot = (kind == "replace_list_item")
        .then(|| list_item_const_slot(graph, stmt))
        .flatten();
    out.record_target_slot(target, const_slot);
}

pub(super) fn is_fresh_temp_list_expr(graph: &Graph, id: &str, procs: &ProcAnalysis) -> bool {
    if graph.kind(id) == "temporary_list" {
        return true;
    }
    matches!(
        graph.kind(id),
        "procedures_2_callreturn" | "procedures_2_callnoreturn"
    ) && call_target(graph, id)
        .and_then(|t| procs.get(t))
        .is_some_and(|s| s.returns_fresh_temp_list)
}

pub(super) fn merge_callee_list_writes(
    graph: &Graph,
    call_id: &str,
    summary: &ProcSummary,
    procs: &ProcAnalysis,
    out: &mut ListWriteEffects,
) {
    if summary.list_writes.dyn_write_all {
        out.dyn_write_all = true;
    }
    out.dyn_const_slots
        .extend(summary.list_writes.dyn_const_slots.iter().copied());
    for (target, slot_writes) in &summary.list_writes.by_target {
        match target {
            ListTarget::Param(param_key) => {
                let arg_node = param_key
                    .strip_prefix("id:")
                    .and_then(|pid| graph.input(call_id, pid));
                match arg_node {
                    Some(arg_id) => {
                        if let Some(caller_target) = list_target_of(graph, arg_id) {
                            out.merge_target_writes(Some(caller_target), slot_writes);
                        } else if is_fresh_temp_list_expr(graph, arg_id, procs)
                            && !summary.escaped_params.contains(param_key)
                        {
                            // 新建且未逃逸的临时列表实参只在该次调用内局部存在。
                        } else {
                            out.merge_target_writes(None, slot_writes);
                        }
                    }
                    None => {
                        out.merge_target_writes(None, slot_writes);
                    }
                }
            }
            other => {
                out.merge_target_writes(Some(other.clone()), slot_writes);
            }
        }
    }
}

pub(super) struct AliasCtx {
    pub(super) escaped_static_lists: HashSet<String>,
    pub(super) fresh_params_by_root: HashMap<(usize, String), HashSet<String>>,
}

impl AliasCtx {
    pub(super) fn build(
        workspaces: &[Workspace],
        exclusive: &super::storage::ExclusiveProcMap,
        procs: &ProcAnalysis,
    ) -> Self {
        let mut escaped_static_lists = HashSet::new();
        let mut calls_by_target: HashMap<String, Vec<(usize, String)>> = HashMap::new();

        for (ws_idx, ws) in workspaces.iter().enumerate() {
            let graph = &ws.graph;
            let mut reachable = HashSet::new();
            for root in graph.roots() {
                let mut stack = vec![(root, false)];
                while let Some((id, in_tell)) = stack.pop() {
                    if !reachable.insert((id.clone(), in_tell)) || graph.block(&id).is_none() {
                        continue;
                    }
                    let kind = graph.kind(&id);
                    if let Some(name) = graph
                        .block(&id)
                        .and_then(|b| b.get("fields"))
                        .and_then(|f| f.get("list"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        && (in_tell
                            || !matches!(kind, "pure_list_get" | "list_get")
                            || !is_direct_list_input(graph, &id))
                    {
                        escaped_static_lists.insert(name.to_owned());
                    }
                    if matches!(
                        kind,
                        "procedures_2_callreturn" | "procedures_2_callnoreturn"
                    ) && let Some(target) = call_target(graph, &id)
                    {
                        calls_by_target
                            .entry(target.to_owned())
                            .or_default()
                            .push((ws_idx, id.clone()));
                    }
                    for edge in graph.edges(&id) {
                        let next_tell = in_tell
                            || (matches!(kind, "tell" | "sync_tell")
                                && matches!(edge.slot(), Slot::Statement(_)));
                        stack.push((edge.child.clone(), next_tell));
                    }
                }
            }
            let reachable_ids: HashSet<String> = reachable.into_iter().map(|(id, _)| id).collect();
            for id in graph.ids() {
                if reachable_ids.contains(&id) {
                    continue;
                }
                if let Some(name) = graph
                    .block(&id)
                    .and_then(|b| b.get("fields"))
                    .and_then(|f| f.get("list"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    escaped_static_lists.insert(name.to_owned());
                }
            }
        }

        let mut fresh_params_by_root: HashMap<(usize, String), HashSet<String>> = HashMap::new();
        for proc_root in exclusive.proc_to_owner.keys() {
            let Some(proc_id) = workspaces[proc_root.0].proc_id.as_ref() else {
                continue;
            };
            let Some(summary) = procs.get(proc_id) else {
                continue;
            };
            if summary.unsafe_effect || summary.declared_param_ids.is_empty() {
                continue;
            }
            let Some(call_sites) = calls_by_target.get(proc_id) else {
                continue;
            };
            if call_sites.is_empty() {
                continue;
            }
            let mut fresh_set = HashSet::new();
            for param_id in &summary.declared_param_ids {
                let param_key = format!("id:{param_id}");
                if summary.escaped_params.contains(&param_key) {
                    continue;
                }
                let all_fresh = call_sites.iter().all(|(cws, call_id)| {
                    let cg = &workspaces[*cws].graph;
                    cg.input(call_id, param_id)
                        .is_some_and(|arg_id| is_fresh_temp_list_expr(cg, arg_id, procs))
                });
                if all_fresh {
                    fresh_set.insert(param_key);
                }
            }
            if !fresh_set.is_empty() {
                fresh_params_by_root.insert(proc_root.clone(), fresh_set);
            }
        }

        Self {
            escaped_static_lists,
            fresh_params_by_root,
        }
    }

    pub(super) fn is_fresh_param(
        &self,
        proc_root: Option<&(usize, String)>,
        param_key: &str,
    ) -> bool {
        proc_root
            .and_then(|r| self.fresh_params_by_root.get(r))
            .is_some_and(|set| set.contains(param_key))
    }

    fn is_unique(&self, proc_root: Option<&(usize, String)>, target: &ListTarget) -> bool {
        match target {
            ListTarget::Static(name) => !self.escaped_static_lists.contains(name),
            ListTarget::Param(key) => self.is_fresh_param(proc_root, key),
            ListTarget::Var(_) => false,
        }
    }

    fn may_alias(
        &self,
        proc_root: Option<&(usize, String)>,
        read_target: Option<&ListTarget>,
        write_target: &ListTarget,
    ) -> bool {
        if read_target == Some(write_target) {
            return true;
        }
        if matches!(
            (read_target, write_target),
            (Some(ListTarget::Static(a)), ListTarget::Static(b)) if a != b
        ) {
            return false;
        }
        if self.is_unique(proc_root, write_target) {
            return false;
        }
        if read_target.is_some_and(|rt| self.is_unique(proc_root, rt)) {
            return false;
        }
        true
    }

    fn may_alias_dyn(
        &self,
        proc_root: Option<&(usize, String)>,
        read_target: Option<&ListTarget>,
    ) -> bool {
        match read_target {
            Some(t) => !self.is_unique(proc_root, t),
            None => true,
        }
    }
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
    pub(super) list_writes: ListWriteEffects,
    pub(super) declared_param_ids: BTreeSet<String>,
    pub(super) escaped_params: BTreeSet<String>,
    pub(super) returns_fresh_temp_list: bool,
    pub(super) may_yield: bool,
    pub(super) unsafe_effect: bool,
}

impl ProcSummary {
    fn full_effect() -> Self {
        let mut list_writes = ListWriteEffects::default();
        list_writes.mark_dyn_all();
        Self {
            written_vars: BTreeSet::new(),
            written_script_vars: BTreeSet::new(),
            unknown_script_write: true,
            written_traverse_vars: BTreeSet::new(),
            any_traverse_write: true,
            list_writes,
            declared_param_ids: BTreeSet::new(),
            escaped_params: BTreeSet::new(),
            returns_fresh_temp_list: false,
            may_yield: true,
            unsafe_effect: true,
        }
    }

    fn normalize(&mut self) {
        if self.unsafe_effect {
            self.unknown_script_write = true;
            self.any_traverse_write = true;
            self.list_writes.mark_dyn_all();
            self.returns_fresh_temp_list = false;
            self.may_yield = true;
            for pid in &self.declared_param_ids {
                self.escaped_params.insert(format!("id:{pid}"));
            }
        }
    }

    fn union_scalar_and_flags_from(&mut self, other: &Self) -> bool {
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
        if other.unknown_script_write && !self.unknown_script_write {
            self.unknown_script_write = true;
            changed = true;
        }
        if other.any_traverse_write && !self.any_traverse_write {
            self.any_traverse_write = true;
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

    fn union_call_site(
        &mut self,
        site: &ProcCallSite,
        callee: &Self,
        summaries: &HashMap<String, ProcSummary>,
    ) -> bool {
        let mut changed = self.union_scalar_and_flags_from(callee);
        if callee.list_writes.dyn_write_all && !self.list_writes.dyn_write_all {
            self.list_writes.dyn_write_all = true;
            changed = true;
        }
        for &s in &callee.list_writes.dyn_const_slots {
            changed |= self.list_writes.dyn_const_slots.insert(s);
        }
        for (target, slot_writes) in &callee.list_writes.by_target {
            match target {
                ListTarget::Param(param_key) => {
                    let arg = param_key
                        .strip_prefix("id:")
                        .and_then(|pid| site.args.get(pid));
                    match arg {
                        Some(CallArgKind::Target(caller_target)) => {
                            changed |= self
                                .list_writes
                                .merge_target_writes(Some(caller_target.clone()), slot_writes);
                        }
                        Some(CallArgKind::FreshTempList)
                            if !callee.escaped_params.contains(param_key) => {}
                        Some(CallArgKind::CallReturnsFreshTemp(inner))
                            if !callee.escaped_params.contains(param_key)
                                && summaries.get(inner).is_some_and(|s| {
                                    !s.unsafe_effect && s.returns_fresh_temp_list
                                }) => {}
                        _ => {
                            changed |= self.list_writes.merge_target_writes(None, slot_writes);
                        }
                    }
                }
                other => {
                    changed |= self
                        .list_writes
                        .merge_target_writes(Some(other.clone()), slot_writes);
                }
            }
        }
        for (arg_slot, arg_kind) in &site.args {
            if let CallArgKind::Target(ListTarget::Param(caller_param_key)) = arg_kind {
                let callee_param_key = format!("id:{arg_slot}");
                if callee.unsafe_effect || callee.escaped_params.contains(&callee_param_key) {
                    changed |= self.escaped_params.insert(caller_param_key.clone());
                }
            }
        }
        changed
    }
}

#[derive(Clone, Debug)]
enum CallArgKind {
    Target(ListTarget),
    FreshTempList,
    CallReturnsFreshTemp(String),
    Dynamic,
}

#[derive(Clone, Debug)]
struct ProcCallSite {
    callee: String,
    args: BTreeMap<String, CallArgKind>,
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
            } else {
                let mut by_name: HashMap<String, Option<String>> = HashMap::new();
                for edge in graph.edges(&roots[0]) {
                    if matches!(edge.slot(), Slot::Input(_))
                        && graph.kind(&edge.child) == "procedures_2_stable_parameter"
                    {
                        info.summary.declared_param_ids.insert(edge.child.clone());
                        let name = graph.field(&edge.child, "param_name");
                        if !name.is_empty() {
                            by_name
                                .entry(name.to_owned())
                                .and_modify(|slot| *slot = None)
                                .or_insert_with(|| Some(edge.child.clone()));
                        }
                    }
                }
                info.unique_param_id_by_name = by_name;
            }
            let mut stmt_guard = HashSet::new();
            let mut expr_guard = HashSet::new();
            for root in &roots {
                if graph.kind(root).starts_with("procedures_2_def") {
                    for edge in graph.edges(root) {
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
                    if let Some(next) = graph.next(root) {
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
                        Some(root),
                        &mut stmt_guard,
                        &mut expr_guard,
                        &mut info,
                    );
                }
            }
            for id in graph.ids() {
                if !stmt_guard.contains(&id)
                    && !expr_guard.contains(&id)
                    && graph.kind(&id) == "procedures_2_parameter"
                    && let Some(ListTarget::Param(pkey)) =
                        resolve_proc_list_target(graph, &id, &info)
                {
                    info.summary.escaped_params.insert(pkey);
                }
            }
            if !info.summary.unsafe_effect && roots.len() == 1 {
                info.summary.returns_fresh_temp_list =
                    proc_only_returns_fresh_temp_list(graph, &roots[0]);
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
                if info.calls.iter().any(|c| !raw.contains_key(c)) {
                    sum = ProcSummary::full_effect();
                } else {
                    for site in &info.call_sites {
                        if scc_set.contains(site.callee.as_str()) {
                            continue;
                        }
                        match summaries.get(&site.callee) {
                            Some(cs) => {
                                sum.union_call_site(site, cs, &summaries);
                            }
                            None => {
                                sum = ProcSummary::full_effect();
                                break;
                            }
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
                        let mut local_changed = false;
                        for site in &raw[id].call_sites {
                            if scc_set.contains(site.callee.as_str())
                                && let Some(cs) = summaries.get(&site.callee)
                            {
                                local_changed |= updated.union_call_site(site, cs, &summaries);
                            }
                        }
                        if local_changed {
                            updated.normalize();
                            summaries.insert(id.clone(), updated);
                            changed = true;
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
    call_sites: Vec<ProcCallSite>,
    unique_param_id_by_name: HashMap<String, Option<String>>,
}

fn proc_only_returns_fresh_temp_list(graph: &Graph, root: &str) -> bool {
    let mut stack_head = None;
    for edge in graph.edges(root) {
        if matches!(edge.slot(), Slot::Statement(_)) {
            if stack_head.is_some() {
                return false;
            }
            stack_head = Some(edge.child.clone());
        }
    }
    let Some(first) = stack_head else {
        return false;
    };
    let mut cur = Some(first);
    let mut guard = HashSet::new();
    let mut saw_ret = false;
    while let Some(stmt) = cur {
        if !guard.insert(stmt.clone()) || graph.block(&stmt).is_none() {
            return false;
        }
        let kind = graph.kind(&stmt);
        if kind == "procedures_2_return_value" {
            let Some(val) = graph.input(&stmt, "VALUE") else {
                return false;
            };
            if graph.kind(val) != "temporary_list" {
                return false;
            }
            saw_ret = true;
            cur = graph.next(&stmt).map(str::to_owned);
            continue;
        }
        // 只在无分支早退且仅返回 temporary_list 时认定。
        if graph
            .edges(&stmt)
            .iter()
            .any(|e| matches!(e.slot(), Slot::Statement(_)))
            || kind == "_return_statement"
        {
            return false;
        }
        cur = graph.next(&stmt).map(str::to_owned);
    }
    saw_ret
}

fn resolve_proc_list_target(graph: &Graph, id: &str, info: &RawProcInfo) -> Option<ListTarget> {
    match graph.kind(id) {
        "procedures_2_parameter" | "procedures_2_stable_parameter" => {
            let mut pid = graph
                .block(id)
                .and_then(|b| b.get("mutation"))
                .and_then(Value::as_str)
                .and_then(|m| attr_value(m, "id"))
                .map(str::to_owned)
                .filter(|s| !s.is_empty());
            if pid.is_none() && graph.kind(id) == "procedures_2_stable_parameter" {
                pid = Some(id.to_owned());
            }
            if let Some(pid) = pid {
                return info
                    .summary
                    .declared_param_ids
                    .contains(&pid)
                    .then(|| ListTarget::Param(format!("id:{pid}")));
            }
            let name = graph.field(id, "param_name");
            info.unique_param_id_by_name
                .get(name)
                .and_then(|opt| opt.as_ref())
                .map(|pid| ListTarget::Param(format!("id:{pid}")))
        }
        _ => list_target_of(graph, id),
    }
}

fn record_proc_call_site(graph: &Graph, call_id: &str, target: &str, out: &mut RawProcInfo) {
    out.calls.insert(target.to_owned());
    let mut args = BTreeMap::new();
    let mut seen_params: HashSet<String> = HashSet::new();
    for edge in graph.edges(call_id) {
        let Slot::Input(arg_slot) = edge.slot() else {
            continue;
        };
        let arg_kind = if let Some(t) = resolve_proc_list_target(graph, &edge.child, out) {
            if let ListTarget::Param(ref pkey) = t
                && !seen_params.insert(pkey.clone())
            {
                out.summary.escaped_params.insert(pkey.clone());
            }
            CallArgKind::Target(t)
        } else if graph.kind(&edge.child) == "temporary_list" {
            CallArgKind::FreshTempList
        } else if matches!(
            graph.kind(&edge.child),
            "procedures_2_callreturn" | "procedures_2_callnoreturn"
        ) {
            match call_target(graph, &edge.child) {
                Some(inner) => CallArgKind::CallReturnsFreshTemp(inner.to_owned()),
                None => CallArgKind::Dynamic,
            }
        } else {
            CallArgKind::Dynamic
        };
        args.insert(arg_slot, arg_kind);
    }
    out.call_sites.push(ProcCallSite {
        callee: target.to_owned(),
        args,
    });
}

fn check_proc_param_use(graph: &Graph, expr_id: &str, out: &mut RawProcInfo) {
    if graph.kind(expr_id) != "procedures_2_parameter" {
        return;
    }
    let Some(ListTarget::Param(pkey)) = resolve_proc_list_target(graph, expr_id, out) else {
        return;
    };
    if is_direct_list_input(graph, expr_id) {
        return;
    }
    if let Some((parent, _)) = graph.incoming(expr_id)
        && matches!(
            graph.kind(&parent),
            "procedures_2_callreturn" | "procedures_2_callnoreturn"
        )
        && call_target(graph, &parent).is_some()
    {
        return;
    }
    out.summary.escaped_params.insert(pkey);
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
    check_proc_param_use(graph, expr_id, out);
    if matches!(
        kind,
        "procedures_2_callreturn" | "procedures_2_callnoreturn"
    ) {
        match call_target(graph, expr_id) {
            Some(target) => record_proc_call_site(graph, expr_id, target, out),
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
                Some(target) => record_proc_call_site(graph, &stmt, target, out),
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
            let target = graph
                .input(&stmt, input_name)
                .and_then(|id| resolve_proc_list_target(graph, id, out));
            let const_slot = (kind == "replace_list_item")
                .then(|| list_item_const_slot(graph, &stmt))
                .flatten();
            out.summary
                .list_writes
                .record_target_slot(target, const_slot);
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
