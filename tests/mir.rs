//! MIR 中端：抬升再降回必须无损；常量折叠只在结果确定时改写。
use nekoc::mir::{self, Graph};
use serde_json::{Value, json};
use std::fs;

fn workspaces(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            if let Some(data) = map.get("workspaceData") {
                out.push(data.clone());
            }
            map.iter()
                .filter(|(k, _)| *k != "workspaceData")
                .for_each(|(_, v)| workspaces(v, out));
        }
        Value::Array(items) => items.iter().for_each(|v| workspaces(v, out)),
        _ => {}
    }
}

#[test]
fn lift_then_lower_is_byte_identical_for_compiled_samples() {
    let dir = tempfile::tempdir().unwrap();
    let mut checked = 0;
    for entry in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/samples")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("ts") {
            continue;
        }
        let out = dir.path().join("report.json");
        // 有的样例故意用到不支持的写法，编译失败的跳过；只验证能编译的。
        if nekoc::ts_frontend::compile_ts(&path, &out).is_err() {
            continue;
        }
        let report: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
        let mut found = Vec::new();
        workspaces(&report, &mut found);
        for workspace in found {
            let graph = Graph::lift(&workspace)
                .unwrap_or_else(|| panic!("lift failed: {}", path.display()));
            let lowered = graph.lower(&workspace);
            assert_eq!(
                serde_json::to_string(&lowered).unwrap(),
                serde_json::to_string(&workspace).unwrap(),
                "{}",
                path.display()
            );
            checked += 1;
        }
    }
    assert!(checked >= 20, "only {checked} workspaces checked");
}

fn num(id: &str, parent: &str, n: &str) -> (String, Value) {
    (
        id.into(),
        json!({"id": id, "type": "math_number", "parent_id": parent, "fields": {"NUM": n}, "is_output": true}),
    )
}

fn block(id: &str, parent: &str, kind: &str, fields: Value, output: bool) -> (String, Value) {
    (
        id.into(),
        json!({"id": id, "type": kind, "parent_id": parent, "fields": fields, "is_output": output}),
    )
}

fn input(name: &str) -> Value {
    json!({"type": "input", "input_name": name, "input_type": "value"})
}

fn statement(name: &str) -> Value {
    json!({"type": "input", "input_name": name, "input_type": "statement"})
}

/// 帽子 → if (1 < 2) { x = 2 * 3 } else { x = 0 } → y = 1
fn if_workspace(op: &str, else_mutation: &str) -> Value {
    let blocks: serde_json::Map<String, Value> = [
        block("hat", "", "on_running_group_activated", json!({}), false),
        {
            let (id, mut b) = block("if", "hat", "controls_if", json!({}), false);
            b["mutation"] = json!(else_mutation);
            (id, b)
        },
        block("cmp", "if", "logic_compare", json!({"OP": op}), true),
        num("c1", "cmp", "1"),
        num("c2", "cmp", "2"),
        block(
            "setx",
            "if",
            "variables_set",
            json!({"variable": "x"}),
            false,
        ),
        block(
            "mul",
            "setx",
            "math_arithmetic",
            json!({"type": "multiply"}),
            true,
        ),
        num("m1", "mul", "2"),
        num("m2", "mul", "3"),
        block(
            "setx0",
            "if",
            "variables_set",
            json!({"variable": "x"}),
            false,
        ),
        num("zero", "setx0", "0"),
        block(
            "sety",
            "if",
            "variables_set",
            json!({"variable": "y"}),
            false,
        ),
        num("one", "sety", "1"),
    ]
    .into_iter()
    .collect();
    json!({
        "blocks": blocks,
        "connections": {
            "hat": {"if": {"type": "next"}},
            "if": {"cmp": input("IF0"), "setx": statement("DO0"), "setx0": statement("ELSE"), "sety": {"type": "next"}},
            "cmp": {"c1": input("A"), "c2": input("B")},
            "setx": {"mul": input("value")},
            "mul": {"m1": input("A"), "m2": input("B")},
            "setx0": {"zero": input("value")},
            "sety": {"one": input("value")},
        },
        "comments": {"keep": true},
    })
}

#[test]
fn constant_if_is_replaced_by_the_taken_branch() {
    let (out, stats) =
        mir::optimize_workspace(&if_workspace("LT", "<mutation else=\"1\"></mutation>"));
    let graph = Graph::lift(&out).unwrap();
    // 帽子 → x = 6 → y = 1，if 和 else 分支都被删掉。
    assert_eq!(graph.next("hat"), Some("setx"));
    assert_eq!(graph.next("setx"), Some("sety"));
    assert_eq!(graph.kind("mul"), "math_number");
    assert_eq!(graph.field("mul", "NUM"), "6");
    assert!(graph.block("if").is_none() && graph.block("setx0").is_none());
    assert_eq!(graph.block("setx").unwrap()["parent_id"], "hat");
    assert_eq!(graph.block("sety").unwrap()["parent_id"], "setx");
    assert_eq!(out["comments"], json!({"keep": true}));
    assert_eq!(stats.constant_folded, 2);
    assert_eq!(stats.simplified, 1);

    // 条件为假时走 else 分支。
    let (out, _) = mir::optimize_workspace(&if_workspace("GT", "<mutation else=\"1\"></mutation>"));
    let graph = Graph::lift(&out).unwrap();
    assert_eq!(graph.next("hat"), Some("setx0"));
    assert_eq!(graph.next("setx0"), Some("sety"));
    assert!(graph.block("setx").is_none());
}

