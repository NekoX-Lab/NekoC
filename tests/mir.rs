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

mod storage {
    use super::{block, input, statement};
    use nekoc::mir::{Graph, storage};
    use serde_json::{Value, json};

    const X: &str = "__nekoc_ts_1_x";

    fn var(id: &str, parent: &str, kind: &str, name: &str) -> (String, Value) {
        block(
            id,
            parent,
            kind,
            json!({"variable": name}),
            kind == "variables_get",
        )
    }

    /// 帽子 → 依次接上 `chain` 里的语句；`extra` 是额外积木，`edges` 是额外连线。
    fn report(
        chain: &[&str],
        blocks: Vec<(String, Value)>,
        mut edges: serde_json::Map<String, Value>,
    ) -> Value {
        let mut all: serde_json::Map<String, Value> = [block(
            "hat",
            "",
            "on_running_group_activated",
            json!({}),
            false,
        )]
        .into_iter()
        .collect();
        all.extend(blocks);
        let mut previous = "hat".to_owned();
        for id in chain {
            edges.entry(previous.clone()).or_insert_with(|| json!({}))[*id] =
                json!({"type": "next"});
            previous = (*id).to_owned();
        }
        json!({"workspaceData": {"blocks": all, "connections": edges}, "initialValues": {"total": 0}, "procedures": []})
    }

