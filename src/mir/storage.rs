//! 存储类分配：把编译器生成的临时变量从全局变量改成官方脚本变量。
//!
//! 官方 Kitten N 运行时每写一次全局变量都会同步发一次 `variable_update` 事件，
//! 单次约 7.4 µs；脚本变量写入测不出开销，读也便宜约 4 倍（见
//! docs/compiler-ir-design.md）。脚本变量按名字存在解释器里：同一脚本调用的自制积木
//! 共享同一份，不跨脚本，也不按递归层隔离。因此只改写满足以下全部条件的变量：
//!
//! - 名字是前端为 TS 局部变量和循环临时值生成的（见 [`LOCAL_PREFIXES`]），且不是有初始值的
//!   顶层变量。库或用户写的 `__xxx` 模块级变量是真正的全局状态（克隆体之间共享），不改；
//! - 只在一个事件脚本里被读写，或者只在一个非并发启动脚本及其独占的非递归被调过程
//!   （`P(S)`）内被读写，且没有其他脚本、非独占/递归过程、`tell` 体或不可达积木引用；
//! - 除读写和增减外，没有别的积木引用它（例如显示/隐藏变量）；
//! - 每次读（包括“增加”）之前，在结构上一定已经写过：赋值只对同一语句链里后面的
//!   语句和嵌套在里面的语句生效，分支、循环体内部的赋值不向外传播。
use super::{Graph, Slot};
use crate::runtime::helpers::attr_value;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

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
    pub(super) sprite: bool,
    pub(super) proc_id: Option<String>,
}

fn collect_inner(value: &Value, procedure: bool, sprite: bool, out: &mut Vec<Workspace>) {
    match value {
        Value::Object(map) => {
            if let Some(graph) = map.get("workspaceData").and_then(Graph::lift) {
                let proc_id = if procedure {
                    map.get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .or_else(|| {
                            let roots = graph.roots();
                            (roots.len() == 1
                                && graph.kind(&roots[0]).starts_with("procedures_2_def"))
                            .then(|| graph.field(&roots[0], "NAME").to_owned())
                            .filter(|s| !s.is_empty())
                        })
                } else {
                    None
                };
                out.push(Workspace {
                    graph,
                    procedure,
                    sprite,
                    proc_id,
                });
            }
            for (key, child) in map {
                if key != "workspaceData" {
                    collect_inner(
                        child,
                        procedure || key == "procedures",
                        sprite || key == "sprites",
                        out,
                    );
                }
            }
        }
        Value::Array(items) => items
            .iter()
            .for_each(|v| collect_inner(v, procedure, sprite, out)),
        _ => {}
    }
}

/// 报告里所有工作区，按固定的遍历顺序；`procedure` 表示属于自制积木定义。
pub(super) fn collect(value: &Value, procedure: bool, out: &mut Vec<Workspace>) {
    let first = out.len();
    collect_inner(value, procedure, false, out);
    // A named cloud read can see remote state, and even two equal writes
    // have observable effects. Hide only those accesses from optimizations
    // for ordinary variables/lists, including in procedures and sprites.
    let protected: BTreeSet<_> = value
        .get("cloudData")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v["name"].as_str())
        .collect();
    if !protected.is_empty() {
        for workspace in &mut out[first..] {
            let graph = &mut workspace.graph;
            for (id, block) in &graph.blocks {
                let Some(fields) = block.get("fields").and_then(Value::as_object) else {
                    continue;
                };
                if ["variable", "list"].iter().any(|key| {
                    fields
                        .get(*key)
                        .and_then(Value::as_str)
                        .is_some_and(|s| protected.contains(s))
                }) {
                    graph.external_accesses.insert(id.clone());
                }
            }
        }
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

pub(super) fn is_non_concurrent_hat(kind: &str) -> bool {
    kind == "on_running_group_activated"
}

pub(super) fn call_target<'a>(graph: &'a Graph, id: &str) -> Option<&'a str> {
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

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Caller {
    Script(usize, String),
    Proc(String),
    External,
}

/// 跨工作区过程调用图分析：识别每个非并发启动脚本 `S` 独占、非递归的被调过程集合 `P(S)`。
pub(super) struct ExclusiveProcs {
    pub(super) valid_procs: BTreeMap<String, (usize, String)>,
    invalid_procs: HashSet<String>,
    pub(super) proc_callees: HashMap<String, BTreeSet<String>>,
    script_callees: HashMap<(usize, String), BTreeSet<String>>,
    proc_callers: HashMap<String, BTreeSet<Caller>>,
    recursive_procs: HashSet<String>,
}

