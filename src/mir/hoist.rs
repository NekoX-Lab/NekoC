//! 循环不变读与复合纯表达式外提（LICM）与 `warp` 区域只读外提：
//!
//! 1. **过程副作用摘要穿透调用**：结合 [`super::effects::ProcAnalysis`]，循环内调用的过程
//!    只要不写目标变量/脚本变量/列表且无未知积木，允许将不变读与复合纯表达式外提到循环前；
//!    全局变量与列表读外提仍要求整份报告中所有写都在同一非并发脚本 `S` 内且不在循环里。
//! 2. **复合纯表达式外提**：将外提对象从单个全局变量读与 `list_length` 扩展到包含至少一次
//!    变量/脚本变量/参数/列表读、全子树纯且循环不变、位于循环必达路径、且满足官方代价模型
//!    （`cost > 0.63 µs`）的最大公共纯子树（含 `math_arithmetic`、`math_function`、
//!    `math_round`、`logic_compare`、`logic_operation`、`text_join`、`list_item` 等）。
//!    在循环内不被写入（含被调用过程写入）的脚本变量（`hoist`/`sink` 影子、前端脚本变量、
//!    外层 `traverse_number` 值）也作为循环不变叶子处理；外提赋值放在已外提叶子之后、循环之前。
//!    非必达分支内的读（如 `controls_if` 分支或提前退出后的语句）不提前外提；
//!    随机数、计时器、传感器、鼠标/键盘等读外部状态积木绝不处理。
//! 3. **安全 `warp` 区域外提与不动点迭代**：未命中外层循环的安全 `warp` 区域（不含异步/让出/
//!    未知积木或可能让出的过程调用）仍可对其内部循环或 `>= 2` 次必达读取外提；外提过程中
//!    同步更新可提升脚本变量集合并迭代至不动点（上限 16 轮）。
//!
//! 影子变量使用 [`LOCAL_PREFIXES`] 前缀并确认可被 [`super::storage::promote_temporaries`]
//! 提升为脚本变量；无法提升或遇到不确定积木时保守跳过。
use super::cse::collect_used_names;
use super::effects::{
    AliasCtx, ListTarget, ListWriteEffects, ProcAnalysis, SCRIPT_VAR_READ_COST, VarRef,
    block_eval_cost, cse_profitable, is_control_stmt, is_direct_list_input, is_list_read_kind,
    is_pure_expr_kind, is_safe_sync_expr, is_safe_sync_stmt, is_var_or_list_read_kind,
    is_yield_or_flow_stmt, list_item_const_slot, list_target_of, list_write_input,
    merge_callee_list_writes, node_expr_key, parse_var_field, record_list_write_stmt,
    static_list_name, valid_list_read_node,
};
use super::sink::{
    body_head, collect_tell_body_field, has_mirror_block, is_loop, is_non_concurrent_hat,
    is_sinkable_var_name, is_user_variable,
};
use super::storage::{
    ExclusiveProcMap, Workspace, body_of, call_target, collect, collect_exclusive_procs,
    promotable_variables, subtree, write_back,
};
use super::{Graph, Slot};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

struct CandidatesByRoot {
    vars_by_root: BTreeMap<(usize, String), Vec<String>>,
    lists_by_root: BTreeMap<(usize, String), Vec<String>>,
}