    fn edges(pairs: &[(&str, &str, Value)]) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        for (parent, child, edge) in pairs {
            map.entry(parent.to_string()).or_insert_with(|| json!({}))[*child] = edge.clone();
        }
        map
    }

    fn graph(report: &Value) -> Graph {
        Graph::lift(&report["workspaceData"]).unwrap()
    }

    /// x = 1; total = x
    fn written_then_read(name: &str) -> Value {
        report(
            &["set", "use"],
            vec![
                var("set", "hat", "variables_set", name),
                super::num("one", "set", "1"),
                var("use", "set", "variables_set", "total"),
                var("get", "use", "variables_get", name),
            ],
            edges(&[
                ("set", "one", input("value")),
                ("use", "get", input("value")),
            ]),
        )
    }

    #[test]
    fn local_written_before_read_becomes_a_script_variable() {
        let mut r = written_then_read(X);
        assert_eq!(storage::promote_temporaries(&mut r), 1);
        let g = graph(&r);
        let declaration = g.next("hat").unwrap().to_owned();
        assert_eq!(g.kind(&declaration), "script_variables");
        let param = g.input(&declaration, "PARAMS0").unwrap();
        assert_eq!(g.field(param, "TEXT"), X);
        assert_eq!(g.next(&declaration), Some("set"));
        assert_eq!(g.field("set", "variable"), storage::descriptor(X));
        assert_eq!(g.kind("get"), "script_variables_value");
        assert_eq!(g.field("get", "TEXT"), X);
        assert_eq!(g.field("use", "variable"), "total");
    }

    #[test]
    fn user_globals_and_unsafe_locals_stay_global() {
        // 库/用户的 `__` 变量是全局状态。
        let mut r = written_then_read("__pd_color");
        assert_eq!(storage::promote_temporaries(&mut r), 0);

        // 先读后写。
        let mut r = report(
            &["use", "set"],
            vec![
                var("use", "hat", "variables_set", "total"),
                var("get", "use", "variables_get", X),
                var("set", "use", "variables_set", X),
                super::num("one", "set", "1"),
            ],
            edges(&[
                ("set", "one", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(storage::promote_temporaries(&mut r), 0);

        // 只在 if 分支里写，之后在外面读。
        let mut r = report(
            &["if", "use"],
            vec![
                block("if", "hat", "controls_if", json!({}), false),
                var("cond", "if", "variables_get", "total"),
                var("set", "if", "variables_set", X),
                super::num("one", "set", "1"),
                var("use", "if", "variables_set", "total"),
                var("get", "use", "variables_get", X),
            ],
            edges(&[
                ("if", "cond", input("IF0")),
                ("if", "set", statement("DO0")),
                ("set", "one", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(storage::promote_temporaries(&mut r), 0);

        // 自制积木里也引用了它。
        let mut r = written_then_read(X);
        r["procedures"] = json!([{"workspaceData": {
            "blocks": {"def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "is_output": false},
                       "g": {"id": "g", "type": "variables_set", "parent_id": "def", "fields": {"variable": X}, "is_output": false}},
            "connections": {"def": {"g": statement("STACK")}}}}]);
        assert_eq!(storage::promote_temporaries(&mut r), 0);
    }

    #[test]
    fn write_inside_a_branch_counts_for_reads_in_the_same_branch() {
        // if (total) { x = 1; total = x }
        let mut r = report(
            &["if"],
            vec![
                block("if", "hat", "controls_if", json!({}), false),
                var("cond", "if", "variables_get", "total"),
                var("set", "if", "variables_set", X),
                super::num("one", "set", "1"),
                block(
                    "chg",
                    "set",
                    "change_variables",
                    json!({"variable": X, "increase": "increase"}),
                    false,
                ),
                super::num("two", "chg", "2"),
            ],
            edges(&[
                ("if", "cond", input("IF0")),
                ("if", "set", statement("DO0")),
                ("set", "one", input("value")),
                ("set", "chg", json!({"type": "next"})),
                ("chg", "two", input("value")),
            ]),
        );
        assert_eq!(storage::promote_temporaries(&mut r), 1);
        let g = graph(&r);
        // 增减积木只换变量字段，方向保留。
        assert_eq!(g.field("chg", "variable"), storage::descriptor(X));
        assert_eq!(g.field("chg", "increase"), "increase");
    }

    use nekoc::mir::forward;

    #[test]
    fn single_use_temporary_is_forwarded_into_the_next_statement() {
        // x = 1; total = x  →  total = 1
        let mut r = written_then_read(X);
        assert_eq!(forward::forward_single_use(&mut r), 1);
        let g = graph(&r);
        assert_eq!(g.next("hat"), Some("use"));
        assert_eq!(g.input("use", "value"), Some("one"));
        assert!(g.block("set").is_none());
        assert!(g.block("get").is_none());
    }

    #[test]
    fn forwarding_keeps_evaluation_order_and_single_evaluation() {
        // 用户的 `__` 变量不动。
        let mut r = written_then_read("__pd_color");
        assert_eq!(forward::forward_single_use(&mut r), 0);

        // 读了两次。
        let mut r = report(
            &["set", "use"],
            vec![
                var("set", "hat", "variables_set", X),
                super::num("one", "set", "1"),
                var("use", "set", "variables_set", "total"),
                block(
                    "add",
                    "use",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                var("g1", "add", "variables_get", X),
                var("g2", "add", "variables_get", X),
            ],
            edges(&[
                ("set", "one", input("value")),
                ("use", "add", input("value")),
                ("add", "g1", input("A")),
                ("add", "g2", input("B")),
            ]),
        );
        assert_eq!(forward::forward_single_use(&mut r), 0);

        // 值里有自制积木调用。
        let mut r = report(
            &["set", "use"],
            vec![
                var("set", "hat", "variables_set", X),
                block("call", "set", "procedures_2_callreturn", json!({}), true),
                var("use", "set", "variables_set", "total"),
                var("get", "use", "variables_get", X),
            ],
            edges(&[
                ("set", "call", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(forward::forward_single_use(&mut r), 0);

        // 下一句的输入里有别的调用，可能先于读执行并改动 x 的值读到的状态。
        let mut r = report(
            &["set", "use"],
            vec![
                var("set", "hat", "variables_set", X),
                var("src", "set", "variables_get", "total"),
                block("use", "set", "replace_list_item", json!({}), false),
                block("call", "use", "procedures_2_callreturn", json!({}), true),
                var("get", "use", "variables_get", X),
            ],
            edges(&[
                ("set", "src", input("value")),
                ("use", "call", input("list_index")),
                ("use", "get", input("list_item_value")),
            ]),
        );
        assert_eq!(forward::forward_single_use(&mut r), 0);

        // 读在下一句的语句槽里（循环体会重复求值）。
        let mut r = report(
            &["set", "loop"],
            vec![
                var("set", "hat", "variables_set", X),
                super::num("one", "set", "1"),
                block("loop", "set", "repeat_forever", json!({}), false),
                var("use", "loop", "variables_set", "total"),
                var("get", "use", "variables_get", X),
            ],
            edges(&[
                ("set", "one", input("value")),
                ("loop", "use", statement("DO")),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(forward::forward_single_use(&mut r), 0);

        // 读不在紧接着的下一句。
        let mut r = report(
            &["set", "mid", "use"],
            vec![
                var("set", "hat", "variables_set", X),
                var("src", "set", "variables_get", "total"),
                var("mid", "set", "variables_set", "total"),
                super::num("two", "mid", "2"),
                var("use", "mid", "variables_set", "total"),
                var("get", "use", "variables_get", X),
            ],
            edges(&[
                ("set", "src", input("value")),
                ("mid", "two", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(forward::forward_single_use(&mut r), 0);
    }
}

/// 广播接收这类帽子的脚本体挂在语句槽 DO 里：检查要覆盖到槽内，声明要插在槽的开头。
#[test]
fn hats_with_a_statement_body_are_checked_and_declared_inside_it() {
    use nekoc::mir::storage;
    let x = "__nekoc_ts_1_x";
    let make = |first: &str, second: &str| {
        let mut report = json!({
            "workspaceData": {
                "blocks": {
                    "hat": {"id": "hat", "type": "self_listen", "parent_id": "", "is_output": false},
                    "msg": {"id": "msg", "type": "text", "parent_id": "hat", "fields": {"TEXT": "go"}, "is_output": true},
                    "set": {"id": "set", "type": "variables_set", "parent_id": "hat", "fields": {"variable": x}, "is_output": false},
                    "one": {"id": "one", "type": "math_number", "parent_id": "set", "fields": {"NUM": "1"}, "is_output": true},
                    "use": {"id": "use", "type": "variables_set", "parent_id": "hat", "fields": {"variable": "total"}, "is_output": false},
                    "get": {"id": "get", "type": "variables_get", "parent_id": "use", "fields": {"variable": x}, "is_output": true},
                },
                "connections": {},
            },
            "initialValues": {"total": 0},
            "procedures": [],
        });
        let edges = &mut report["workspaceData"]["connections"];
        edges["hat"] = json!({"msg": input("message"), first: statement("DO")});
        edges["set"] = json!({"one": input("value")});
        edges["use"] = json!({"get": input("value")});
        edges[first][second] = json!({"type": "next"});
        report
    };
    // 先写后读：改写，声明成为 DO 的第一句。
    let mut report = make("set", "use");
    assert_eq!(storage::promote_temporaries(&mut report), 1);
    let graph = Graph::lift(&report["workspaceData"]).unwrap();
    let declaration = graph.statement("hat", "DO").unwrap().to_owned();
    assert_eq!(graph.kind(&declaration), "script_variables");
    assert_eq!(graph.next(&declaration), Some("set"));
    assert!(graph.next("hat").is_none());

    // 槽内先读后写：不改写。
    let mut report = make("use", "set");
    assert_eq!(storage::promote_temporaries(&mut report), 0);
}
