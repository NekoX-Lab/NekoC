//! 公共子表达式消除（CSE）：
//!
//! 1. **跨语句 CSE**：在不含让出点（等待、非 warp 循环、过程调用、异步积木、广播并等待等）、
//!    不含循环（包括 warp 内的 counted 循环）、不含未知积木的连续语句区间 `R`（允许
//!    `controls_if` 等分支及无循环 `warp`）内，把重复读取 ≥ 2 次且期间未被写入的全局变量、
//!    同一纯索引列表项 `list_item(L, e)` 或同一列表长度 `list_length(L)` 提到 `R` 首条语句前的
//!    新建编译器临时变量里。
//! 2. **单语句 CSE**：在单条普通语句的纯输入表达式树里，合并全局变量读 ≥ 3 次、同一列表项
//!    或列表长度读 ≥ 2 次。
//!
//! 仅在新建临时变量确认可被 [`super::storage::promote_temporaries`] 提升为脚本变量时改写
//! （包括单脚本以及 `storage` 支持的独占非递归过程 `P(S)`）；不满足时不会创建全局临时变量。
use super::hoist::{is_safe_sync_expr, is_safe_sync_stmt};
use super::storage::{
    Body, Workspace, body_of, collect, collect_exclusive_procs, is_descriptor,
    promotable_variables, write_back,
};
use super::{Graph, Slot};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// 可以出现在被消除列表/单语句输入里的纯表达式积木（无副作用、不会让出、不调用自制积木）。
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
            | "text_select"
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