#[test]
fn false_if_without_else_disappears() {
    let mut workspace = if_workspace("EQ", "");
    workspace["connections"]["if"]
        .as_object_mut()
        .unwrap()
        .remove("setx0");
    let (out, _) = mir::optimize_workspace(&workspace);
    let graph = Graph::lift(&out).unwrap();
    assert_eq!(graph.next("hat"), Some("sety"));
    assert_eq!(graph.block("sety").unwrap()["parent_id"], "hat");
}

#[test]
fn non_constant_or_elseif_conditions_are_kept() {
    let mut workspace = if_workspace("LT", "<mutation elseif=\"1\" else=\"1\"></mutation>");
    let (out, _) = mir::optimize_workspace(&workspace);
    assert!(
        Graph::lift(&out).unwrap().block("if").is_some(),
        "elseif chain must stay"
    );

    workspace = if_workspace("LT", "");
    workspace["blocks"]["c1"] = json!({"id": "c1", "type": "variables_get", "parent_id": "cmp", "fields": {"variable": "v"}, "is_output": true});
    let (out, _) = mir::optimize_workspace(&workspace);
    let graph = Graph::lift(&out).unwrap();
    assert_eq!(graph.kind("cmp"), "logic_compare");
    assert!(graph.block("if").is_some());
}

#[test]
fn logic_and_negate_fold_only_boolean_literals() {
    let blocks: serde_json::Map<String, Value> = [
        block("hat", "", "on_running_group_activated", json!({}), false),
        block(
            "set",
            "hat",
            "variables_set",
            json!({"variable": "b"}),
            false,
        ),
        block("not", "set", "logic_negate", json!({}), true),
        block(
            "and",
            "not",
            "logic_operation",
            json!({"type": "and"}),
            true,
        ),
        block("t", "and", "logic_boolean", json!({"BOOL": "true"}), true),
        block("f", "and", "logic_boolean", json!({"BOOL": "false"}), true),
    ]
    .into_iter()
    .collect();
    let workspace = json!({"blocks": blocks, "connections": {
        "hat": {"set": {"type": "next"}},
        "set": {"not": input("value")},
        "not": {"and": input("logic")},
        "and": {"t": input("A"), "f": input("B")},
    }});
    let (out, stats) = mir::optimize_workspace(&workspace);
    let graph = Graph::lift(&out).unwrap();
    assert_eq!(graph.kind("not"), "logic_boolean");
    assert_eq!(graph.field("not", "BOOL"), "true");
    assert_eq!(stats.constant_folded, 2);
    assert_eq!(graph.len(), 3);
}

#[test]
fn division_by_zero_and_identity_on_non_numbers_are_left_alone() {
    let blocks: serde_json::Map<String, Value> = [
        block("hat", "", "on_running_group_activated", json!({}), false),
        block(
            "set",
            "hat",
            "variables_set",
            json!({"variable": "a"}),
            false,
        ),
        block(
            "div",
            "set",
            "math_arithmetic",
            json!({"type": "divide"}),
            true,
        ),
        num("n", "div", "1"),
        num("z", "div", "0"),
        block(
            "set2",
            "set",
            "variables_set",
            json!({"variable": "b"}),
            false,
        ),
        block(
            "mul",
            "set2",
            "math_arithmetic",
            json!({"type": "multiply"}),
            true,
        ),
        block("v", "mul", "variables_get", json!({"variable": "s"}), true),
        num("o", "mul", "1"),
    ]
    .into_iter()
    .collect();
    let workspace = json!({"blocks": blocks, "connections": {
        "hat": {"set": {"type": "next"}},
        "set": {"div": input("value"), "set2": {"type": "next"}},
        "div": {"n": input("A"), "z": input("B")},
        "set2": {"mul": input("value")},
        "mul": {"v": input("A"), "o": input("B")},
    }});
    let (out, stats) = mir::optimize_workspace(&workspace);
    assert_eq!(stats, mir::Stats::default());
    assert_eq!(out, workspace);
}

#[test]
fn branch_ending_in_a_terminal_block_is_not_spliced_before_following_code() {
    let mut workspace = if_workspace("LT", "<mutation else=\"1\"></mutation>");
    // then 分支末尾是删除克隆（Kitten N 里没有 next 接口），if 后面还有 y = 1。
    workspace["blocks"]["setx"] = json!({"id": "setx", "type": "dispose_clone", "parent_id": "if", "fields": {}, "is_output": false});
    workspace["connections"]
        .as_object_mut()
        .unwrap()
        .remove("setx");
    let (out, _) = mir::optimize_workspace(&workspace);
    let graph = Graph::lift(&out).unwrap();
    assert_eq!(graph.next("hat"), Some("if"));
    assert_eq!(graph.next("if"), Some("sety"));
    assert!(graph.next("setx").is_none());
}
