//! 公共子表达式消除（CSE）：在同一条普通语句的纯输入表达式树里，把重复读取的
//! 全局变量（>= 3 次）、同一列表项（>= 2 次）或同一列表长度（>= 2 次）提到该语句前
//! 的新建脚本变量里。
//!
//! 必须满足 [`super::storage`] 的提升条件（单个事件脚本、不在过程定义里、非循环条件等）
//! 才改写；不满足时创建全局临时变量反而更慢。
use super::storage::{
    Body, Workspace, body_of, collect, is_descriptor, promotable_variables, write_back,
};
use super::{Graph, Slot};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// 可以出现在被消除语句输入里的纯表达式积木（无副作用、不会让出、不调用自制积木）。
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

fn pure_expression(graph: &Graph, root: &str) -> bool {
    let mut pending = vec![root.to_owned()];
    while let Some(id) = pending.pop() {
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum WrittenList {
    None,
    Named(String),
    Any,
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

    let block = graph.block(node);
    let fields = block
        .and_then(|b| b.get("fields"))
        .map(canonical_json)
        .unwrap_or(Value::Null);
    let mutation = block
        .and_then(|b| b.get("mutation"))
        .cloned()
        .unwrap_or(Value::Null);
    let key = json!([kind, fields, mutation, child_keys]).to_string();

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
        "list_item" => {
            let has_index =
                graph.field(node, "item") == "last" || graph.input(node, "list_index").is_some();
            graph
                .input(node, "list")
                .filter(|list_id| has_index && !list_conflicts(graph, list_id, ctx.written_list))
                .map(|_| CandidateKind::ListItem)
        }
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
                return candidate;
            }
        }
    }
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

        let Some((parent_0, _)) = graph.incoming(&chosen.ids[0]) else {
            break;
        };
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

        if !graph.redirect(&parent_0, &chosen.ids[0], &get_0) {
            break;
        }
        graph.connect_input(&set_id, &chosen.ids[0], "value");

        for dup_id in &chosen.ids[1..] {
            graph.replace_with_literal(dup_id, "variables_get", json!({"variable": temp_name}));
            if let Some(block) = graph.blocks.get_mut(dup_id) {
                block.remove("is_shadow");
            }
        }

        if !graph.insert_before(stmt, &set_id) {
            break;
        }
        *state.cse_count += 1;

        // 新插入的赋值语句里可能仍有独立的重复子表达式（例如 a[g + g + g] 中的 g）。
        process_statement(graph, &set_id, state);
    }
}

fn process_chain(graph: &mut Graph, first: Option<&str>, state: &mut State<'_>) {
    let mut current = first.map(str::to_owned);
    let mut guard = HashSet::new();
    while let Some(stmt) = current {
        if !guard.insert(stmt.clone()) {
            break;
        }
        let next = graph.next(&stmt).map(str::to_owned);
        let slot_heads: Vec<String> = graph
            .edges(&stmt)
            .iter()
            .filter(|e| matches!(e.slot(), Slot::Statement(_)))
            .map(|e| e.child.clone())
            .collect();
        for head in slot_heads {
            process_chain(graph, Some(&head), state);
        }
        process_statement(graph, &stmt, state);
        current = next;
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
    let mut used_names = collect_used_names(&initial, &workspaces);
    let mut created_temps = HashSet::new();
    let mut next_id = 0;
    let mut cse_count = 0;

    for workspace in &mut workspaces {
        if workspace.procedure {
            continue;
        }
        let graph = &mut workspace.graph;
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
            let mut state = State {
                used_names: &mut used_names,
                created_temps: &mut created_temps,
                promotable: &promotable,
                next_id: &mut next_id,
                cse_count: &mut cse_count,
            };
            process_chain(graph, first.as_deref(), &mut state);
        }
        graph.remove_unreachable();
    }

    write_back(report, &mut workspaces.iter_mut());
    cse_count
}