impl ExclusiveProcs {
    pub(super) fn build(workspaces: &[Workspace]) -> Self {
        let mut valid_procs: BTreeMap<String, (usize, String)> = BTreeMap::new();
        let mut invalid_procs = HashSet::new();
        for (ws_idx, ws) in workspaces.iter().enumerate() {
            if !ws.procedure {
                continue;
            }
            let roots = ws.graph.roots();
            let valid_root = roots.len() == 1
                && ws.graph.kind(&roots[0]).starts_with("procedures_2_def")
                && body_of(&ws.graph, &roots[0]).is_some()
                && ws
                    .graph
                    .edges(&roots[0])
                    .iter()
                    .all(|e| matches!(e.slot(), Slot::Input(_) | Slot::Statement(_)));
            if let Some(pid) = ws.proc_id.as_ref().filter(|s| !s.is_empty()) {
                if valid_root && !invalid_procs.contains(pid) {
                    if valid_procs.contains_key(pid) {
                        valid_procs.remove(pid);
                        invalid_procs.insert(pid.clone());
                    } else {
                        valid_procs.insert(pid.clone(), (ws_idx, roots[0].clone()));
                    }
                } else {
                    valid_procs.remove(pid);
                    invalid_procs.insert(pid.clone());
                }
            }
        }

        let mut proc_callees: HashMap<String, BTreeSet<String>> = HashMap::new();
        let mut script_callees: HashMap<(usize, String), BTreeSet<String>> = HashMap::new();
        let mut proc_callers: HashMap<String, BTreeSet<Caller>> = HashMap::new();

        for (ws_idx, ws) in workspaces.iter().enumerate() {
            let graph = &ws.graph;
            let valid_proc_here = ws.procedure.then(|| {
                ws.proc_id.as_ref().and_then(|pid| {
                    valid_procs
                        .get(pid)
                        .filter(|(idx, _)| *idx == ws_idx)
                        .map(|(_, root)| (pid.clone(), root.clone()))
                })
            });
            let valid_proc_here = valid_proc_here.flatten();
            let mut reachable = HashSet::new();

            for root in graph.roots() {
                let mut stack = vec![(root.clone(), false)];
                let mut visited = HashSet::new();
                while let Some((id, in_tell)) = stack.pop() {
                    if !visited.insert((id.clone(), in_tell)) || graph.block(&id).is_none() {
                        continue;
                    }
                    reachable.insert(id.clone());
                    let kind = graph.kind(&id);
                    if matches!(
                        kind,
                        "procedures_2_callreturn" | "procedures_2_callnoreturn"
                    ) && let Some(target) = call_target(graph, &id)
                    {
                        let caller = if in_tell {
                            Caller::External
                        } else if let Some((ref pid, ref def_root)) = valid_proc_here
                            && &root == def_root
                        {
                            Caller::Proc(pid.clone())
                        } else if !ws.procedure && !graph.kind(&root).starts_with("procedures_") {
                            Caller::Script(ws_idx, root.clone())
                        } else {
                            Caller::External
                        };
                        match &caller {
                            Caller::Proc(pid) => {
                                proc_callees
                                    .entry(pid.clone())
                                    .or_default()
                                    .insert(target.to_owned());
                            }
                            Caller::Script(idx, r) => {
                                script_callees
                                    .entry((*idx, r.clone()))
                                    .or_default()
                                    .insert(target.to_owned());
                            }
                            Caller::External => {}
                        }
                        proc_callers
                            .entry(target.to_owned())
                            .or_default()
                            .insert(caller);
                    }
                    for edge in graph.edges(&id) {
                        let next_tell = in_tell
                            || (matches!(kind, "tell" | "sync_tell")
                                && matches!(edge.slot(), Slot::Statement(_)));
                        stack.push((edge.child.clone(), next_tell));
                    }
                }
            }

            for id in graph.ids() {
                if reachable.contains(&id) {
                    continue;
                }
                if matches!(
                    graph.kind(&id),
                    "procedures_2_callreturn" | "procedures_2_callnoreturn"
                ) && let Some(target) = call_target(graph, &id)
                {
                    proc_callers
                        .entry(target.to_owned())
                        .or_default()
                        .insert(Caller::External);
                }
            }
        }

        let mut recursive_procs = HashSet::new();
        for p in valid_procs.keys() {
            let mut visited = HashSet::new();
            let mut stack: Vec<String> =
                proc_callees.get(p).into_iter().flatten().cloned().collect();
            while let Some(cur) = stack.pop() {
                if &cur == p {
                    recursive_procs.insert(p.clone());
                    break;
                }
                if !visited.insert(cur.clone()) {
                    continue;
                }
                if let Some(callees) = proc_callees.get(&cur) {
                    stack.extend(callees.iter().cloned());
                }
            }
        }

        Self {
            valid_procs,
            invalid_procs,
            proc_callees,
            script_callees,
            proc_callers,
            recursive_procs,
        }
    }

