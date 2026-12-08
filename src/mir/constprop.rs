//! 常量传播与无用存储删除。
//!
//! 1. 常量传播（[`propagate_constants`]）：编译器临时变量（名字匹配
//!    [`super::storage::LOCAL_PREFIXES`]，且不在 `initialValues` 里）在单个事件脚本里
//!    只被赋值一次、赋的是字面量（`math_number` / `text` / `logic_boolean`），并且整个
//!    报告中所有读都在这次赋值之后、在同一脚本内、且在结构上由这次赋值支配时，
//!    把读原地替换成字面量。用户变量和 `__` 开头的库变量绝不处理。
//! 2. 无用存储删除（[`eliminate_dead_stores`]）：编译器临时变量被赋值但整个报告里再也
//!    没有任何读或其它引用（`variables_get` / `change_variables` / 其他积木），且赋值的
//!    表达式树无副作用、不会让出、不含自制积木调用时，删除这条赋值语句，并迭代清理因此
//!    变成无用的上游临时赋值。
use super::storage::{
    Body, LOCAL_PREFIXES, Workspace, body_of, collect, is_descriptor, write_back,
};
use super::{Graph, Slot};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Default)]
struct Uses {
    sets: Vec<(usize, String)>,
    gets: Vec<(usize, String)>,
    other: usize,
}

#[derive(Clone, Debug)]
struct LiteralValue {
    kind: &'static str,
    fields: Value,
}

fn is_compiler_local(name: &str, initial: &BTreeSet<String>) -> bool {
    !name.is_empty()
        && LOCAL_PREFIXES.iter().any(|p| name.starts_with(p))
        && !initial.contains(name)
        && !is_descriptor(name)
}

fn record_var_use(graph: &Graph, ws_idx: usize, id: &str, uses: &mut BTreeMap<String, Uses>) {
    let kind = graph.kind(id);
    if matches!(kind, "script_variables_value" | "script_variables_param") {
        let name = graph.field(id, "TEXT");
        if !name.is_empty() {
            uses.entry(name.to_owned()).or_default().other += 1;
        }
        return;
    }
    let Some(name) = graph
        .block(id)
        .and_then(|b| b.get("fields"))
        .and_then(|f| f.get("variable"))
        .and_then(Value::as_str)
    else {
        return;
    };
    let entry = uses.entry(name.to_owned()).or_default();
    match kind {
        "variables_set" => entry.sets.push((ws_idx, id.to_owned())),
        "variables_get" => entry.gets.push((ws_idx, id.to_owned())),
        _ => entry.other += 1,
    }
}

fn extract_literal(graph: &Graph, id: &str) -> Option<LiteralValue> {
    if !graph.edges(id).is_empty() {
        return None;
    }
    match graph.kind(id) {
        "math_number" => {
            let value = graph.block(id)?.get("fields")?.get("NUM")?;
            let n = value
                .as_f64()
                .or_else(|| value.as_str()?.trim().parse().ok())?;
            n.is_finite().then(|| LiteralValue {
                kind: "math_number",
                fields: json!({"NUM": value}),
            })
        }
        "text" => {
            let text = graph.block(id)?.get("fields")?.get("TEXT")?.as_str()?;
            Some(LiteralValue {
                kind: "text",
                fields: json!({"TEXT": text}),
            })
        }
        "logic_boolean" => {
            let b = match graph.field(id, "BOOL").to_ascii_lowercase().as_str() {
                "true" => "true",
                "false" => "false",
                _ => return None,
            };
            Some(LiteralValue {
                kind: "logic_boolean",
                fields: json!({"BOOL": b}),
            })
        }
        _ => None,
    }
}

struct Candidate {
    name: String,
    set_id: String,
    literal: LiteralValue,
    expected_gets: usize,
}

#[derive(Default)]
struct WalkState {
    visited_sets: HashSet<String>,
    visited_gets: HashMap<String, Vec<String>>,
    unsafe_vars: HashSet<String>,
}

