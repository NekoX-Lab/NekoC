//! warp 区域内的只读全局变量与列表长度外提：
//!
//! 1. **只读全局**：复用 [`super::sink::analyze`] 的单脚本独享安全候选，若候选变量在
//!    整个脚本内没有任何写操作，且在某个 `warp` 区域（含嵌套循环）内被读 ≥ 2 次（按静态
//!    出现次数 × 是否在循环内估算），则在该 `warp` 区域开头加载 `影子 = 全局`，区域内的
//!    读改读影子变量（无需写回）。
//! 2. **列表长度**：若列表的所有引用都在同一个非并发启动脚本内（不在过程、tell、显示
//!    积木、克隆角色或逃逸别名引用中），且在某个 `warp` 区域内没有任何修改该列表的积木、
//!    过程调用、异步或未知积木，而 `list_length(列表)` 出现在该区域的循环里，则在该
//!    `warp` 区域开头加载 `影子 = list_length(列表)`，区域内的 `list_length` 改读影子。
//!
//! 影子变量使用 [`LOCAL_PREFIXES`] 前缀并确认可被 [`super::storage::promote_temporaries`]
//! 提升为脚本变量；无法提升或遇到不确定积木时保守跳过。
use super::cse::collect_used_names;
use super::sink::{
    analyze as analyze_vars, body_head, collect_sprite_workspace_indices, collect_tell_body_field,
    has_mirror_block, is_loop, is_non_concurrent_hat, is_user_variable,
};
use super::storage::{Workspace, body_of, collect, promotable_variables, subtree, write_back};
use super::{Graph, Slot};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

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
            | "self_go_forward"
            | "self_move_to"
            | "self_set_position_x"
            | "self_set_position_y"
            | "self_add_position_x"
            | "self_add_position_y"
            | "self_change_coordinate_x"
            | "self_change_coordinate_y"
            | "self_rotate"
            | "self_point_towards"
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
            | "set_timer_state"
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