    pub(super) fn prune_exclusive(&self, script: &(usize, String), p_set: &mut BTreeSet<String>) {
        loop {
            let before = p_set.len();
            let snapshot = p_set.clone();
            p_set.retain(|p| {
                self.proc_callers.get(p).is_some_and(|callers| {
                    callers.iter().all(|caller| match caller {
                        Caller::Script(idx, r) => {
                            (*idx, r.as_str()) == (script.0, script.1.as_str())
                        }
                        Caller::Proc(cp) => snapshot.contains(cp),
                        Caller::External => false,
                    })
                })
            });
            if p_set.len() == before {
                break;
            }
        }
    }

    pub(super) fn exclusive_procs_for(&self, script: &(usize, String)) -> BTreeSet<String> {
        let mut p_set = BTreeSet::new();
        let mut stack: Vec<String> = self
            .script_callees
            .get(script)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        while let Some(cur) = stack.pop() {
            if !self.valid_procs.contains_key(&cur)
                || self.invalid_procs.contains(&cur)
                || self.recursive_procs.contains(&cur)
                || !p_set.insert(cur.clone())
            {
                continue;
            }
            if let Some(callees) = self.proc_callees.get(&cur) {
                stack.extend(callees.iter().cloned());
            }
        }
        self.prune_exclusive(script, &mut p_set);
        p_set
    }

    /// 拓扑序（调用者在前，被调用者在后）；由于 `p_set` 不含递归，结果包含全部元素。
    pub(super) fn topo_order(&self, p_set: &BTreeSet<String>) -> Vec<String> {
        let mut in_degree: BTreeMap<String, usize> = p_set.iter().map(|p| (p.clone(), 0)).collect();
        for p in p_set {
            if let Some(callees) = self.proc_callees.get(p) {
                for q in callees {
                    if let Some(deg) = in_degree.get_mut(q) {
                        *deg += 1;
                    }
                }
            }
        }
        let mut ready: BTreeSet<String> = in_degree
            .iter()
            .filter(|(_, deg)| **deg == 0)
            .map(|(p, _)| p.clone())
            .collect();
        let mut order = Vec::with_capacity(p_set.len());
        while let Some(p) = ready.pop_first() {
            order.push(p.clone());
            if let Some(callees) = self.proc_callees.get(&p) {
                for q in callees {
                    if let Some(deg) = in_degree.get_mut(q) {
                        *deg -= 1;
                        if *deg == 0 {
                            ready.insert(q.clone());
                        }
                    }
                }
            }
        }
        order
    }
}

/// 表达式子树（不进入语句槽）里读到的变量名和调用到的过程名。
fn scan_expression_reads_and_calls(
    graph: &Graph,
    expr: &str,
    reads: &mut Vec<String>,
    calls: &mut Vec<String>,
) {
    let mut pending = vec![expr.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        let kind = graph.kind(&id);
        if kind == "variables_get" {
            reads.push(graph.field(&id, "variable").to_owned());
        } else if matches!(
            kind,
            "procedures_2_callreturn" | "procedures_2_callnoreturn"
        ) && let Some(target) = call_target(graph, &id)
        {
            calls.push(target.to_owned());
        }
        for edge in graph.edges(&id) {
            if matches!(edge.slot(), Slot::Input(_)) {
                pending.push(edge.child.clone());
            }
        }
    }
}

fn intersect_entry_assigned(
    entry_assigned: &mut HashMap<String, Option<BTreeSet<String>>>,
    target: &str,
    assigned: &BTreeSet<String>,
) {
    match entry_assigned.get_mut(target) {
        Some(Some(prev)) => prev.retain(|v| assigned.contains(v)),
        Some(None) => *entry_assigned.get_mut(target).unwrap() = Some(assigned.clone()),
        None => {
            entry_assigned.insert(target.to_owned(), Some(assigned.clone()));
        }
    }
}

