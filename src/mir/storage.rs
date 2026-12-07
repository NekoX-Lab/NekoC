//! 存储类分配：把编译器生成的临时变量从全局变量改成官方脚本变量。
//!
//! 官方 Kitten N 运行时每写一次全局变量都会同步发一次 `variable_update` 事件，
//! 单次约 7.4 µs；脚本变量写入测不出开销，读也便宜约 4 倍（见
//! docs/compiler-ir-design.md）。脚本变量按名字存在解释器里：同一脚本调用的自制积木
//! 共享同一份，不跨脚本，也不按递归层隔离。因此只改写满足以下全部条件的变量：
//!
//! - 名字是前端为 TS 局部变量和循环临时值生成的（见 [`LOCAL_PREFIXES`]），且不是有初始值的
//!   顶层变量。库或用户写的 `__xxx` 模块级变量是真正的全局状态（克隆体之间共享），不改；
//! - 只在一个事件脚本里被读写，过程定义和其他脚本都没有引用；
//! - 除读写和增减外，没有别的积木引用它（例如显示/隐藏变量）；
//! - 每次读（包括“增加”）之前，在结构上一定已经写过：赋值只对同一语句链里后面的
//!   语句和嵌套在里面的语句生效，分支、循环体内部的赋值不向外传播。
use super::{Graph, Slot};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const SCRIPT_VARIABLE_TYPE: &str = "NEKO_SCRIPT_VARIABLE_TYPE-957f2554-87af";
/// 前端生成的、语义上是局部的变量名前缀：块级/函数局部变量重命名、for 循环变量和
/// for…of 的下标与源列表、空值处理和解构的临时值。语义上每次执行各有一份，原来放在
/// 全局变量里时克隆体之间反而会互相干扰。
pub const LOCAL_PREFIXES: &[&str] = &[
    "__nekoc_ts_",
    "__for_local_",
    "__for_of_",
    "__nekocNil",
    "__nekocDestructure_",
];

/// 官方脚本变量声明积木一次最多 20 个名字。
const MAX_PER_DECLARATION: usize = 20;

/// 变量字段里的脚本变量描述符（官方序列化格式，是 JSON 字符串）。
pub fn descriptor(name: &str) -> String {
    json!({"name": name, "type": SCRIPT_VARIABLE_TYPE}).to_string()
}

pub fn is_descriptor(field: &str) -> bool {
    field.starts_with('{') && field.contains(SCRIPT_VARIABLE_TYPE)
}

fn is_access(kind: &str) -> bool {
    matches!(kind, "variables_get" | "variables_set" | "change_variables")
}

/// 一个工作区在报告里的位置和角色。
pub(super) struct Workspace {
    pub(super) graph: Graph,
    pub(super) procedure: bool,
}

