//! 性能退化器（整活功能）：`--pessimize`。
//!
//! 和优化反着来：在每条语句前插入若干次「给一个没人用的全局变量赋 0」。
//! 官方 Kitten N 运行时每写一次全局变量都要同步发一次 `variable_update` 事件，
//! 单次约 7.4 µs（见 docs/compiler-ir-design.md），所以作品会按语句数成比例变慢。
//!
//! 插入的变量只写不读，名字带 `__nekoc_` 前缀，不会和用户变量重名，也没有任何积木
//! 监听它，因此作品的运行结果不变，只是变慢。只在最后一步运行，避免被优化 pass 删掉。
use super::Graph;
use super::storage::{Workspace, collect, write_back};
use serde_json::{Map, Value, json};

/// 被反复写入的全局变量名。
pub const TAX_VARIABLE: &str = "__nekoc_pessimize_tax";

fn tax_block(graph: &mut Graph) -> String {
    let set_id = graph.fresh_id("kn-pessimize-set-");
    let mut set_block = Map::new();
    set_block.insert("type".into(), json!("variables_set"));
    set_block.insert("fields".into(), json!({"variable": TAX_VARIABLE}));
    set_block.insert("is_output".into(), json!(false));
    graph.add_block(&set_id, set_block);

    let num_id = graph.fresh_id("kn-pessimize-num-");
    let mut num_block = Map::new();
    num_block.insert("type".into(), json!("math_number"));
    num_block.insert("fields".into(), json!({"NUM": "0"}));
    num_block.insert("is_output".into(), json!(true));
    graph.add_block(&num_id, num_block);
    graph.connect_input(&set_id, &num_id, "value");
    set_id
}

/// 在一个工作区的每条语句前插入 `level` 次全局写入，返回插入的积木数。
fn tax_graph(graph: &mut Graph, level: u32) -> usize {
    // 先收集所有「被 next 或语句槽指向」的语句及其入边，避免边插边找时反复扫描。
    let mut targets = Vec::new();
    for parent in graph.edge_order.clone() {
        let Some(edges) = graph.edges.get(&parent) else {
            continue;
        };
        for (index, edge) in edges.iter().enumerate() {
            let in_chain = match edge.raw["type"].as_str() {
                Some("next") => true,
                Some("input") => edge.raw["input_type"] == "statement",
                _ => false,
            };
            let is_statement = graph
                .blocks
                .get(&edge.child)
                .is_some_and(|b| b.get("is_output") != Some(&Value::Bool(true)));
            if in_chain && is_statement {
                targets.push((parent.clone(), index, edge.child.clone()));
            }
        }
    }

    let mut inserted = 0;
    for (parent, index, stmt) in targets {
        let mut first: Option<String> = None;
        let mut last: Option<String> = None;
        for _ in 0..level {
            let set_id = tax_block(graph);
            match &last {
                Some(prev) => graph.push_edge(prev, &set_id, json!({"type": "next"})),
                None => first = Some(set_id.clone()),
            }
            last = Some(set_id);
            inserted += 1;
        }
        let (Some(first), Some(last)) = (first, last) else {
            continue;
        };
        // 入边原样保留（next 或语句槽），只把它改指向插入链的开头。
        graph.edges.get_mut(&parent).unwrap()[index].child = first.clone();
        graph.set_parent(&first, &parent);
        graph.push_edge(&last, &stmt, json!({"type": "next"}));
    }
    inserted
}

/// 对整份报告做性能退化，返回插入的全局写入次数（按积木计）。
pub fn pessimize_report(report: &mut Value, level: u32) -> usize {
    if level == 0 {
        return 0;
    }
    let mut workspaces: Vec<Workspace> = Vec::new();
    collect(report, false, &mut workspaces);
    let inserted = workspaces
        .iter_mut()
        .map(|ws| tax_graph(&mut ws.graph, level))
        .sum();
    write_back(report, &mut workspaces.iter_mut());
    if let Some(stats) = report
        .as_object_mut()
        .map(|r| r.entry("optimization").or_insert_with(|| json!({})))
        .and_then(Value::as_object_mut)
    {
        stats.insert("pessimized".into(), json!(inserted));
    }
    inserted
}
