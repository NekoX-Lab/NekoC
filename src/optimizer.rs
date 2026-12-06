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
