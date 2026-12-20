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

fn propagate_and_fold(report: &mut Value, total_stats: &mut Stats) -> usize {
    let mut propagated = 0;
    loop {
        let round = crate::mir::constprop::propagate_constants(report);
        if round == 0 {
            break;
        }
        propagated += round;
        optimize_workspaces(report, total_stats);
    }
    propagated
}

/// 编译成 Kitten N 时的完整优化：在 [`optimize_report`] 之后，做常量传播与折叠、
/// 单次使用前推、无用存储删除、全局写下沉、列表批量初始化、循环不变读/复合纯表达式外提、CSE（与二次外提），
/// 最后把只在一个脚本里用的编译器临时变量改成官方脚本变量（见 `crate::mir::storage`）。
/// 其他输出（工作区 JSON、Kitten 4）不认脚本变量，只用 [`optimize_report`]。
pub fn optimize_report_for_kn(report: &Value) -> Value {
    optimize_report_for_kn_template(report, &Value::Null)
}

/// Existing getVar/listItem calls can reference a template's cloud data by
/// name or by ID without an explicit TS declaration. Include both forms in
/// the MIR analysis, without re-declaring or copying any template values.
pub fn optimize_report_for_kn_template(report: &Value, template: &Value) -> Value {
    let mut report = optimize_report(report);
    let protected: Vec<_> = template
        .pointer("/variables/variablesDict")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, v)| {
            matches!(
                v["type"].as_str(),
                Some("public" | "private" | "private_list")
            )
        })
        .flat_map(|(id, v)| [Some(id.as_str()), v["name"].as_str()])
        .flatten()
        .map(|name| json!({"name":name}))
        .collect();
    let has_declarations = report.get("cloudData").is_some();
    let mut added = 0;
    if !protected.is_empty()
        && let Some(obj) = report.as_object_mut()
        && let Some(data) = obj
            .entry("cloudData")
            .or_insert_with(|| json!([]))
            .as_array_mut()
    {
        added = protected.len();
        data.extend(protected);
    }
    let mut total_stats = Stats {
        constant_folded: report["optimization"]["constantFolded"]
            .as_u64()
            .unwrap_or(0) as usize,
        dead_removed: report["optimization"]["deadRemoved"].as_u64().unwrap_or(0) as usize,
        simplified: report["optimization"]["simplified"].as_u64().unwrap_or(0) as usize,
    };

    let mut propagated = propagate_and_fold(&mut report, &mut total_stats);
    let local_sums = crate::mir::bulk::fold_local_sums(&mut report);
    if local_sums > 0 {
        propagated += propagate_and_fold(&mut report, &mut total_stats);
    }
    let forwarded = crate::mir::forward::forward_single_use(&mut report);
    if forwarded > 0 {
        optimize_workspaces(&mut report, &mut total_stats);
        propagated += propagate_and_fold(&mut report, &mut total_stats);
    }
    let dead_stores = crate::mir::constprop::eliminate_dead_stores(&mut report);
    let sunk = crate::mir::sink::sink_globals(&mut report);
    // Check list ownership before LICM or CSE introduces new reference aliases.
    let (bulk_fills, buffered, slots) = crate::mir::bulk::batch_list_writes(&mut report);
    // Keep zero-based dense fills recognizable until the bulk pass has run.
    let (mut hoisted, indices) = crate::mir::hoist::reduce_indices_and_hoist(&mut report);
    let cse = crate::mir::cse::eliminate_common_subexpressions(&mut report);
    hoisted += crate::mir::hoist::hoist_warp_reads(&mut report);
    let promoted = crate::mir::storage::promote_temporaries(&mut report);
    if added > 0
        && let Some(data) = report["cloudData"].as_array_mut()
    {
        data.truncate(data.len() - added);
        if !has_declarations {
            report.as_object_mut().unwrap().remove("cloudData");
        }
    }
    if let Some(stats) = report
        .get_mut("optimization")
        .and_then(Value::as_object_mut)
    {
        stats.insert("constantFolded".into(), json!(total_stats.constant_folded));
        stats.insert("deadRemoved".into(), json!(total_stats.dead_removed));
        stats.insert("simplified".into(), json!(total_stats.simplified));
        stats.insert("forwarded".into(), json!(forwarded));
        stats.insert("propagated".into(), json!(propagated));
        stats.insert("deadStores".into(), json!(dead_stores));
        stats.insert("cse".into(), json!(cse));
        stats.insert("sunk".into(), json!(sunk));
        if local_sums > 0 {
            stats.insert("localSums".into(), json!(local_sums));
        }
        if indices > 0 {
            stats.insert("indexReductions".into(), json!(indices));
        }
        stats.insert("hoisted".into(), json!(hoisted));
        stats.insert("scriptVariables".into(), json!(promoted));
        if bulk_fills != 0 {
            stats.insert("bulkFills".into(), json!(bulk_fills));
        }
        if buffered != 0 {
            stats.insert("bufferedLists".into(), json!(buffered));
        }
        if slots != 0 {
            stats.insert("scalarSlots".into(), json!(slots));
        }
    }
    report
}