/// 输入只求值一次、在执行自身前按顺序求值的普通语句（不含循环条件与等待判断）。
fn single_evaluation_statement(graph: &Graph, stmt: &str) -> bool {
    let kind = graph.kind(stmt);
    if kind == "controls_if" {
        let mutation = graph
            .block(stmt)
            .and_then(|b| b.get("mutation"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if mutation.contains("elseif") {
            return false;
        }
        return graph.edges(stmt).iter().all(|e| match e.slot() {
            Slot::Input(name) => name == "IF0",
            _ => true,
        });
    }
    matches!(
        kind,
        "variables_set"
            | "change_variables"
            | "list_append"
            | "list_insert_value"
            | "replace_list_item"
            | "delete_list_item"
            | "list_copy"
            | "procedures_2_callnoreturn"
            | "console_log"
            | "wait"
            | "self_dialog"
            | "self_dialog_wait"
            | "self_move_to"
            | "self_set_position_x"
            | "self_set_position_y"
            | "self_add_position_x"
            | "self_add_position_y"
            | "self_change_coordinate_x"
            | "self_change_coordinate_y"
            | "self_go_forward"
            | "self_rotate"
            | "self_point_towards"
            | "set_scale"
            | "self_set_pen_size"
            | "self_change_pen_size"
            | "self_set_pen_color"
            | "self_set_pen_color_property"
            | "self_change_pen_color_property"
    )
}

fn is_cse_safe_leaf_stmt(kind: &str) -> bool {
    !matches!(
        kind,
        "script_variables"
            | "break"
            | "__break__"
            | "_break_statement"
            | "_continue_statement"
            | "_return_statement"
            | "procedures_2_return_value"
    ) && is_safe_sync_stmt(kind)
}

fn is_cse_terminal_stmt(kind: &str) -> bool {
    matches!(kind, "_return_statement" | "procedures_2_return_value")
}

fn is_known_control_stmt(kind: &str) -> bool {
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

fn pure_expression(graph: &Graph, root: &str) -> bool {
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        if graph.block(&id).is_none() || !pure_kind(graph.kind(&id)) {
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

fn is_safe_sync_expr_tree(graph: &Graph, root: &str) -> bool {
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) {
            continue;
        }
        if graph.block(&id).is_none() || !is_safe_sync_expr(graph.kind(&id)) {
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

fn is_r_safe_chain(
    graph: &Graph,
    first: Option<&str>,
    allow_terminal_return: bool,
    stmt_guard: &mut HashSet<String>,
) -> bool {
    let mut current = first.map(str::to_owned);
    while let Some(stmt) = current {
        if !is_r_safe_stmt(graph, &stmt, allow_terminal_return, stmt_guard) {
            return false;
        }
        current = graph.next(&stmt).map(str::to_owned);
    }
    true
}

fn is_r_safe_stmt(
    graph: &Graph,
    stmt: &str,
    allow_terminal_return: bool,
    stmt_guard: &mut HashSet<String>,
) -> bool {
    if !stmt_guard.insert(stmt.to_owned()) || graph.block(stmt).is_none() {
        return false;
    }
    let kind = graph.kind(stmt);
    let mut stmt_slots = Vec::new();
    for edge in graph.edges(stmt) {
        match edge.slot() {
            Slot::Input(_) => {
                if !is_safe_sync_expr_tree(graph, &edge.child) {
                    return false;
                }
            }
            Slot::Statement(_) => stmt_slots.push(edge.child.clone()),
            Slot::Next => {}
            Slot::Unknown => return false,
        }
    }
    if stmt_slots.is_empty() {
        return is_cse_safe_leaf_stmt(kind)
            || (allow_terminal_return && is_cse_terminal_stmt(kind));
    }
    if !matches!(kind, "controls_if" | "warp") {
        return false;
    }
    stmt_slots
        .into_iter()
        .all(|head| is_r_safe_chain(graph, Some(&head), false, stmt_guard))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum WrittenList {
    None,
    Named(String),
    Any,
}

#[derive(Clone, Debug, Default)]
struct WrittenLists {
    names: HashSet<String>,
    any: bool,
}

impl WrittenLists {
    fn record(&mut self, written: WrittenList) {
        match written {
            WrittenList::None => {}
            WrittenList::Named(name) => {
                self.names.insert(name);
            }
            WrittenList::Any => {
                self.any = true;
            }
        }
    }

    fn conflicts_with_static(&self, name: &str) -> bool {
        self.any || self.names.contains(name)
    }

    fn conflicts_with_dynamic(&self) -> bool {
        self.any || !self.names.is_empty()
    }
}

fn static_list_name<'a>(graph: &'a Graph, id: &str) -> Option<&'a str> {
    matches!(graph.kind(id), "pure_list_get" | "list_get")
        .then(|| graph.field(id, "list"))
        .filter(|name| !name.is_empty())
}

fn written_list_of(graph: &Graph, stmt: &str) -> WrittenList {
    let input_name = match graph.kind(stmt) {
        "list_append" | "list_insert_value" | "replace_list_item" | "delete_list_item" => "list",
        "list_copy" => "target_list",
        _ => return WrittenList::None,
    };
    let Some(list_id) = graph.input(stmt, input_name) else {
        return WrittenList::Any;
    };
    match static_list_name(graph, list_id) {
        Some(name) => WrittenList::Named(name.to_owned()),
        None => WrittenList::Any,
    }
}

fn list_conflicts(graph: &Graph, list_id: &str, written: &WrittenList) -> bool {
    match written {
        WrittenList::None => false,
        WrittenList::Any => true,
        WrittenList::Named(written_name) => match static_list_name(graph, list_id) {
            Some(read_name) => read_name == written_name,
            // 变量/参数可能与具名列表形成别名，保守排除。
            None => true,
        },
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum VarRef {
    Global(String),
    Script(String),
}

fn parse_var_field(raw: &str) -> Result<Option<VarRef>, ()> {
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

#[derive(Clone, Debug, Default)]
struct StmtWrites {
    vars: HashSet<VarRef>,
    unknown_script: bool,
    lists: WrittenLists,
}

fn collect_writes_in_chain(graph: &Graph, first: Option<&str>, out: &mut StmtWrites) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        collect_writes_in_stmt(graph, &stmt, out);
        current = graph.next(&stmt).map(str::to_owned);
    }
}

fn collect_writes_in_stmt(graph: &Graph, stmt: &str, out: &mut StmtWrites) {
    let kind = graph.kind(stmt);
    if matches!(kind, "variables_set" | "change_variables") {
        match parse_var_field(graph.field(stmt, "variable")) {
            Ok(Some(v)) => {
                out.vars.insert(v);
            }
            Ok(None) => {}
            Err(()) => {
                out.unknown_script = true;
            }
        }
    }
    out.lists.record(written_list_of(graph, stmt));
    if matches!(kind, "controls_if" | "warp") {
        for edge in graph.edges(stmt) {
            if matches!(edge.slot(), Slot::Statement(_)) {
                collect_writes_in_chain(graph, Some(&edge.child), out);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ExprDeps {
    vars: HashSet<VarRef>,
    named_lists: HashSet<String>,
    any_dynamic_list: bool,
    unsafe_dep: bool,
}

impl ExprDeps {
    fn conflicts_with(&self, writes: &StmtWrites) -> bool {
        if self.unsafe_dep {
            return true;
        }
        if self.vars.iter().any(|v| writes.vars.contains(v)) {
            return true;
        }
        if writes.unknown_script && self.vars.iter().any(|v| matches!(v, VarRef::Script(_))) {
            return true;
        }
        if self.any_dynamic_list && writes.lists.conflicts_with_dynamic() {
            return true;
        }
        self.named_lists
            .iter()
            .any(|name| writes.lists.conflicts_with_static(name))
    }
}

fn collect_expr_deps(graph: &Graph, root: &str) -> ExprDeps {
    let mut deps = ExprDeps::default();
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id.clone()) || graph.block(&id).is_none() {
            continue;
        }
        let kind = graph.kind(&id);
        match kind {
            "variables_get" => match parse_var_field(graph.field(&id, "variable")) {
                Ok(Some(v)) => {
                    deps.vars.insert(v);
                }
                Ok(None) => {}
                Err(()) => {
                    deps.unsafe_dep = true;
                }
            },
            "script_variables_value" => {
                let name = graph.field(&id, "TEXT");
                if !name.is_empty() {
                    deps.vars.insert(VarRef::Script(name.to_owned()));
                }
            }
            "pure_list_get" | "list_get" => match static_list_name(graph, &id) {
                Some(name) => {
                    deps.named_lists.insert(name.to_owned());
                }
                None => {
                    deps.any_dynamic_list = true;
                }
            },
            "list_item" | "list_length" | "list_index_of" | "list_is_exist" => {
                match graph
                    .input(&id, "list")
                    .and_then(|lid| static_list_name(graph, lid))
                {
                    Some(name) => {
                        deps.named_lists.insert(name.to_owned());
                    }
                    None => {
                        deps.any_dynamic_list = true;
                    }
                }
            }
            _ => {}
        }
        for edge in graph.edges(&id) {
            if matches!(edge.slot(), Slot::Input(_)) {
                pending.push(edge.child.clone());
            }
        }
    }
    deps
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum CandidateKind {
    ListItem,
    ListLength,
    GlobalVar,
}

impl CandidateKind {
    fn threshold(self) -> usize {
        match self {
            Self::ListItem | Self::ListLength => 2,
            Self::GlobalVar => 3,
        }
    }

    /// 一次缓存 + k 次脚本变量读是否比 k 次原读更便宜：
    /// 全局读 2.7 µs，list_item 4.1 µs，list_length 2.5 µs，脚本变量读 0.63 µs，写 ≈ 0。
    fn cross_stmt_profitable(self, k: usize) -> bool {
        if k < 2 {
            return false;
        }
        let orig = match self {
            Self::GlobalVar => 2.7,
            Self::ListItem => 4.1,
            Self::ListLength => 2.5,
        };
        let cached = orig + (k as f64) * 0.63;
        cached < (k as f64) * orig
    }
}

struct CandidateGroup {
    size: usize,
    first_order: usize,
    threshold: usize,
    ids: Vec<String>,
}

struct ScanContext<'a> {
    written_var: Option<&'a str>,
    written_list: &'a WrittenList,
    promotable: &'a BTreeSet<String>,
    created_temps: &'a HashSet<String>,
}

fn canonical_json(value: &Value) -> Value {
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

fn valid_list_item_node(graph: &Graph, node: &str) -> bool {
    let item = graph.field(node, "item");
    let has_index = matches!(item, "last" | "first")
        || (matches!(item, "any" | "") && graph.input(node, "list_index").is_some());
    has_index && graph.input(node, "list").is_some()
}

fn node_expr_key(graph: &Graph, node: &str, child_keys: &[(String, String)]) -> String {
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

fn collect_candidates(
    graph: &Graph,
    node: &str,
    ctx: &ScanContext<'_>,
    order: &mut usize,
    groups: &mut HashMap<(CandidateKind, String), CandidateGroup>,
) -> (String, usize) {
    let my_order = *order;
    *order += 1;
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

    let mut size = 1;
    let mut child_keys = Vec::with_capacity(input_edges.len());
    for (input_name, child_id) in input_edges {
        let (child_key, child_size) = collect_candidates(graph, &child_id, ctx, order, groups);
        size += child_size;
        child_keys.push((input_name, child_key));
    }

    let key = node_expr_key(graph, node, &child_keys);

    let candidate_kind = match kind {
        "variables_get" => {
            let var_name = graph.field(node, "variable");
            (!var_name.is_empty()
                && !is_descriptor(var_name)
                && !ctx.promotable.contains(var_name)
                && !ctx.created_temps.contains(var_name)
                && ctx.written_var != Some(var_name))
            .then_some(CandidateKind::GlobalVar)
        }
        "list_item" => valid_list_item_node(graph, node)
            .then(|| graph.input(node, "list"))
            .flatten()
            .filter(|list_id| !list_conflicts(graph, list_id, ctx.written_list))
            .map(|_| CandidateKind::ListItem),
        "list_length" => graph
            .input(node, "list")
            .filter(|list_id| !list_conflicts(graph, list_id, ctx.written_list))
            .map(|_| CandidateKind::ListLength),
        _ => None,
    };

    if let Some(ck) = candidate_kind {
        let entry = groups
            .entry((ck, key.clone()))
            .or_insert_with(|| CandidateGroup {
                size,
                first_order: my_order,
                threshold: ck.threshold(),
                ids: Vec::new(),
            });
        entry.ids.push(node.to_owned());
    }

    (key, size)
}

struct State<'a> {
    used_names: &'a mut HashSet<String>,
    created_temps: &'a mut HashSet<String>,
    root_temps: &'a mut Vec<String>,
    promotable: &'a BTreeSet<String>,
    next_id: &'a mut usize,
    cse_count: &'a mut usize,
}

impl State<'_> {
    fn fresh_temp(&mut self) -> String {
        loop {
            let candidate = format!("__nekoc_ts_cse_{}", *self.next_id);
            *self.next_id += 1;
            if self.used_names.insert(candidate.clone()) {
                self.created_temps.insert(candidate.clone());
                self.root_temps.push(candidate.clone());
                return candidate;
            }
        }
    }
}

fn extract_candidate_group(
    graph: &mut Graph,
    ids: &[String],
    insert_before_stmt: &str,
    state: &mut State<'_>,
) -> Option<String> {
    let (parent_0, _) = graph.incoming(&ids[0])?;
    let temp_name = state.fresh_temp();
    let set_id = graph.fresh_id("kn-cse-set-");
    let mut set_block = Map::new();
    set_block.insert("type".into(), json!("variables_set"));
    set_block.insert("fields".into(), json!({"variable": temp_name}));
    set_block.insert("is_output".into(), json!(false));
    graph.add_block(&set_id, set_block);

    let get_0 = graph.fresh_id("kn-cse-get-");
    let mut get_block = Map::new();
    get_block.insert("type".into(), json!("variables_get"));
    get_block.insert("fields".into(), json!({"variable": temp_name}));
    get_block.insert("is_output".into(), json!(true));
    graph.add_block(&get_0, get_block);

    if !graph.redirect(&parent_0, &ids[0], &get_0) {
        return None;
    }
    graph.connect_input(&set_id, &ids[0], "value");

    for dup_id in &ids[1..] {
        graph.replace_with_literal(dup_id, "variables_get", json!({"variable": temp_name}));
        if let Some(block) = graph.blocks.get_mut(dup_id) {
            block.remove("is_shadow");
        }
    }

    if !graph.insert_before(insert_before_stmt, &set_id) {
        return None;
    }
    *state.cse_count += 1;
    Some(set_id)
}

fn process_statement(graph: &mut Graph, stmt: &str, state: &mut State<'_>) {
    if !single_evaluation_statement(graph, stmt) || graph.incoming(stmt).is_none() {
        return;
    }
    let inputs: Vec<String> = graph
        .edges(stmt)
        .iter()
        .filter_map(|e| match e.slot() {
            Slot::Input(_) => Some(e.child.clone()),
            _ => None,
        })
        .collect();
    if inputs.is_empty() || !inputs.iter().all(|id| pure_expression(graph, id)) {
        return;
    }

    let written_var = match graph.kind(stmt) {
        "variables_set" | "change_variables" => {
            let v = graph.field(stmt, "variable");
            (!v.is_empty()).then(|| v.to_owned())
        }
        _ => None,
    };
    let written_list = written_list_of(graph, stmt);

    loop {
        let mut order = 0;
        let mut groups: HashMap<(CandidateKind, String), CandidateGroup> = HashMap::new();
        let ctx = ScanContext {
            written_var: written_var.as_deref(),
            written_list: &written_list,
            promotable: state.promotable,
            created_temps: state.created_temps,
        };
        let mut current_inputs: Vec<String> = graph
            .edges(stmt)
            .iter()
            .filter_map(|e| match e.slot() {
                Slot::Input(_) => Some(e.child.clone()),
                _ => None,
            })
            .collect();
        // 固定按输入名顺序遍历，保证选出的首节点和计数顺序稳定。
        current_inputs.sort();
        for input_id in current_inputs {
            collect_candidates(graph, &input_id, &ctx, &mut order, &mut groups);
        }

        let Some(chosen) = groups
            .into_values()
            .filter(|g| g.ids.len() >= g.threshold)
            .max_by(|a, b| {
                a.size
                    .cmp(&b.size)
                    .then_with(|| b.first_order.cmp(&a.first_order))
            })
        else {
            break;
        };

        let Some(set_id) = extract_candidate_group(graph, &chosen.ids, stmt, state) else {
            break;
        };

        // 新插入的赋值语句里可能仍有独立的重复子表达式（例如 a[g + g + g] 中的 g）。
        process_statement(graph, &set_id, state);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PartTag {
    TopLevel,
    IfCond(usize),
    Branch(String),
}

struct Hit {
    id: String,
    size: usize,
    order: usize,
    guaranteed: bool,
    part: PartTag,
}

#[derive(Default)]
struct StmtScan {
    writes: StmtWrites,
    hits: HashMap<(CandidateKind, String), Vec<Hit>>,
    max_path_reads: HashMap<(CandidateKind, String), usize>,
    deps: HashMap<(CandidateKind, String), ExprDeps>,
}

#[allow(clippy::too_many_arguments)]
fn scan_expr_hits(
    graph: &Graph,
    node: &str,
    promotable: &BTreeSet<String>,
    created_temps: &HashSet<String>,
    guaranteed: bool,
    part: &PartTag,
    order: &mut usize,
    hits: &mut HashMap<(CandidateKind, String), Vec<Hit>>,
    deps_map: &mut HashMap<(CandidateKind, String), ExprDeps>,
    local_counts: &mut HashMap<(CandidateKind, String), usize>,
) -> (String, usize) {
    let my_order = *order;
    *order += 1;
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

    let mut size = 1;
    let mut child_keys = Vec::with_capacity(input_edges.len());
    for (input_name, child_id) in input_edges {
        let (child_key, child_size) = scan_expr_hits(
            graph,
            &child_id,
            promotable,
            created_temps,
            guaranteed,
            part,
            order,
            hits,
            deps_map,
            local_counts,
        );
        size += child_size;
        child_keys.push((input_name, child_key));
    }

    let key = node_expr_key(graph, node, &child_keys);

    let candidate_kind = match kind {
        "variables_get" => {
            let var_name = graph.field(node, "variable");
            (!var_name.is_empty()
                && !is_descriptor(var_name)
                && !promotable.contains(var_name)
                && !created_temps.contains(var_name))
            .then_some(CandidateKind::GlobalVar)
        }
        "list_item" => (valid_list_item_node(graph, node) && pure_expression(graph, node))
            .then_some(CandidateKind::ListItem),
        "list_length" => (graph.input(node, "list").is_some() && pure_expression(graph, node))
            .then_some(CandidateKind::ListLength),
        _ => None,
    };

    if let Some(ck) = candidate_kind {
        let ck_key = (ck, key.clone());
        let deps = deps_map.entry(ck_key.clone()).or_insert_with(|| match ck {
            CandidateKind::GlobalVar => {
                let mut d = ExprDeps::default();
                d.vars
                    .insert(VarRef::Global(graph.field(node, "variable").to_owned()));
                d
            }
            CandidateKind::ListItem | CandidateKind::ListLength => collect_expr_deps(graph, node),
        });
        if !deps.unsafe_dep {
            hits.entry(ck_key.clone()).or_default().push(Hit {
                id: node.to_owned(),
                size,
                order: my_order,
                guaranteed,
                part: part.clone(),
            });
            *local_counts.entry(ck_key).or_default() += 1;
        }
    }

    (key, size)
}

#[allow(clippy::too_many_arguments)]
fn scan_r_chain(
    graph: &Graph,
    first: Option<&str>,
    promotable: &BTreeSet<String>,
    created_temps: &HashSet<String>,
    guaranteed: bool,
    outer_part: Option<&PartTag>,
    order: &mut usize,
    hits: &mut HashMap<(CandidateKind, String), Vec<Hit>>,
    deps_map: &mut HashMap<(CandidateKind, String), ExprDeps>,
    sum_counts: &mut HashMap<(CandidateKind, String), usize>,
) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let mut counts = HashMap::new();
        scan_r_stmt(
            graph,
            &stmt,
            promotable,
            created_temps,
            guaranteed,
            outer_part,
            order,
            hits,
            deps_map,
            &mut counts,
        );
        for (k, c) in counts {
            *sum_counts.entry(k).or_default() += c;
        }
        current = graph.next(&stmt).map(str::to_owned);
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_r_stmt(
    graph: &Graph,
    stmt: &str,
    promotable: &BTreeSet<String>,
    created_temps: &HashSet<String>,
    guaranteed: bool,
    outer_part: Option<&PartTag>,
    order: &mut usize,
    hits: &mut HashMap<(CandidateKind, String), Vec<Hit>>,
    deps_map: &mut HashMap<(CandidateKind, String), ExprDeps>,
    max_counts: &mut HashMap<(CandidateKind, String), usize>,
) {
    let kind = graph.kind(stmt);
    if kind == "controls_if" {
        let mut indices: BTreeSet<usize> = BTreeSet::new();
        for edge in graph.edges(stmt) {
            match edge.slot() {
                Slot::Input(name) => {
                    if let Some(m) = name.strip_prefix("IF").and_then(|s| s.parse().ok()) {
                        indices.insert(m);
                    }
                }
                Slot::Statement(name) => {
                    if let Some(m) = name.strip_prefix("DO").and_then(|s| s.parse().ok()) {
                        indices.insert(m);
                    }
                }
                _ => {}
            }
        }
        let branch_indices: Vec<usize> = indices.into_iter().collect();
        let mut if_counts: Vec<HashMap<(CandidateKind, String), usize>> =
            Vec::with_capacity(branch_indices.len());
        let mut do_counts: Vec<HashMap<(CandidateKind, String), usize>> =
            Vec::with_capacity(branch_indices.len());
        let mut seen_keys: HashSet<(CandidateKind, String)> = HashSet::new();

        for &m in &branch_indices {
            let mut ic = HashMap::new();
            if let Some(if_id) = graph.input(stmt, &format!("IF{m}")) {
                let part = outer_part.cloned().unwrap_or(PartTag::IfCond(m));
                scan_expr_hits(
                    graph,
                    if_id,
                    promotable,
                    created_temps,
                    guaranteed && m == 0,
                    &part,
                    order,
                    hits,
                    deps_map,
                    &mut ic,
                );
            }
            seen_keys.extend(ic.keys().cloned());
            if_counts.push(ic);

            let mut dc = HashMap::new();
            let slot_name = format!("DO{m}");
            if let Some(do_head) = graph.statement(stmt, &slot_name) {
                let part = outer_part.cloned().unwrap_or(PartTag::Branch(slot_name));
                scan_r_chain(
                    graph,
                    Some(do_head),
                    promotable,
                    created_temps,
                    false,
                    Some(&part),
                    order,
                    hits,
                    deps_map,
                    &mut dc,
                );
            }
            seen_keys.extend(dc.keys().cloned());
            do_counts.push(dc);
        }

        let mut else_counts = HashMap::new();
        if let Some(else_head) = graph.statement(stmt, "ELSE") {
            let part = outer_part
                .cloned()
                .unwrap_or_else(|| PartTag::Branch("ELSE".into()));
            scan_r_chain(
                graph,
                Some(else_head),
                promotable,
                created_temps,
                false,
                Some(&part),
                order,
                hits,
                deps_map,
                &mut else_counts,
            );
            seen_keys.extend(else_counts.keys().cloned());
        }

        for k in seen_keys {
            let mut best_path = 0usize;
            let mut cond_prefix = 0usize;
            for (ic, dc) in if_counts.iter().zip(do_counts.iter()) {
                cond_prefix += ic.get(&k).copied().unwrap_or(0);
                let d_val = dc.get(&k).copied().unwrap_or(0);
                best_path = best_path.max(cond_prefix + d_val);
            }
            let e_val = else_counts.get(&k).copied().unwrap_or(0);
            best_path = best_path.max(cond_prefix + e_val);
            *max_counts.entry(k).or_default() += best_path;
        }
    } else if kind == "warp" {
        if let Some(do_head) = graph.statement(stmt, "DO") {
            let part = outer_part
                .cloned()
                .unwrap_or_else(|| PartTag::Branch("DO".into()));
            scan_r_chain(
                graph,
                Some(do_head),
                promotable,
                created_temps,
                guaranteed,
                Some(&part),
                order,
                hits,
                deps_map,
                max_counts,
            );
        }
    } else {
        let mut input_edges: Vec<(String, String)> = graph
            .edges(stmt)
            .iter()
            .filter_map(|e| match e.slot() {
                Slot::Input(name) => Some((name, e.child.clone())),
                _ => None,
            })
            .collect();
        input_edges.sort_by(|a, b| a.0.cmp(&b.0));
        let part = outer_part.cloned().unwrap_or(PartTag::TopLevel);
        for (_, input_id) in input_edges {
            scan_expr_hits(
                graph,
                &input_id,
                promotable,
                created_temps,
                guaranteed,
                &part,
                order,
                hits,
                deps_map,
                max_counts,
            );
        }
    }
}

fn scan_seg_statement(
    graph: &Graph,
    stmt: &str,
    promotable: &BTreeSet<String>,
    created_temps: &HashSet<String>,
    order: &mut usize,
) -> StmtScan {
    let mut scan = StmtScan::default();
    collect_writes_in_stmt(graph, stmt, &mut scan.writes);
    scan_r_stmt(
        graph,
        stmt,
        promotable,
        created_temps,
        true,
        None,
        order,
        &mut scan.hits,
        &mut scan.deps,
        &mut scan.max_path_reads,
    );
    scan
}

struct CrossChoice {
    first_stmt_idx: usize,
    size: usize,
    first_order: usize,
    ids: Vec<String>,
}

fn pick_cross_stmt_candidate(
    graph: &Graph,
    seg: &[String],
    scans: &[StmtScan],
) -> Option<CrossChoice> {
    let mut all_keys: HashSet<(CandidateKind, String)> = HashSet::new();
    for scan in scans {
        all_keys.extend(scan.hits.keys().cloned());
    }

    let mut best: Option<CrossChoice> = None;

    for ck_key in all_keys {
        let ck = ck_key.0;
        let deps = scans
            .iter()
            .find_map(|s| s.deps.get(&ck_key))
            .expect("candidate key must have deps");

        let mut run_ids: Vec<String> = Vec::new();
        let mut run_parts: HashSet<PartTag> = HashSet::new();
        let mut run_first_stmt = 0usize;
        let mut run_last_stmt = 0usize;
        let mut run_path_count = 0usize;
        let mut run_size = 0usize;
        let mut run_first_order = 0usize;
        let mut run_guaranteed = false;

        let flush_run = |best: &mut Option<CrossChoice>,
                         run_ids: &mut Vec<String>,
                         run_parts: &mut HashSet<PartTag>,
                         run_first_stmt: usize,
                         run_last_stmt: usize,
                         run_path_count: &mut usize,
                         run_size: usize,
                         run_first_order: usize,
                         run_guaranteed: &mut bool| {
            if run_ids.len() >= 2 && ck.cross_stmt_profitable(*run_path_count) {
                let valid_span = if run_first_stmt < run_last_stmt {
                    true
                } else {
                    graph.kind(&seg[run_first_stmt]) == "controls_if"
                        && run_parts.len() >= 2
                        && run_parts.contains(&PartTag::IfCond(0))
                };
                let safe_speculation = ck != CandidateKind::ListItem || *run_guaranteed;
                if valid_span && safe_speculation {
                    let take = match best {
                        None => true,
                        Some(cur) => {
                            run_size > cur.size
                                || (run_size == cur.size && run_first_order < cur.first_order)
                        }
                    };
                    if take {
                        *best = Some(CrossChoice {
                            first_stmt_idx: run_first_stmt,
                            size: run_size,
                            first_order: run_first_order,
                            ids: std::mem::take(run_ids),
                        });
                    }
                }
            }
            run_ids.clear();
            run_parts.clear();
            *run_path_count = 0;
            *run_guaranteed = false;
        };

        for (i, scan) in scans.iter().enumerate() {
            if deps.conflicts_with(&scan.writes) {
                flush_run(
                    &mut best,
                    &mut run_ids,
                    &mut run_parts,
                    run_first_stmt,
                    run_last_stmt,
                    &mut run_path_count,
                    run_size,
                    run_first_order,
                    &mut run_guaranteed,
                );
                continue;
            }
            if let Some(hits) = scan.hits.get(&ck_key)
                && !hits.is_empty()
            {
                if run_ids.is_empty() {
                    run_first_stmt = i;
                    run_size = hits[0].size;
                    run_first_order = hits[0].order;
                }
                run_last_stmt = i;
                run_path_count += scan.max_path_reads.get(&ck_key).copied().unwrap_or(0);
                for hit in hits {
                    run_ids.push(hit.id.clone());
                    run_parts.insert(hit.part.clone());
                    run_guaranteed |= hit.guaranteed;
                }
            }
        }

        flush_run(
            &mut best,
            &mut run_ids,
            &mut run_parts,
            run_first_stmt,
            run_last_stmt,
            &mut run_path_count,
            run_size,
            run_first_order,
            &mut run_guaranteed,
        );
    }

    best
}

fn process_segment(graph: &mut Graph, seg: &mut Vec<String>, state: &mut State<'_>) {
    loop {
        let mut order = 0usize;
        let scans: Vec<StmtScan> = seg
            .iter()
            .map(|stmt| {
                scan_seg_statement(
                    graph,
                    stmt,
                    state.promotable,
                    state.created_temps,
                    &mut order,
                )
            })
            .collect();

        let Some(chosen) = pick_cross_stmt_candidate(graph, seg, &scans) else {
            break;
        };
        let anchor = seg[chosen.first_stmt_idx].clone();
        let Some(set_id) = extract_candidate_group(graph, &chosen.ids, &anchor, state) else {
            break;
        };
        seg.insert(chosen.first_stmt_idx, set_id);
    }
}

fn process_chain(graph: &mut Graph, first: Option<&str>, state: &mut State<'_>) {
    let mut chain = Vec::new();
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let next = graph.next(&stmt).map(str::to_owned);
        chain.push(stmt);
        current = next;
    }

    // 1. 先按让出/循环/未知积木切分安全区间，做跨语句 CSE。
    let mut updated_chain = Vec::with_capacity(chain.len());
    let mut seg: Vec<String> = Vec::new();
    for stmt in chain {
        let mut r_guard = HashSet::new();
        if is_r_safe_stmt(graph, &stmt, true, &mut r_guard) {
            let ends_seg = is_cse_terminal_stmt(graph.kind(&stmt));
            seg.push(stmt);
            if ends_seg {
                process_segment(graph, &mut seg, state);
                updated_chain.append(&mut seg);
            }
        } else {
            if !seg.is_empty() {
                process_segment(graph, &mut seg, state);
                updated_chain.append(&mut seg);
            }
            updated_chain.push(stmt);
        }
    }
    if !seg.is_empty() {
        process_segment(graph, &mut seg, state);
        updated_chain.append(&mut seg);
    }

    // 2. 递归处理已知控制流槽位（不进入 tell / sync_tell），并做单语句 CSE 兜底。
    for stmt in updated_chain {
        if is_known_control_stmt(graph.kind(&stmt)) {
            let slot_heads: Vec<String> = graph
                .edges(&stmt)
                .iter()
                .filter(|e| matches!(e.slot(), Slot::Statement(_)))
                .map(|e| e.child.clone())
                .collect();
            for head in slot_heads {
                process_chain(graph, Some(&head), state);
            }
        }
        process_statement(graph, &stmt, state);
    }
}

pub(super) fn collect_used_names(
    initial: &BTreeSet<String>,
    workspaces: &[Workspace],
) -> HashSet<String> {
    let mut names: HashSet<String> = initial.iter().cloned().collect();
    for workspace in workspaces {
        for id in workspace.graph.ids() {
            if let Some(fields) = workspace
                .graph
                .block(&id)
                .and_then(|b| b.get("fields"))
                .and_then(Value::as_object)
            {
                for key in ["variable", "TEXT"] {
                    if let Some(name) = fields.get(key).and_then(Value::as_str) {
                        names.insert(name.to_owned());
                    }
                }
            }
        }
    }
    names
}

/// 对整份报告跑公共子表达式消除，返回提取的公共子表达式个数。
pub fn eliminate_common_subexpressions(report: &mut Value) -> usize {
    let initial: BTreeSet<String> = report
        .get("initialValues")
        .and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let mut workspaces: Vec<Workspace> = Vec::new();
    collect(report, false, &mut workspaces);

    let promotable = promotable_variables(&initial, &workspaces);
    let proc_to_owner = collect_exclusive_procs(&workspaces).proc_to_owner;
    let mut used_names = collect_used_names(&initial, &workspaces);
    let mut created_temps = HashSet::new();
    let mut next_id = 0;
    let mut cse_count = 0;

    for ws_idx in 0..workspaces.len() {
        let is_proc = workspaces[ws_idx].procedure;
        let roots = workspaces[ws_idx].graph.roots();
        for root in roots {
            let eligible = if is_proc {
                proc_to_owner.contains_key(&(ws_idx, root.clone()))
            } else {
                !workspaces[ws_idx]
                    .graph
                    .kind(&root)
                    .starts_with("procedures_")
            };
            if !eligible {
                continue;
            }
            let Some(body) = body_of(&workspaces[ws_idx].graph, &root) else {
                continue;
            };
            let first = match body {
                Body::Next => workspaces[ws_idx].graph.next(&root).map(str::to_owned),
                Body::Slot(slot) => workspaces[ws_idx]
                    .graph
                    .statement(&root, &slot)
                    .map(str::to_owned),
            };
            if first.is_none() {
                continue;
            }

            let saved_graph = workspaces[ws_idx].graph.clone();
            let saved_cse_count = cse_count;
            let mut root_temps = Vec::new();
            {
                let mut state = State {
                    used_names: &mut used_names,
                    created_temps: &mut created_temps,
                    root_temps: &mut root_temps,
                    promotable: &promotable,
                    next_id: &mut next_id,
                    cse_count: &mut cse_count,
                };
                process_chain(&mut workspaces[ws_idx].graph, first.as_deref(), &mut state);
            }

            if !root_temps.is_empty() {
                workspaces[ws_idx].graph.remove_unreachable();
                let after_promotable = promotable_variables(&initial, &workspaces);
                if !root_temps.iter().all(|t| after_promotable.contains(t)) {
                    workspaces[ws_idx].graph = saved_graph;
                    cse_count = saved_cse_count;
                    for t in &root_temps {
                        created_temps.remove(t);
                    }
                }
            }
        }
        workspaces[ws_idx].graph.remove_unreachable();
    }

    if cse_count > 0 {
        write_back(report, &mut workspaces.iter_mut());
    }
    cse_count
}
