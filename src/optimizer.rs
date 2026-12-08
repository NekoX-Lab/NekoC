//! `--optimize` 的入口：对报告里每个 `workspaceData` 跑 MIR 中端的 pass（见 `crate::mir`）。
use crate::mir::{self, Stats};
use serde_json::{Map, Value, json};

fn optimize_workspaces(value: &mut Value, total: &mut Stats) {
    match value {
        Value::Object(object) => {
            if let Some(data) = object.get_mut("workspaceData") {
                let (optimized, stats) = mir::optimize_workspace(data);
                *data = optimized;
                total.add(&stats);
                let block_count = data["blocks"].as_object().map(Map::len);
                let connection_count = data["connections"].as_object().map(|edges| {
                    edges
                        .values()
                        .filter_map(Value::as_object)
                        .map(Map::len)
                        .sum::<usize>()
                });
                if let Some(summary) = object.get_mut("summary").and_then(Value::as_object_mut) {
                    if let Some(count) = block_count {
                        summary.insert("blocks".into(), json!(count));
                    }
                    if let Some(count) = connection_count {
                        summary.insert("connections".into(), json!(count));
                    }
                }
            }
            for (key, child) in object {
                if key != "workspaceData" {
                    optimize_workspaces(child, total);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                optimize_workspaces(item, total);
            }
        }
        _ => {}
    }
}

pub fn optimize_report(report: &Value) -> Value {
    let mut report = report.clone();
    let mut stats = Stats::default();
    optimize_workspaces(&mut report, &mut stats);
    if let Some(object) = report.as_object_mut() {
        object.insert(
            "optimization".into(),
            json!({
                "constantFolded": stats.constant_folded,
                "deadRemoved": stats.dead_removed,
                "simplified": stats.simplified,
            }),
        );
    }
    report
}

/// 编译成 Kitten N 时的完整优化：在 [`optimize_report`] 之后，把只在一个脚本里用的
/// 编译器临时变量改成官方脚本变量（见 `crate::mir::storage`）。其他输出（工作区 JSON、
/// Kitten 4）不认脚本变量，只用 [`optimize_report`]。
pub fn optimize_report_for_kn(report: &Value) -> Value {
    let mut report = optimize_report(report);
    let forwarded = crate::mir::forward::forward_single_use(&mut report);
    let cse = crate::mir::cse::eliminate_common_subexpressions(&mut report);
    let sunk = crate::mir::sink::sink_globals(&mut report);
    let hoisted = crate::mir::hoist::hoist_warp_reads(&mut report);
    let promoted = crate::mir::storage::promote_temporaries(&mut report);
    if let Some(stats) = report
        .get_mut("optimization")
        .and_then(Value::as_object_mut)
    {
        stats.insert("forwarded".into(), json!(forwarded));
        stats.insert("cse".into(), json!(cse));
        stats.insert("sunk".into(), json!(sunk));
        stats.insert("hoisted".into(), json!(hoisted));
        stats.insert("scriptVariables".into(), json!(promoted));
    }
    report
}