fn scan_expr(
    graph: &Graph,
    expr: &str,
    candidates: &HashMap<String, &Candidate>,
    seen_sets: &BTreeSet<String>,
    state: &mut WalkState,
) {
    let mut pending = vec![(expr.to_owned(), false)];
    let mut visited = HashSet::new();
    while let Some((id, tainted)) = pending.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        if graph.kind(&id) == "variables_get" {
            let name = graph.field(&id, "variable");
            if candidates.contains_key(name) {
                if tainted || !seen_sets.contains(name) {
                    state.unsafe_vars.insert(name.to_owned());
                } else {
                    state
                        .visited_gets
                        .entry(name.to_owned())
                        .or_default()
                        .push(id.clone());
                }
            }
        }
        for edge in graph.edges(&id) {
            let child_tainted = tainted || !matches!(edge.slot(), Slot::Input(_));
            pending.push((edge.child.clone(), child_tainted));
        }
    }
}

fn walk_chain(
    graph: &Graph,
    first: Option<&str>,
    candidates: &HashMap<String, &Candidate>,
    set_to_var: &HashMap<String, String>,
    seen_sets: &mut BTreeSet<String>,
    state: &mut WalkState,
) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) || graph.block(&stmt).is_none() {
            break;
        }
        let mut slot_heads = Vec::new();
        let mut next = None;
        let mut has_unknown = false;
        for edge in graph.edges(&stmt) {
            match edge.slot() {
                Slot::Input(_) => scan_expr(graph, &edge.child, candidates, seen_sets, state),
                Slot::Statement(_) => slot_heads.push(edge.child.clone()),
                Slot::Next => next = Some(edge.child.clone()),
                Slot::Unknown => has_unknown = true,
            }
        }
        if has_unknown {
            // 结构存在未知槽位时，保守起见后续链条不再认定为安全支配。
            seen_sets.clear();
            break;
        }
        if let Some(var_name) = set_to_var.get(&stmt) {
            if slot_heads.is_empty() {
                state.visited_sets.insert(stmt.clone());
                seen_sets.insert(var_name.clone());
            } else {
                state.unsafe_vars.insert(var_name.clone());
            }
        }
        for head in slot_heads {
            let mut inner_seen = seen_sets.clone();
            walk_chain(
                graph,
                Some(&head),
                candidates,
                set_to_var,
                &mut inner_seen,
                state,
            );
        }
        current = next;
    }
}

/// 常量传播：将只赋一次字面量、且所有读均在同脚本内安全受其支配的编译器临时变量读
/// 替换为该字面量，返回替换的读取积木个数。
pub fn propagate_constants(report: &mut Value) -> usize {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let mut workspaces: Vec<Workspace> = Vec::new();
    collect(report, false, &mut workspaces);

    let mut uses: BTreeMap<String, Uses> = BTreeMap::new();
    for (index, workspace) in workspaces.iter().enumerate() {
        let graph = &workspace.graph;
        for id in graph.ids() {
            record_var_use(graph, index, &id, &mut uses);
        }
    }

    let mut per_ws: BTreeMap<usize, Vec<Candidate>> = BTreeMap::new();
    for (name, u) in &uses {
        if !is_compiler_local(name, &initial)
            || u.other != 0
            || u.sets.len() != 1
            || u.gets.is_empty()
        {
            continue;
        }
        let (ws_idx, ref set_id) = u.sets[0];
        if workspaces[ws_idx].procedure || u.gets.iter().any(|(g_ws, _)| *g_ws != ws_idx) {
            continue;
        }
        let graph = &workspaces[ws_idx].graph;
        if graph.incoming(set_id).is_none() {
            continue;
        }
        let Some(rhs) = graph.input(set_id, "value") else {
            continue;
        };
        let Some(lit) = extract_literal(graph, rhs) else {
            continue;
        };
        per_ws.entry(ws_idx).or_default().push(Candidate {
            name: name.clone(),
            set_id: set_id.clone(),
            literal: lit,
            expected_gets: u.gets.len(),
        });
    }

    let mut propagated = 0;
    for (ws_idx, candidates_list) in per_ws {
        let graph = &mut workspaces[ws_idx].graph;
        let candidates: HashMap<String, &Candidate> = candidates_list
            .iter()
            .map(|c| (c.name.clone(), c))
            .collect();
        let set_to_var: HashMap<String, String> = candidates_list
            .iter()
            .map(|c| (c.set_id.clone(), c.name.clone()))
            .collect();

        let mut replacements: Vec<(String, LiteralValue)> = Vec::new();
        for root in graph.roots() {
            if graph.kind(&root).starts_with("procedures_") {
                continue;
            }
            let Some(body) = body_of(graph, &root) else {
                continue;
            };
            let first = match body {
                Body::Next => graph.next(&root).map(str::to_owned),
                Body::Slot(slot) => graph.statement(&root, &slot).map(str::to_owned),
            };
            let mut seen_sets = BTreeSet::new();
            let mut state = WalkState::default();
            walk_chain(
                graph,
                first.as_deref(),
                &candidates,
                &set_to_var,
                &mut seen_sets,
                &mut state,
            );
            let root_var = graph.field(&root, "variable");
            for c in &candidates_list {
                if c.name == root_var
                    || state.unsafe_vars.contains(&c.name)
                    || !state.visited_sets.contains(&c.set_id)
                {
                    continue;
                }
                let Some(gets) = state.visited_gets.get(&c.name) else {
                    continue;
                };
                if gets.len() != c.expected_gets {
                    continue;
                }
                for get_id in gets {
                    replacements.push((get_id.clone(), c.literal.clone()));
                }
            }
        }

        for (get_id, lit) in replacements {
            graph.replace_with_literal(&get_id, lit.kind, lit.fields);
            if let Some(block) = graph.blocks.get_mut(&get_id) {
                block.remove("is_shadow");
            }
            propagated += 1;
        }
    }

    if propagated > 0 {
        write_back(report, &mut workspaces.iter_mut());
    }
    propagated
}

