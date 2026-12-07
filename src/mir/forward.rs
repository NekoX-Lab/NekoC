//! 单次使用的临时变量前推：`T = E; 下一句(…T…)` 改成 `下一句(…E…)`。
//!
//! 前端把 TS 局部变量编成变量赋值，很多只在紧接着的一句里读一次（例如
//! `const v = grid[i]; const c = clamp(v, 2, 6);`）。把 `E` 直接放到读的位置，可以省掉一次
//! 写和一次读；变量本身也不再需要。只在下面这些条件全部满足时改写，保证 `E` 求值时
//! 看到的状态和原来一样、也只求值一次：
//!
//! - `T` 是前端生成的局部变量名（[`super::storage::LOCAL_PREFIXES`]），没有初始值；整个作品里
//!   恰好一次赋值、一次读，没有任何其他积木引用它，且两者在同一个工作区；
//! - `E` 只由无副作用、不会让出的表达式积木组成（字面量、算术、比较、逻辑、文本、变量和
//!   列表读取），没有调用；
//! - 读出现在赋值的**下一句**的输入里，从读到这句之间只经过值输入（不进入语句槽），
//!   且这句不是循环、等待这类会重复求值输入的积木；
//! - 这句的输入里除了读所在的那条路径上的调用（它们在参数求值之后才执行），没有别的
//!   自制积木调用，所以在 `E` 被求值前不会有代码改动它读到的变量或列表。
//!
//! 列表赋值在官方运行时里是引用（`b = a` 后改 `b` 会改到 `a`，已实测），前推不改变别名关系。
use super::storage::{LOCAL_PREFIXES, Workspace, collect, is_descriptor, write_back};
use super::{Graph, Slot};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// 可以前推的表达式积木：求值没有副作用、不让出、不调用自制积木。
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
            | "logic_compare"
            | "logic_operation"
            | "logic_negate"
            | "logic_boolean"
            | "text"
            | "text_join"
            | "text_length"
            | "variables_get"
            | "script_variables_value"
            | "traverse_number_value"
            | "procedures_2_parameter"
            | "list_item"
            | "list_length"
    )
}

/// 输入只求值一次、按顺序求值后才执行自身的语句积木。
fn single_evaluation_statement(kind: &str) -> bool {
    matches!(
        kind,
        "variables_set"
            | "change_variables"
            | "list_append"
            | "list_insert_value"
            | "replace_list_item"
            | "delete_list_item"
            | "controls_if"
            | "procedures_2_callnoreturn"
    )
}

fn is_call(kind: &str) -> bool {
    kind.starts_with("procedures_2_call")
}

/// 表达式子树全部由纯积木组成，且不含语句槽。
fn pure_expression(graph: &Graph, root: &str) -> bool {
    let mut pending = vec![root.to_owned()];
    while let Some(id) = pending.pop() {
        if !pure_kind(graph.kind(&id)) {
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

/// 子积木到 (父积木, 位置) 的反向索引。
fn parents(graph: &Graph) -> HashMap<String, (String, Slot)> {
    let mut map = HashMap::new();
    for id in graph.ids() {
        for edge in graph.edges(&id) {
            map.insert(edge.child.clone(), (id.clone(), edge.slot()));
        }
    }
    map
}

/// 读 `get` 是否在语句 `stmt` 的值输入里，且 `stmt` 的输入里除了 `get` 的祖先没有别的调用。
fn safe_use(
    graph: &Graph,
    parent_of: &HashMap<String, (String, Slot)>,
    stmt: &str,
    get: &str,
) -> bool {
    if !single_evaluation_statement(graph.kind(stmt)) {
        return false;
    }
    let mut ancestors = BTreeSet::new();
    let mut current = get.to_owned();
    loop {
        let Some((parent, slot)) = parent_of.get(&current) else {
            return false;
        };
        if !matches!(slot, Slot::Input(_)) {
            return false;
        }
        if parent == stmt {
            break;
        }
        ancestors.insert(parent.clone());
        current = parent.clone();
    }
    // 这句的值输入里，读所在路径以外的调用都可能在读之前执行。
    let mut pending: Vec<String> = graph
        .edges(stmt)
        .iter()
        .filter(|e| matches!(e.slot(), Slot::Input(_)))
        .map(|e| e.child.clone())
        .collect();
    while let Some(id) = pending.pop() {
        if is_call(graph.kind(&id)) && !ancestors.contains(&id) {
            return false;
        }
        for edge in graph.edges(&id) {
            if matches!(edge.slot(), Slot::Input(_)) {
                pending.push(edge.child.clone());
            }
        }
    }
    true
}

#[derive(Default)]
struct Uses {
    sets: Vec<(usize, String)>,
    gets: Vec<(usize, String)>,
    other: usize,
}

pub fn forward_single_use(report: &mut Value) -> usize {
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
            let Some(name) = graph
                .block(&id)
                .and_then(|b| b.get("fields"))
                .and_then(|f| f.get("variable"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let entry = uses.entry(name.to_owned()).or_default();
            match graph.kind(&id) {
                "variables_set" => entry.sets.push((index, id.clone())),
                "variables_get" => entry.gets.push((index, id.clone())),
                _ => entry.other += 1,
            }
        }
    }

    let mut per_workspace: BTreeMap<usize, Vec<(String, String)>> = BTreeMap::new();
    for (name, u) in &uses {
        if !LOCAL_PREFIXES.iter().any(|p| name.starts_with(p))
            || initial.contains(name)
            || is_descriptor(name)
            || u.other != 0
            || u.sets.len() != 1
            || u.gets.len() != 1
            || u.sets[0].0 != u.gets[0].0
        {
            continue;
        }
        per_workspace
            .entry(u.sets[0].0)
            .or_default()
            .push((u.sets[0].1.clone(), u.gets[0].1.clone()));
    }

    let mut forwarded = 0;
    for (index, candidates) in per_workspace {
        let graph = &mut workspaces[index].graph;
        let mut parent_of = parents(graph);
        for (set, get) in candidates {
            let Some(value) = graph.input(&set, "value").map(str::to_owned) else {
                continue;
            };
            let Some(stmt) = graph.next(&set).map(str::to_owned) else {
                continue;
            };
            if !pure_expression(graph, &value) || !safe_use(graph, &parent_of, &stmt, &get) {
                continue;
            }
            let Some((get_parent, slot)) = parent_of.get(&get).cloned() else {
                continue;
            };
            // 改动前确认要动的边都在，避免改到一半。
            if graph.incoming(&set).is_none()
                || !graph.edges(&get_parent).iter().any(|e| e.child == get)
            {
                continue;
            }
            // 先从赋值上摘下 E，再把读换成 E，最后去掉赋值语句（后继接到它原来的位置）。
            graph.detach(&set, &value);
            graph.redirect(&get_parent, &get, &value);
            graph.splice_statement(&set, None);
            parent_of.insert(value.clone(), (get_parent, slot));
            if let Some((parent, index)) = graph.incoming(&stmt) {
                let slot = graph.edges(&parent)[index].slot();
                parent_of.insert(stmt.clone(), (parent, slot));
            }
            forwarded += 1;
        }
        graph.remove_unreachable();
    }

    write_back(report, &mut workspaces.iter_mut());
    forwarded
}