fn analyze_candidates(workspaces: &[Workspace], exclusive: &ExclusiveProcMap) -> CandidatesByRoot {
    let has_mirror = has_mirror_block(workspaces);

    let mut valid_roots: BTreeSet<(usize, String)> = BTreeSet::new();
    for (index, workspace) in workspaces.iter().enumerate() {
        if workspace.procedure || (has_mirror && workspace.sprite) {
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
                        if let Some(owner) = exclusive.proc_to_owner.get(&(index, root.clone())) {
                            list_writers
                                .entry(name.to_owned())
                                .or_default()
                                .insert(owner.clone());
                        } else {
                            pinned_lists.insert(name.to_owned());
                        }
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
        if !is_sinkable_var_name(var) || pinned_vars.contains(var) {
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
    written_script_vars: BTreeSet<String>,
    unknown_script_written: bool,
    written_traverse_vars: BTreeSet<String>,
    any_traverse_written: bool,
    list_writes: ListWriteEffects,
}

struct RegionScanner<'a> {
    graph: &'a Graph,
    procs: &'a ProcAnalysis,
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
        if summary.may_yield {
            self.scan.unsafe_warp = true;
        }
        self.scan
            .written_vars
            .extend(summary.written_vars.iter().cloned());
        self.scan
            .written_script_vars
            .extend(summary.written_script_vars.iter().cloned());
        self.scan.unknown_script_written |= summary.unknown_script_write;
        self.scan
            .written_traverse_vars
            .extend(summary.written_traverse_vars.iter().cloned());
        self.scan.any_traverse_written |= summary.any_traverse_write;
        merge_callee_list_writes(
            self.graph,
            id,
            summary,
            self.procs,
            &mut self.scan.list_writes,
        );
        true
    }

    fn scan_expr(&mut self, expr_id: &str) -> bool {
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

        for edge in self.graph.edges(expr_id) {
            match edge.slot() {
                Slot::Input(_) => {
                    if !self.scan_expr(&edge.child) {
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

    fn scan_stmt(&mut self, stmt: &str) -> bool {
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
            match parse_var_field(self.graph.field(stmt, "variable")) {
                Ok(Some(VarRef::Global(name))) => {
                    self.scan.written_vars.insert(name);
                }
                Ok(Some(VarRef::Script(name))) => {
                    self.scan.written_script_vars.insert(name);
                }
                Ok(None) | Err(()) => {
                    self.scan.unknown_script_written = true;
                    self.scan.unsafe_region = true;
                    return false;
                }
            }
        } else if kind == "script_variables" {
            for edge in self.graph.edges(stmt) {
                if matches!(edge.slot(), Slot::Input(_)) {
                    let child = &edge.child;
                    if self.graph.kind(child) == "script_variables_param" {
                        let name = self.graph.field(child, "TEXT");
                        if !name.is_empty() {
                            self.scan.written_script_vars.insert(name.to_owned());
                            continue;
                        }
                    }
                    self.scan.unknown_script_written = true;
                }
            }
        } else if kind == "traverse_number" {
            match self.graph.input(stmt, "value") {
                Some(p) if self.graph.kind(p) == "traverse_number_param" => {
                    let name = self.graph.field(p, "TEXT");
                    if !name.is_empty() {
                        self.scan.written_traverse_vars.insert(name.to_owned());
                    } else {
                        self.scan.any_traverse_written = true;
                    }
                }
                _ => self.scan.any_traverse_written = true,
            }
        }

        record_list_write_stmt(self.graph, stmt, &mut self.scan.list_writes);

        for edge in self.graph.edges(stmt) {
            match edge.slot() {
                Slot::Input(_) => {
                    if !self.scan_expr(&edge.child) {
                        return false;
                    }
                }
                Slot::Statement(_) => {
                    if !self.scan_chain(Some(&edge.child)) {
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

    fn scan_chain(&mut self, first: Option<&str>) -> bool {
        let mut current = first.map(str::to_owned);
        while let Some(stmt) = current {
            if !self.scan_stmt(&stmt) {
                return false;
            }
            current = self.graph.next(&stmt).map(str::to_owned);
        }
        true
    }
}

#[derive(Clone)]
struct ExprInfo {
    is_pure_inv: bool,
    has_read: bool,
    is_cheap_leaf: bool,
    is_global_var: bool,
    is_list_len: bool,
    cost: f64,
    key: String,
}

impl ExprInfo {
    fn is_hoistable_root(&self) -> bool {
        self.is_pure_inv && !self.is_cheap_leaf && self.has_read && self.cost > SCRIPT_VAR_READ_COST
    }
}

struct InvariantCtx<'a> {
    scan: &'a RegionScan,
    cand_vars: &'a HashSet<&'a str>,
    cand_lists: &'a HashSet<&'a str>,
    promotable: &'a BTreeSet<String>,
    alias: &'a AliasCtx,
    proc_root: Option<&'a (usize, String)>,
}

fn analyze_expr_info(
    graph: &Graph,
    node: &str,
    is_list_slot: bool,
    ctx: &InvariantCtx<'_>,
    memo: &mut HashMap<(String, bool), ExprInfo>,
) -> ExprInfo {
    let cache_key = (node.to_owned(), is_list_slot);
    if let Some(existing) = memo.get(&cache_key) {
        return existing.clone();
    }

    let kind = graph.kind(node);
    let mut input_edges: Vec<(String, String)> = graph
        .edges(node)
        .iter()
        .filter_map(|e| match e.slot() {
            Slot::Input(name) => Some((name, e.child.clone())),
            _ => None,
        })
        .collect();
    input_edges.sort_by(|a, b| a.0.cmp(&b.0));

    let expect_list_child = is_list_read_kind(kind);
    let mut child_keys = Vec::with_capacity(input_edges.len());
    let mut all_children_pure_inv = true;
    let mut any_child_read = false;
    let mut children_cost = 0.0;

    for (input_name, child_id) in &input_edges {
        let child_is_list = expect_list_child && input_name == "list";
        let child_info = analyze_expr_info(graph, child_id, child_is_list, ctx, memo);
        all_children_pure_inv &= child_info.is_pure_inv;
        any_child_read |= child_info.has_read;
        children_cost += child_info.cost;
        child_keys.push((input_name.clone(), child_info.key));
    }

    let key = node_expr_key(graph, node, &child_keys);
    let only_inputs = graph
        .edges(node)
        .iter()
        .all(|e| matches!(e.slot(), Slot::Input(_)));

    let mut is_pure_inv = only_inputs && is_pure_expr_kind(kind) && all_children_pure_inv;
    let mut is_cheap_leaf = false;
    let mut is_global_var = false;
    let is_list_len = kind == "list_length";

    match kind {
        "math_number" | "logic_boolean" | "text" => {
            is_cheap_leaf = true;
        }
        "pure_list_get" | "list_get" => {
            is_cheap_leaf = true;
            if !is_list_slot || static_list_name(graph, node).is_none() {
                is_pure_inv = false;
            }
        }
        "variables_get" => {
            is_pure_inv &= match parse_var_field(graph.field(node, "variable")) {
                Ok(Some(VarRef::Global(name))) => {
                    let is_promotable = ctx.promotable.contains(&name);
                    is_cheap_leaf = is_promotable;
                    is_global_var = !is_promotable;
                    !ctx.scan.written_vars.contains(&name)
                        && (!is_promotable
                            || (!ctx.scan.unknown_script_written
                                && !ctx.scan.written_script_vars.contains(&name)))
                        && (ctx.cand_vars.contains(name.as_str()) || is_promotable)
                }
                Ok(Some(VarRef::Script(name))) => {
                    is_cheap_leaf = true;
                    !ctx.scan.unknown_script_written
                        && !ctx.scan.written_script_vars.contains(&name)
                }
                Ok(None) | Err(()) => false,
            };
        }
        "script_variables_value" => {
            is_cheap_leaf = true;
            let name = graph.field(node, "TEXT");
            if name.is_empty()
                || ctx.scan.unknown_script_written
                || ctx.scan.written_script_vars.contains(name)
            {
                is_pure_inv = false;
            }
        }
        "traverse_number_value" => {
            is_cheap_leaf = true;
            let name = graph.field(node, "TEXT");
            if name.is_empty()
                || ctx.scan.any_traverse_written
                || ctx.scan.written_traverse_vars.contains(name)
            {
                is_pure_inv = false;
            }
        }
        "procedures_2_parameter" | "procedures_2_stable_parameter" => {
            is_cheap_leaf = true;
        }
        k if is_list_read_kind(k) => {
            let target = graph
                .input(node, "list")
                .and_then(|lid| list_target_of(graph, lid));
            let eligible_target = match &target {
                Some(ListTarget::Static(name)) => ctx.cand_lists.contains(name.as_str()),
                Some(ListTarget::Param(param_key)) => {
                    ctx.alias.is_fresh_param(ctx.proc_root, param_key)
                }
                _ => false,
            };
            let read_slot = (k == "list_item")
                .then(|| list_item_const_slot(graph, node))
                .flatten();
            if !valid_list_read_node(graph, node)
                || !eligible_target
                || ctx.scan.list_writes.conflicts_with(
                    ctx.proc_root,
                    target.as_ref(),
                    read_slot,
                    ctx.alias,
                )
            {
                is_pure_inv = false;
            }
        }
        _ => {}
    }

    let has_read = any_child_read || is_var_or_list_read_kind(kind);
    let cost = block_eval_cost(graph, node, |v| ctx.promotable.contains(v)) + children_cost;

    let info = ExprInfo {
        is_pure_inv,
        has_read,
        is_cheap_leaf,
        is_global_var,
        is_list_len,
        cost,
        key,
    };
    memo.insert(cache_key, info.clone());
    info
}

struct HoistGroup {
    first_order: usize,
    total_count: usize,
    per_iter_count: usize,
    in_inner_loop: bool,
    must_exec: bool,
    cost: f64,
    is_global_var: bool,
    is_list_len: bool,
    ids: Vec<String>,
}

fn stmt_may_exit_region(graph: &Graph, stmt: &str, in_inner_loop: bool) -> bool {
    let mut pending = vec![(stmt.to_owned(), in_inner_loop)];
    let mut visited = HashSet::new();
    while let Some((id, inside_inner)) = pending.pop() {
        if !visited.insert((id.clone(), inside_inner)) || graph.block(&id).is_none() {
            continue;
        }
        let kind = graph.kind(&id);
        if matches!(
            kind,
            "_return_statement"
                | "procedures_2_return_value"
                | "stop"
                | "restart"
                | "dispose_clone"
                | "kitten4_dispose"
        ) {
            return true;
        }
        if !inside_inner
            && matches!(
                kind,
                "break" | "__break__" | "_break_statement" | "_continue_statement"
            )
        {
            return true;
        }
        let next_inside_inner = inside_inner || is_loop(kind);
        for edge in graph.edges(&id) {
            match edge.slot() {
                Slot::Statement(_) => pending.push((edge.child.clone(), next_inside_inner)),
                Slot::Next if id != stmt => pending.push((edge.child.clone(), inside_inner)),
                _ => {}
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn collect_expr_hits(
    graph: &Graph,
    node: &str,
    ctx: &InvariantCtx<'_>,
    memo: &mut HashMap<(String, bool), ExprInfo>,
    in_per_iter: bool,
    in_inner_loop: bool,
    must_exec: bool,
    order: &mut usize,
    groups: &mut HashMap<String, HoistGroup>,
) {
    let my_order = *order;
    *order += 1;
    let info = analyze_expr_info(graph, node, false, ctx, memo);
    if info.is_hoistable_root() {
        let entry = groups
            .entry(info.key.clone())
            .or_insert_with(|| HoistGroup {
                first_order: my_order,
                total_count: 0,
                per_iter_count: 0,
                in_inner_loop: false,
                must_exec: false,
                cost: info.cost,
                is_global_var: info.is_global_var,
                is_list_len: info.is_list_len,
                ids: Vec::new(),
            });
        entry.total_count += 1;
        entry.per_iter_count += usize::from(in_per_iter);
        entry.in_inner_loop |= in_inner_loop;
        entry.must_exec |= must_exec;
        entry.ids.push(node.to_owned());
        return;
    }

    let mut input_edges: Vec<(String, String)> = graph
        .edges(node)
        .iter()
        .filter_map(|e| match e.slot() {
            Slot::Input(name) => Some((name, e.child.clone())),
            _ => None,
        })
        .collect();
    input_edges.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, child_id) in input_edges {
        collect_expr_hits(
            graph,
            &child_id,
            ctx,
            memo,
            in_per_iter,
            in_inner_loop,
            must_exec,
            order,
            groups,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_stmt_hits(
    graph: &Graph,
    stmt: &str,
    ctx: &InvariantCtx<'_>,
    memo: &mut HashMap<(String, bool), ExprInfo>,
    in_per_iter: bool,
    in_inner_loop: bool,
    must_exec: bool,
    is_region_root_loop: bool,
    order: &mut usize,
    groups: &mut HashMap<String, HoistGroup>,
) {
    let kind = graph.kind(stmt);
    let mut input_edges: Vec<(String, String)> = graph
        .edges(stmt)
        .iter()
        .filter_map(|e| match e.slot() {
            Slot::Input(name) => Some((name, e.child.clone())),
            _ => None,
        })
        .collect();
    input_edges.sort_by(|a, b| a.0.cmp(&b.0));

    let stmt_is_loop = is_loop(kind);
    for (input_name, child_id) in input_edges {
        let is_loop_cond = (kind == "repeat_forever_until" && input_name == "condition")
            || (kind == "controls_while" && input_name == "BOOL");
        let (expr_per_iter, expr_inner, expr_must) = if is_region_root_loop {
            if is_loop_cond {
                (true, false, true)
            } else {
                (false, false, false)
            }
        } else if stmt_is_loop && is_loop_cond {
            (true, true, must_exec)
        } else if kind == "controls_if" {
            (in_per_iter, in_inner_loop, must_exec && input_name == "IF0")
        } else {
            (in_per_iter, in_inner_loop, must_exec)
        };
        collect_expr_hits(
            graph,
            &child_id,
            ctx,
            memo,
            expr_per_iter,
            expr_inner,
            expr_must,
            order,
            groups,
        );
    }

    let mut stmt_edges: Vec<(String, String)> = graph
        .edges(stmt)
        .iter()
        .filter_map(|e| match e.slot() {
            Slot::Statement(name) => Some((name, e.child.clone())),
            _ => None,
        })
        .collect();
    stmt_edges.sort_by(|a, b| a.0.cmp(&b.0));

    let child_per_iter = in_per_iter || stmt_is_loop;
    let child_inner = if is_region_root_loop {
        false
    } else {
        in_inner_loop || stmt_is_loop
    };
    for (_, child_head) in stmt_edges {
        let child_must = if is_region_root_loop || kind == "warp" || stmt_is_loop {
            must_exec
        } else {
            false
        };
        collect_chain_hits(
            graph,
            Some(&child_head),
            ctx,
            memo,
            child_per_iter,
            child_inner,
            child_must,
            order,
            groups,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_chain_hits(
    graph: &Graph,
    first: Option<&str>,
    ctx: &InvariantCtx<'_>,
    memo: &mut HashMap<(String, bool), ExprInfo>,
    in_per_iter: bool,
    in_inner_loop: bool,
    mut must_exec: bool,
    order: &mut usize,
    groups: &mut HashMap<String, HoistGroup>,
) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        collect_stmt_hits(
            graph,
            &stmt,
            ctx,
            memo,
            in_per_iter,
            in_inner_loop,
            must_exec,
            false,
            order,
            groups,
        );
        if must_exec && stmt_may_exit_region(graph, &stmt, in_inner_loop) {
            must_exec = false;
        }
        current = graph.next(&stmt).map(str::to_owned);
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

fn clone_expr_subtree(graph: &mut Graph, root: &str, prefix: &str, is_root: bool) -> String {
    let new_id = graph.fresh_id(prefix);
    let mut block = graph.block(root).cloned().unwrap_or_default();
    block.insert("id".into(), json!(new_id));
    block.remove("location");
    if is_root {
        block.remove("is_shadow");
    }
    graph.add_block(&new_id, block);
    let mut input_edges: Vec<(String, String)> = graph
        .edges(root)
        .iter()
        .filter_map(|e| match e.slot() {
            Slot::Input(name) => Some((name, e.child.clone())),
            _ => None,
        })
        .collect();
    input_edges.sort_by(|a, b| a.0.cmp(&b.0));
    for (input_name, child_id) in input_edges {
        let cloned_child = clone_expr_subtree(graph, &child_id, prefix, false);
        graph.connect_input(&new_id, &cloned_child, &input_name);
    }
    new_id
}

fn build_expr_load(graph: &mut Graph, target: &str, expr_root: &str) -> String {
    let set_id = graph.fresh_id("kn-hoist-set-");
    let mut set_block = Map::new();
    set_block.insert("type".into(), json!("variables_set"));
    set_block.insert("fields".into(), json!({"variable": target}));
    set_block.insert("is_output".into(), json!(false));
    graph.add_block(&set_id, set_block);

    let cloned = clone_expr_subtree(graph, expr_root, "kn-hoist-val-", true);
    graph.connect_input(&set_id, &cloned, "value");
    set_id
}

#[allow(clippy::too_many_arguments)]
fn apply_region_hoist(
    workspaces: &mut [Workspace],
    index: usize,
    initial: &BTreeSet<String>,
    promotable: &mut BTreeSet<String>,
    used_names: &mut HashSet<String>,
    next_id: &mut usize,
    region_id: &str,
    insert_into_do: bool,
    chosen: Vec<HoistGroup>,
) -> usize {
    if chosen.is_empty() {
        return 0;
    }

    let mut trial = workspaces[index].graph.clone();
    let mut new_shadows = Vec::with_capacity(chosen.len());
    let mut load_stmts = Vec::with_capacity(chosen.len());

    for group in chosen {
        let shadow = fresh_hoist_name(used_names, next_id);
        load_stmts.push(build_expr_load(&mut trial, &shadow, &group.ids[0]));
        for expr_id in &group.ids {
            trial.replace_with_literal(expr_id, "variables_get", json!({"variable": shadow}));
            if let Some(block) = trial.blocks.get_mut(expr_id) {
                block.remove("is_shadow");
            }
        }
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

    trial.remove_unreachable();

    // 确认 storage::promote_temporaries 一定能把所有影子变量提升成脚本变量，并同步刷新可用集合。
    let saved = std::mem::replace(&mut workspaces[index].graph, trial);
    let next_promotable = promotable_variables(initial, workspaces);
    if new_shadows.iter().all(|s| next_promotable.contains(s)) {
        *promotable = next_promotable;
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
    root_key: &(usize, String),
    first: Option<&str>,
    procs: &ProcAnalysis,
    alias: &AliasCtx,
    cand_vars: &[String],
    cand_lists: &[String],
    promotable: &mut BTreeSet<String>,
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
            let mut chosen = {
                let mut scanner = RegionScanner {
                    graph: &workspaces[index].graph,
                    procs,
                    stmt_guard: HashSet::new(),
                    expr_guard: HashSet::new(),
                    scan: RegionScan::default(),
                };
                if scanner.scan_stmt(&stmt) && !scanner.scan.unsafe_region {
                    let var_set: HashSet<&str> = cand_vars.iter().map(String::as_str).collect();
                    let list_set: HashSet<&str> = cand_lists.iter().map(String::as_str).collect();
                    let ctx = InvariantCtx {
                        scan: &scanner.scan,
                        cand_vars: &var_set,
                        cand_lists: &list_set,
                        promotable,
                        alias,
                        proc_root: Some(root_key),
                    };
                    let mut memo = HashMap::new();
                    let mut groups = HashMap::new();
                    let mut order = 0;
                    collect_stmt_hits(
                        &workspaces[index].graph,
                        &stmt,
                        &ctx,
                        &mut memo,
                        false,
                        false,
                        true,
                        true,
                        &mut order,
                        &mut groups,
                    );
                    groups
                        .into_values()
                        .filter(|g| {
                            g.must_exec
                                && (g.per_iter_count >= 1 || g.total_count >= 2)
                                && g.cost > SCRIPT_VAR_READ_COST
                        })
                        .collect()
                } else {
                    Vec::new()
                }
            };
            chosen.sort_by_key(|g| g.first_order);
            *hoisted += apply_region_hoist(
                workspaces, index, initial, promotable, used_names, next_id, &stmt, false, chosen,
            );
        } else if kind == "warp"
            && let Some(do_head) = workspaces[index]
                .graph
                .statement(&stmt, "DO")
                .map(str::to_owned)
        {
            let mut chosen = {
                let mut scanner = RegionScanner {
                    graph: &workspaces[index].graph,
                    procs,
                    stmt_guard: HashSet::new(),
                    expr_guard: HashSet::new(),
                    scan: RegionScan::default(),
                };
                if scanner.scan_chain(Some(&do_head))
                    && !scanner.scan.unsafe_region
                    && !scanner.scan.unsafe_warp
                {
                    let var_set: HashSet<&str> = cand_vars.iter().map(String::as_str).collect();
                    let list_set: HashSet<&str> = cand_lists.iter().map(String::as_str).collect();
                    let ctx = InvariantCtx {
                        scan: &scanner.scan,
                        cand_vars: &var_set,
                        cand_lists: &list_set,
                        promotable,
                        alias,
                        proc_root: Some(root_key),
                    };
                    let mut memo = HashMap::new();
                    let mut groups = HashMap::new();
                    let mut order = 0;
                    collect_chain_hits(
                        &workspaces[index].graph,
                        Some(&do_head),
                        &ctx,
                        &mut memo,
                        false,
                        false,
                        true,
                        &mut order,
                        &mut groups,
                    );
                    groups
                        .into_values()
                        .filter(|g| {
                            if !g.must_exec {
                                return false;
                            }
                            if g.in_inner_loop {
                                g.cost > SCRIPT_VAR_READ_COST
                            } else if g.is_global_var {
                                g.total_count >= 2
                            } else if g.is_list_len {
                                false
                            } else {
                                cse_profitable(g.cost, g.total_count)
                            }
                        })
                        .collect()
                } else {
                    Vec::new()
                }
            };
            chosen.sort_by_key(|g| g.first_order);
            *hoisted += apply_region_hoist(
                workspaces, index, initial, promotable, used_names, next_id, &stmt, true, chosen,
            );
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
                    root_key,
                    Some(&head),
                    procs,
                    alias,
                    cand_vars,
                    cand_lists,
                    promotable,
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

const MAX_HOIST_ROUNDS: usize = 16;

/// 对整份报告跑循环不变读与复合纯表达式外提（及安全 `warp` 区域外提），
/// 迭代至不动点（上限 `MAX_HOIST_ROUNDS`），返回成功外提的表达式个数。
pub fn hoist_warp_reads(report: &mut Value) -> usize {
    run(report, false).0
}

/// Share the graph lift with the first LICM pass. New loop-invariant row
/// offsets must be visible to the analysis before it selects expressions.
pub(crate) fn reduce_indices_and_hoist(report: &mut Value) -> (usize, usize) {
    run(report, true)
}

fn run(report: &mut Value, indices: bool) -> (usize, usize) {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();

    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    let reduced = if indices {
        workspaces
            .iter_mut()
            .map(|w| super::indices::reduce(&mut w.graph))
            .sum()
    } else {
        0
    };
    let mut used_names = collect_used_names(&initial, &workspaces);
    let mut next_id = 0;
    let mut hoisted = 0;

    for _ in 0..MAX_HOIST_ROUNDS {
        let procs = ProcAnalysis::analyze(&workspaces);
        let exclusive = collect_exclusive_procs(&workspaces);
        let candidates = analyze_candidates(&workspaces, &exclusive);
        let alias = AliasCtx::build(&workspaces, &exclusive, &procs);
        let mut promotable = promotable_variables(&initial, &workspaces);
        let has_mirror = has_mirror_block(&workspaces);

        let mut roots: BTreeMap<(usize, String), (usize, String)> = BTreeMap::new();
        for (index, workspace) in workspaces.iter().enumerate() {
            if workspace.procedure || (has_mirror && workspace.sprite) {
                continue;
            }
            let graph = &workspace.graph;
            for root in graph.roots() {
                if body_of(graph, &root).is_some() && is_non_concurrent_hat(graph.kind(&root)) {
                    let key = (index, root);
                    roots.insert(key.clone(), key);
                }
            }
        }
        for (proc_root, owner_script) in exclusive.proc_to_owner {
            roots.insert(proc_root, owner_script);
        }

        if roots.is_empty() {
            break;
        }

        let mut round_hoisted = 0;
        for ((index, root), owner_script) in roots {
            let cand_vars = candidates
                .vars_by_root
                .get(&owner_script)
                .cloned()
                .unwrap_or_default();
            let cand_lists = candidates
                .lists_by_root
                .get(&owner_script)
                .cloned()
                .unwrap_or_default();
            let first = body_head(&workspaces[index].graph, &root);
            let mut guard = HashSet::new();
            let root_key = (index, root);
            hoist_in_chain(
                &mut workspaces,
                index,
                &root_key,
                first.as_deref(),
                &procs,
                &alias,
                &cand_vars,
                &cand_lists,
                &mut promotable,
                &initial,
                &mut used_names,
                &mut next_id,
                &mut guard,
                &mut round_hoisted,
            );
        }

        hoisted += round_hoisted;
        if round_hoisted == 0 {
            break;
        }
    }

    if hoisted > 0 || reduced > 0 {
        write_back(report, &mut workspaces.iter_mut());
    }
    (hoisted, reduced)
}