fn is_call(kind: &str) -> bool {
    kind.starts_with("procedures_2_call")
}

/// 可安全消除的无副作用表达式积木（不修改状态、不让出、不调用自制积木）。
fn pure_kind(kind: &str) -> bool {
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
            | "text_contain"
            | "convert_type"
            | "isNaN"
            | "isFinite"
            | "variables_get"
            | "script_variables_value"
            | "traverse_number_value"
            | "procedures_2_parameter"
            | "pure_list_get"
            | "list_get"
            | "list_item"
            | "list_length"
            | "list_index_of"
            | "list_is_exist"
    )
}

fn pure_expression(graph: &Graph, root: &str) -> bool {
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        let kind = graph.kind(&id);
        if graph.block(&id).is_none() || is_call(kind) || !pure_kind(kind) {
            return false;
        }
        for edge in graph.edges(&id) {
            match edge.slot() {
                Slot::Input(_) => pending.push(edge.child.clone()),
                _ => return false,
            }
        }
    }
    true
}

/// 无用存储删除：删除对无读、无其他引用的编译器临时变量且右侧无副作用的 `variables_set`，
/// 迭代执行直到不再变化，返回删除的赋值语句个数。
pub fn eliminate_dead_stores(report: &mut Value) -> usize {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let mut workspaces: Vec<Workspace> = Vec::new();
    collect(report, false, &mut workspaces);

    let mut total_removed = 0;
    loop {
        let mut uses: BTreeMap<String, Uses> = BTreeMap::new();
        for (index, workspace) in workspaces.iter().enumerate() {
            let graph = &workspace.graph;
            for id in graph.ids() {
                record_var_use(graph, index, &id, &mut uses);
            }
        }

        let mut per_ws: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for (name, u) in &uses {
            if !is_compiler_local(name, &initial)
                || u.other != 0
                || !u.gets.is_empty()
                || u.sets.is_empty()
            {
                continue;
            }
            for (ws_idx, set_id) in &u.sets {
                per_ws.entry(*ws_idx).or_default().push(set_id.clone());
            }
        }

        let mut removed_round = 0;
        for (ws_idx, set_ids) in per_ws {
            let graph = &mut workspaces[ws_idx].graph;
            let mut ws_removed = 0;
            for set_id in set_ids {
                if graph.block(&set_id).is_none() || graph.incoming(&set_id).is_none() {
                    continue;
                }
                let known = graph.edges(&set_id).iter().all(|e| match e.slot() {
                    Slot::Next => true,
                    Slot::Input(name) => name == "value",
                    _ => false,
                });
                if !known {
                    continue;
                }
                let Some(rhs) = graph.input(&set_id, "value").map(str::to_owned) else {
                    continue;
                };
                if !pure_expression(graph, &rhs) {
                    continue;
                }
                if graph.splice_statement(&set_id, None) {
                    ws_removed += 1;
                }
            }
            if ws_removed > 0 {
                graph.remove_unreachable();
                removed_round += ws_removed;
            }
        }

        if removed_round == 0 {
            break;
        }
        total_removed += removed_round;
    }

    if total_removed > 0 {
        write_back(report, &mut workspaces.iter_mut());
    }
    total_removed
}