/// 结构化的确定赋值检查：返回在“可能未赋值时被读”的候选变量，同时记录调用点交集。
fn unassigned_reads(
    graph: &Graph,
    first: Option<&str>,
    candidates: &BTreeSet<String>,
    assigned: &mut BTreeSet<String>,
    bad: &mut BTreeSet<String>,
    p_set: &BTreeSet<String>,
    entry_assigned: &mut HashMap<String, Option<BTreeSet<String>>>,
) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let mut reads = Vec::new();
        let mut calls = Vec::new();
        for edge in graph.edges(&stmt) {
            if matches!(edge.slot(), Slot::Input(_)) {
                scan_expression_reads_and_calls(graph, &edge.child, &mut reads, &mut calls);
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
        if kind == "procedures_2_callnoreturn"
            && let Some(callee) = call_target(graph, &stmt)
        {
            calls.push(callee.to_owned());
        }
        for callee in calls {
            if p_set.contains(&callee) {
                intersect_entry_assigned(entry_assigned, &callee, assigned);
            }
        }
        if !matches!(kind, "tell" | "sync_tell") {
            for edge in graph.edges(&stmt) {
                if matches!(edge.slot(), Slot::Statement(_)) {
                    unassigned_reads(
                        graph,
                        Some(&edge.child),
                        candidates,
                        &mut assigned.clone(),
                        bad,
                        p_set,
                        entry_assigned,
                    );
                }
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

struct PromotionPlan {
    script: (usize, String),
    vars: Vec<String>,
    rewrite_roots: Vec<(usize, String)>,
}

pub(super) struct ExclusiveProcMap {
    pub(super) exclusive: ExclusiveProcs,
    pub(super) procs_by_script: BTreeMap<(usize, String), BTreeSet<String>>,
    pub(super) proc_to_owner: HashMap<(usize, String), (usize, String)>,
}

pub(super) fn collect_exclusive_procs(workspaces: &[Workspace]) -> ExclusiveProcMap {
    let has_mirror = has_mirror_block(workspaces);
    let exclusive = ExclusiveProcs::build(workspaces);
    let mut procs_by_script: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();
    let mut proc_to_owner: HashMap<(usize, String), (usize, String)> = HashMap::new();

    for (ws_idx, ws) in workspaces.iter().enumerate() {
        if ws.procedure || (has_mirror && ws.sprite) {
            continue;
        }
        for root in ws.graph.roots() {
            if body_of(&ws.graph, &root).is_some() && is_non_concurrent_hat(ws.graph.kind(&root)) {
                let script = (ws_idx, root);
                let p_set = exclusive.exclusive_procs_for(&script);
                if !p_set.is_empty() {
                    for p in &p_set {
                        proc_to_owner.insert(exclusive.valid_procs[p].clone(), script.clone());
                    }
                    procs_by_script.insert(script, p_set);
                }
            }
        }
    }

    ExclusiveProcMap {
        exclusive,
        procs_by_script,
        proc_to_owner,
    }
}

fn promotable_by_root(initial: &BTreeSet<String>, workspaces: &[Workspace]) -> Vec<PromotionPlan> {
    // 每个变量名出现在哪些 (工作区, 根) 里；被非读写、tell 体或不可达积木引用的直接排除。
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
                if !is_access(graph.kind(&id))
                    || (!workspace.procedure && graph.kind(&root).starts_with("procedures_"))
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

    let ExclusiveProcMap {
        exclusive,
        procs_by_script,
        proc_to_owner,
    } = collect_exclusive_procs(workspaces);

    // 按脚本分组候选变量：单脚本直推，或单非并发脚本 + 其独占非递归过程。
    let mut single_by_root: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();
    let mut cross_by_root: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();

    for (name, places) in &owners {
        if !LOCAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
            || initial.contains(name)
            || pinned.contains(name)
            || is_descriptor(name)
            || places.is_empty()
        {
            continue;
        }
        if places.len() == 1 {
            let place = places.iter().next().unwrap();
            if !workspaces[place.0].procedure
                && !workspaces[place.0]
                    .graph
                    .kind(&place.1)
                    .starts_with("procedures_")
            {
                single_by_root
                    .entry(place.clone())
                    .or_default()
                    .insert(name.clone());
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
            cross_by_root
                .entry(script)
                .or_default()
                .insert(name.clone());
        }
    }

    let mut chosen_by_script: BTreeMap<(usize, String), BTreeSet<String>> = BTreeMap::new();
    let mut rewrite_roots_by_script: BTreeMap<(usize, String), Vec<(usize, String)>> =
        BTreeMap::new();

    let empty_pset = BTreeSet::new();
    for ((index, root), candidates) in single_by_root {
        let graph = &workspaces[index].graph;
        if body_of(graph, &root).is_none() {
            continue;
        }
        let mut bad = BTreeSet::new();
        // 声明插在根积木之后（或它的语句槽开头），根积木自己引用的变量不能改。
        bad.insert(graph.field(&root, "variable").to_owned());
        // 从根积木本身开始检查：它的输入、语句槽和后继都要覆盖到。
        let mut unused_entry = HashMap::new();
        unassigned_reads(
            graph,
            Some(&root),
            &candidates,
            &mut BTreeSet::new(),
            &mut bad,
            &empty_pset,
            &mut unused_entry,
        );
        let chosen: BTreeSet<String> = candidates.difference(&bad).cloned().collect();
        if !chosen.is_empty() {
            let script = (index, root);
            chosen_by_script
                .entry(script.clone())
                .or_default()
                .extend(chosen);
            rewrite_roots_by_script
                .entry(script.clone())
                .or_insert_with(|| vec![script]);
        }
    }

    for (script, candidates) in cross_by_root {
        let graph = &workspaces[script.0].graph;
        if body_of(graph, &script.1).is_none() {
            continue;
        }
        let Some(p_set) = procs_by_script.get(&script) else {
            continue;
        };
        let mut bad = BTreeSet::new();
        bad.insert(graph.field(&script.1, "variable").to_owned());
        let mut entry_assigned: HashMap<String, Option<BTreeSet<String>>> = HashMap::new();
        unassigned_reads(
            graph,
            Some(&script.1),
            &candidates,
            &mut BTreeSet::new(),
            &mut bad,
            p_set,
            &mut entry_assigned,
        );
        let order = exclusive.topo_order(p_set);
        for proc_id in &order {
            let (p_ws, p_root) = &exclusive.valid_procs[proc_id];
            let p_graph = &workspaces[*p_ws].graph;
            let mut p_assigned = entry_assigned
                .get(proc_id)
                .and_then(|o| o.as_ref())
                .cloned()
                .unwrap_or_default();
            unassigned_reads(
                p_graph,
                Some(p_root),
                &candidates,
                &mut p_assigned,
                &mut bad,
                p_set,
                &mut entry_assigned,
            );
        }
        let chosen: BTreeSet<String> = candidates.difference(&bad).cloned().collect();
        if !chosen.is_empty() {
            chosen_by_script
                .entry(script.clone())
                .or_default()
                .extend(chosen);
            let roots = rewrite_roots_by_script
                .entry(script.clone())
                .or_insert_with(|| vec![script.clone()]);
            for proc_id in &order {
                let proc_root = exclusive.valid_procs[proc_id].clone();
                if !roots.contains(&proc_root) {
                    roots.push(proc_root);
                }
            }
        }
    }

    chosen_by_script
        .into_iter()
        .map(|(script, vars)| {
            let rewrite_roots = rewrite_roots_by_script
                .remove(&script)
                .unwrap_or_else(|| vec![script.clone()]);
            PromotionPlan {
                script,
                vars: vars.into_iter().collect(),
                rewrite_roots,
            }
        })
        .collect()
}

/// 即将被提升为脚本变量的编译器临时变量名集合。
pub(super) fn promotable_variables(
    initial: &BTreeSet<String>,
    workspaces: &[Workspace],
) -> BTreeSet<String> {
    promotable_by_root(initial, workspaces)
        .into_iter()
        .flat_map(|plan| plan.vars)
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

    let plans = promotable_by_root(&initial, &workspaces);
    let mut promoted = 0;
    for plan in plans {
        let Some(body) = body_of(&workspaces[plan.script.0].graph, &plan.script.1) else {
            continue;
        };
        let chosen_set: BTreeSet<&str> = plan.vars.iter().map(String::as_str).collect();
        for (ws_idx, root) in &plan.rewrite_roots {
            let graph = &mut workspaces[*ws_idx].graph;
            for id in subtree(graph, root) {
                let name = graph.field(&id, "variable").to_owned();
                if !chosen_set.contains(name.as_str()) {
                    continue;
                }
                let block = graph.blocks.get_mut(&id).unwrap();
                if block.get("type") == Some(&json!("variables_get")) {
                    block.insert("type".into(), json!("script_variables_value"));
                    block.insert("fields".into(), json!({"TEXT": name}));
                } else if let Some(fields) = block.get_mut("fields").and_then(Value::as_object_mut)
                {
                    // 只换变量字段，保留增减方向等其他字段。
                    fields.insert("variable".into(), json!(descriptor(&name)));
                }
            }
        }
        declare(
            &mut workspaces[plan.script.0].graph,
            &plan.script.1,
            &body,
            &plan.vars,
        );
        promoted += plan.vars.len();
    }

    write_back(report, &mut workspaces.iter_mut());
    promoted
}