/// 报告里所有工作区，按固定的遍历顺序；`procedure` 表示属于自制积木定义。
pub(super) fn collect(value: &Value, procedure: bool, out: &mut Vec<Workspace>) {
    match value {
        Value::Object(map) => {
            if let Some(graph) = map.get("workspaceData").and_then(Graph::lift) {
                out.push(Workspace { graph, procedure });
            }
            for (key, child) in map {
                if key != "workspaceData" {
                    collect(child, procedure || key == "procedures", out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect(v, procedure, out)),
        _ => {}
    }
}

pub(super) fn write_back(value: &mut Value, graphs: &mut std::slice::IterMut<'_, Workspace>) {
    match value {
        Value::Object(map) => {
            if let Some(data) = map.get_mut("workspaceData")
                && Graph::lift(data).is_some()
            {
                let workspace = graphs.next().expect("workspace count changed");
                *data = workspace.graph.lower(data);
            }
            for (key, child) in map.iter_mut() {
                if key != "workspaceData" {
                    write_back(child, graphs);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| write_back(v, graphs)),
        _ => {}
    }
}

/// `root` 子树里的所有积木。
pub(super) fn subtree(graph: &Graph, root: &str) -> Vec<String> {
    let mut seen = Vec::new();
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        pending.extend(graph.edges(&id).iter().map(|e| e.child.clone()));
        seen.push(id);
    }
    seen
}

/// 表达式子树（不进入语句槽）里读到的变量名。
fn reads_in_expression(graph: &Graph, expr: &str, out: &mut Vec<String>) {
    let mut pending = vec![expr.to_owned()];
    while let Some(id) = pending.pop() {
        if graph.kind(&id) == "variables_get" {
            out.push(graph.field(&id, "variable").to_owned());
        }
        for edge in graph.edges(&id) {
            if matches!(edge.slot(), Slot::Input(_)) {
                pending.push(edge.child.clone());
            }
        }
    }
}

/// 结构化的确定赋值检查：返回在“可能未赋值时被读”的候选变量。
fn unassigned_reads(
    graph: &Graph,
    first: Option<&str>,
    candidates: &BTreeSet<String>,
    assigned: &mut BTreeSet<String>,
    bad: &mut BTreeSet<String>,
) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let mut reads = Vec::new();
        for edge in graph.edges(&stmt) {
            if matches!(edge.slot(), Slot::Input(_)) {
                reads_in_expression(graph, &edge.child, &mut reads);
            }
        }
        let kind = graph.kind(&stmt);
        let target = graph.field(&stmt, "variable").to_owned();
        if kind == "change_variables" {
            reads.push(target.clone());
        }
        for name in reads {
            if candidates.contains(&name) && !assigned.contains(&name) {
                bad.insert(name);
            }
        }
        for edge in graph.edges(&stmt) {
            if matches!(edge.slot(), Slot::Statement(_)) {
                unassigned_reads(
                    graph,
                    Some(&edge.child),
                    candidates,
                    &mut assigned.clone(),
                    bad,
                );
            }
        }
        if kind == "variables_set" && candidates.contains(&target) {
            assigned.insert(target);
        }
        current = graph.next(&stmt).map(str::to_owned);
    }
}

/// 脚本体从哪里开始：帽子积木的 `next`，或者（像广播接收帽子那样）它唯一的语句槽。
/// 两者都有或有多个语句槽时返回 None，不改写这个脚本。
pub(super) enum Body {
    Next,
    Slot(String),
}

pub(super) fn body_of(graph: &Graph, root: &str) -> Option<Body> {
    let slots: Vec<String> = graph
        .edges(root)
        .iter()
        .filter_map(|e| match e.slot() {
            Slot::Statement(name) => Some(name),
            _ => None,
        })
        .collect();
    match (slots.as_slice(), graph.next(root)) {
        ([], _) => Some(Body::Next),
        ([slot], None) => Some(Body::Slot(slot.clone())),
        _ => None,
    }
}

fn declare(graph: &mut Graph, root: &str, body: &Body, names: &[String]) {
    let mut after: Option<String> = None;
    for chunk in names.chunks(MAX_PER_DECLARATION) {
        let id = graph.fresh_id("kn-script-vars-");
        let args: String = (0..chunk.len())
            .map(|i| format!("<arg name=\"PARAMS{i}\"></arg>"))
            .collect();
        let mut block = Map::new();
        block.insert("type".into(), json!("script_variables"));
        block.insert("parent_id".into(), json!(root));
        block.insert(
            "mutation".into(),
            json!(format!(
                "<mutation xmlns=\"http://www.w3.org/1999/xhtml\" items=\"{}\">{args}</mutation>",
                chunk.len()
            )),
        );
        graph.add_block(&id, block);
        for (i, name) in chunk.iter().enumerate() {
            let param = graph.fresh_id(&format!("{id}-p"));
            let mut block = Map::new();
            block.insert("type".into(), json!("script_variables_param"));
            block.insert("parent_id".into(), json!(id));
            block.insert("fields".into(), json!({"TEXT": name}));
            block.insert("is_output".into(), json!(true));
            graph.add_block(&param, block);
            graph.connect_input(&id, &param, &format!("PARAMS{i}"));
        }
        match (&after, body) {
            (Some(previous), _) => graph.insert_after(previous, &id),
            (None, Body::Next) => graph.insert_after(root, &id),
            (None, Body::Slot(slot)) => graph.insert_first(root, slot, &id),
        }
        after = Some(id);
    }
}

fn promotable_by_root(
    initial: &BTreeSet<String>,
    workspaces: &[Workspace],
) -> BTreeMap<(usize, String), Vec<String>> {
    // 每个变量名出现在哪些 (工作区, 脚本) 里；被非读写积木引用的直接排除。
    let mut owners: BTreeMap<String, BTreeSet<(usize, String)>> = BTreeMap::new();
    let mut pinned = BTreeSet::new();
    for (index, workspace) in workspaces.iter().enumerate() {
        let graph = &workspace.graph;
        for root in graph.roots() {
            for id in subtree(graph, &root) {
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
    }

    // 按脚本分组候选变量。
    let mut per_root: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();
    for (name, places) in &owners {
        if !LOCAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
            || initial.contains(name)
            || pinned.contains(name)
            || is_descriptor(name)
            || places.len() != 1
        {
            continue;
        }
        let place = places.iter().next().unwrap().clone();
        per_root.entry(place).or_default().insert(name.clone());
    }

    let mut result = BTreeMap::new();
    for ((index, root), candidates) in per_root {
        let graph = &workspaces[index].graph;
        if body_of(graph, &root).is_none() {
            continue;
        }
        let mut bad = BTreeSet::new();
        // 声明插在根积木之后（或它的语句槽开头），根积木自己引用的变量不能改。
        bad.insert(graph.field(&root, "variable").to_owned());
        // 从根积木本身开始检查：它的输入、语句槽和后继都要覆盖到。
        unassigned_reads(
            graph,
            Some(&root),
            &candidates,
            &mut BTreeSet::new(),
            &mut bad,
        );
        let chosen: Vec<String> = candidates.difference(&bad).cloned().collect();
        if !chosen.is_empty() {
            result.insert((index, root), chosen);
        }
    }
    result
}

/// 即将被提升为脚本变量的编译器临时变量名集合。
pub(super) fn promotable_variables(
    initial: &BTreeSet<String>,
    workspaces: &[Workspace],
) -> BTreeSet<String> {
    promotable_by_root(initial, workspaces)
        .into_values()
        .flatten()
        .collect()
}

/// 对整份报告做存储类分配，返回改成脚本变量的变量数。
pub fn promote_temporaries(report: &mut Value) -> usize {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);

    let chosen_by_root = promotable_by_root(&initial, &workspaces);
    let mut promoted = 0;
    for ((index, root), chosen) in chosen_by_root {
        let graph = &mut workspaces[index].graph;
        let Some(body) = body_of(graph, &root) else {
            continue;
        };
        let chosen_set: BTreeSet<&str> = chosen.iter().map(String::as_str).collect();
        for id in subtree(graph, &root) {
            let name = graph.field(&id, "variable").to_owned();
            if !chosen_set.contains(name.as_str()) {
                continue;
            }
            let block = graph.blocks.get_mut(&id).unwrap();
            if block.get("type") == Some(&json!("variables_get")) {
                block.insert("type".into(), json!("script_variables_value"));
                block.insert("fields".into(), json!({"TEXT": name}));
            } else if let Some(fields) = block.get_mut("fields").and_then(Value::as_object_mut) {
                // 只换变量字段，保留增减方向等其他字段。
                fields.insert("variable".into(), json!(descriptor(&name)));
            }
        }
        declare(graph, &root, &body, &chosen);
        promoted += chosen.len();
    }

    write_back(report, &mut workspaces.iter_mut());
    promoted
}