fn analyze_lists(
    report: &Value,
    workspaces: &[Workspace],
) -> BTreeMap<(usize, String), Vec<String>> {
    let has_mirror = has_mirror_block(workspaces);
    let mut sprite_workspaces = HashSet::new();
    let mut idx = 0;
    collect_sprite_workspace_indices(report, false, &mut idx, &mut sprite_workspaces);

    let mut owners: BTreeMap<String, BTreeSet<(usize, String)>> = BTreeMap::new();
    let mut pinned = BTreeSet::new();

    for (index, workspace) in workspaces.iter().enumerate() {
        let graph = &workspace.graph;
        let mut reachable = HashSet::new();
        for root in graph.roots() {
            collect_tell_body_field(graph, &root, "list", &mut pinned);
            for id in subtree(graph, &root) {
                reachable.insert(id.clone());
                let Some(name) = graph
                    .block(&id)
                    .and_then(|b| b.get("fields"))
                    .and_then(|f| f.get("list"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                if workspace.procedure
                    || graph.kind(&root).starts_with("procedures_")
                    || !matches!(graph.kind(&id), "pure_list_get" | "list_get")
                    || !is_direct_list_input(graph, &id)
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
                .and_then(|f| f.get("list"))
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

    let mut result = BTreeMap::new();
    for ((index, root), lists) in per_root {
        let graph = &workspaces[index].graph;
        if workspaces[index].procedure
            || body_of(graph, &root).is_none()
            || !is_non_concurrent_hat(graph.kind(&root))
            || (has_mirror && sprite_workspaces.contains(&index))
        {
            continue;
        }
        if !lists.is_empty() {
            result.insert((index, root), lists.into_iter().collect());
        }
    }
    result
}

fn written_vars_in_script(graph: &Graph, root: &str) -> HashSet<String> {
    let mut written = HashSet::new();
    for id in subtree(graph, root) {
        if matches!(graph.kind(&id), "variables_set" | "change_variables") {
            let name = graph.field(&id, "variable");
            if !name.is_empty() {
                written.insert(name.to_owned());
            }
        }
    }
    written
}

fn collect_warps_in_chain(graph: &Graph, first: Option<&str>, out: &mut Vec<String>) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let kind = graph.kind(&stmt);
        if kind == "warp" {
            out.push(stmt.clone());
        }
        if !matches!(kind, "tell" | "sync_tell") && is_control_stmt(kind) {
            for edge in graph.edges(&stmt) {
                if matches!(edge.slot(), Slot::Statement(_)) {
                    collect_warps_in_chain(graph, Some(&edge.child), out);
                }
            }
        }
        current = graph.next(&stmt).map(str::to_owned);
    }
}

#[derive(Default)]
struct WarpScan {
    var_reads: BTreeMap<String, usize>,
    var_get_ids: BTreeMap<String, Vec<String>>,
    modified_lists: BTreeSet<String>,
    any_list_modified: bool,
    list_len_in_loop: BTreeSet<String>,
    list_len_ids: BTreeMap<String, Vec<String>>,
}

struct WarpScanner<'a> {
    graph: &'a Graph,
    ro_vars: &'a HashSet<&'a str>,
    cand_lists: &'a HashSet<&'a str>,
    stmt_guard: HashSet<String>,
    expr_guard: HashSet<String>,
    scan: WarpScan,
}

impl WarpScanner<'_> {
    fn scan_expr(&mut self, expr_id: &str, expr_in_loop: bool) -> bool {
        if !self.expr_guard.insert(expr_id.to_owned()) || self.graph.block(expr_id).is_none() {
            return false;
        }
        let kind = self.graph.kind(expr_id);
        if !is_safe_sync_expr(kind) {
            return false;
        }
        if kind == "variables_get" {
            let name = self.graph.field(expr_id, "variable");
            if self.ro_vars.contains(name) {
                *self.scan.var_reads.entry(name.to_owned()).or_default() +=
                    if expr_in_loop { 2 } else { 1 };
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
            if expr_in_loop {
                self.scan.list_len_in_loop.insert(name.to_owned());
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
                    if !self.scan_expr(&edge.child, expr_in_loop) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }

    fn scan_chain(&mut self, first: Option<&str>, in_loop: bool) -> bool {
        let mut current = first.map(str::to_owned);
        while let Some(stmt) = current {
            if !self.stmt_guard.insert(stmt.clone()) || self.graph.block(&stmt).is_none() {
                return false;
            }
            let kind = self.graph.kind(&stmt);
            let has_stmt_slot = self
                .graph
                .edges(&stmt)
                .iter()
                .any(|e| matches!(e.slot(), Slot::Statement(_)));
            if has_stmt_slot {
                if !is_control_stmt(kind) {
                    return false;
                }
            } else if !is_control_stmt(kind) && !is_safe_sync_stmt(kind) {
                return false;
            }

            if let Some(input_name) = list_write_input(kind) {
                match self
                    .graph
                    .input(&stmt, input_name)
                    .and_then(|id| static_list_name(self.graph, id))
                {
                    Some(name) => {
                        self.scan.modified_lists.insert(name.to_owned());
                    }
                    None => {
                        self.scan.any_list_modified = true;
                    }
                }
            }

            let child_in_loop = in_loop || is_loop(kind);
            for edge in self.graph.edges(&stmt) {
                match edge.slot() {
                    Slot::Input(ref input_name) => {
                        let expr_in_loop = in_loop
                            || (kind == "repeat_forever_until" && input_name == "condition")
                            || (kind == "controls_while" && input_name == "BOOL");
                        if !self.scan_expr(&edge.child, expr_in_loop) {
                            return false;
                        }
                    }
                    Slot::Statement(_) => {
                        if !self.scan_chain(Some(&edge.child), child_in_loop) {
                            return false;
                        }
                    }
                    Slot::Next => {}
                    Slot::Unknown => return false,
                }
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

/// 对整份报告跑 warp 循环外提，返回成功外提的只读全局变量与列表长度个数。
pub fn hoist_warp_reads(report: &mut Value) -> usize {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();

    let var_analysis = analyze_vars(report);
    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    let list_by_root = analyze_lists(report, &workspaces);

    let mut roots: BTreeSet<(usize, String)> = BTreeSet::new();
    roots.extend(var_analysis.candidates_by_root.keys().cloned());
    roots.extend(list_by_root.keys().cloned());
    if roots.is_empty() {
        return 0;
    }

    let mut used_names = collect_used_names(&initial, &workspaces);
    let mut next_id = 0;
    let mut hoisted = 0;

    for (index, root) in roots {
        let ro_vars: Vec<String> = match var_analysis.candidates_by_root.get(&(index, root.clone()))
        {
            Some(vars) => {
                let written = written_vars_in_script(&workspaces[index].graph, &root);
                vars.iter()
                    .filter(|v| !written.contains(v.as_str()))
                    .cloned()
                    .collect()
            }
            None => Vec::new(),
        };
        let cand_lists: Vec<String> = list_by_root
            .get(&(index, root.clone()))
            .cloned()
            .unwrap_or_default();
        if ro_vars.is_empty() && cand_lists.is_empty() {
            continue;
        }

        let first = body_head(&workspaces[index].graph, &root);
        let mut warps = Vec::new();
        collect_warps_in_chain(&workspaces[index].graph, first.as_deref(), &mut warps);

        for warp_id in warps {
            let Some(do_head) = workspaces[index]
                .graph
                .statement(&warp_id, "DO")
                .map(str::to_owned)
            else {
                continue;
            };

            let ro_set: HashSet<&str> = ro_vars.iter().map(String::as_str).collect();
            let list_set: HashSet<&str> = cand_lists.iter().map(String::as_str).collect();
            let mut scanner = WarpScanner {
                graph: &workspaces[index].graph,
                ro_vars: &ro_set,
                cand_lists: &list_set,
                stmt_guard: HashSet::new(),
                expr_guard: HashSet::new(),
                scan: WarpScan::default(),
            };
            if !scanner.scan_chain(Some(&do_head), false) {
                continue;
            }
            let scan = scanner.scan;

            let chosen_vars: Vec<String> = ro_vars
                .iter()
                .filter(|v| scan.var_reads.get(*v).copied().unwrap_or(0) >= 2)
                .cloned()
                .collect();
            let chosen_lists: Vec<String> = if scan.any_list_modified {
                Vec::new()
            } else {
                cand_lists
                    .iter()
                    .filter(|l| {
                        scan.list_len_in_loop.contains(*l) && !scan.modified_lists.contains(*l)
                    })
                    .cloned()
                    .collect()
            };
            if chosen_vars.is_empty() && chosen_lists.is_empty() {
                continue;
            }

            let mut trial = workspaces[index].graph.clone();
            let mut new_shadows = Vec::with_capacity(chosen_vars.len() + chosen_lists.len());
            let mut load_stmts = Vec::with_capacity(chosen_vars.len() + chosen_lists.len());

            for var in &chosen_vars {
                let shadow = fresh_hoist_name(&mut used_names, &mut next_id);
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

            for list_name in &chosen_lists {
                let shadow = fresh_hoist_name(&mut used_names, &mut next_id);
                if let Some(ids) = scan.list_len_ids.get(list_name) {
                    for len_id in ids {
                        trial.replace_with_literal(
                            len_id,
                            "variables_get",
                            json!({"variable": shadow}),
                        );
                        if let Some(block) = trial.blocks.get_mut(len_id) {
                            block.remove("is_shadow");
                        }
                    }
                }
                load_stmts.push(build_list_len_load(&mut trial, &shadow, list_name));
                new_shadows.push(shadow);
            }

            let mut after: Option<String> = None;
            for load in &load_stmts {
                match &after {
                    Some(prev) => trial.insert_after(prev, load),
                    None => trial.insert_first(&warp_id, "DO", load),
                }
                after = Some(load.clone());
            }
            if !chosen_lists.is_empty() {
                trial.remove_unreachable();
            }

            // 确认 storage::promote_temporaries 一定能把所有影子变量提升成脚本变量。
            let saved = std::mem::replace(&mut workspaces[index].graph, trial);
            let promotable = promotable_variables(&initial, &workspaces);
            if new_shadows.iter().all(|s| promotable.contains(s)) {
                hoisted += new_shadows.len();
            } else {
                workspaces[index].graph = saved;
            }
        }
    }

    if hoisted > 0 {
        write_back(report, &mut workspaces.iter_mut());
    }
    hoisted
}
