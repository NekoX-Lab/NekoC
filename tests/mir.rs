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

        // 自制积木未被当前脚本独占调用时也引用了它。
        let mut r = written_then_read(X);
        r["procedures"] = json!([{"workspaceData": {
            "blocks": {"def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "is_output": false},
                       "g": {"id": "g", "type": "variables_set", "parent_id": "def", "fields": {"variable": X}, "is_output": false}},
            "connections": {"def": {"g": statement("STACK")}}}}]);
        assert_eq!(storage::promote_temporaries(&mut r), 0);
    }

    #[test]
    fn local_shared_with_single_script_called_procedure_promotes_without_redeclaring() {
        let mut r = report(
            &["set", "call"],
            vec![
                var("set", "hat", "variables_set", X),
                super::num("one", "set", "1"),
                block(
                    "call",
                    "set",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p1"}),
                    false,
                ),
            ],
            edges(&[("set", "one", input("value"))]),
        );
        r["procedures"] = json!([{
            "id": "p1",
            "name": "p1",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p1"}, "is_output": false},
                    "p_use": {"id": "p_use", "type": "variables_set", "parent_id": "def", "fields": {"variable": "total"}, "is_output": false},
                    "p_get": {"id": "p_get", "type": "variables_get", "parent_id": "p_use", "fields": {"variable": X}, "is_output": true}
                },
                "connections": {
                    "def": {"p_use": statement("STACK")},
                    "p_use": {"p_get": input("value")}
                }
            }
        }]);
        assert_eq!(storage::promote_temporaries(&mut r), 1);

        let g = graph(&r);
        let decl = g.next("hat").unwrap();
        assert_eq!(g.kind(decl), "script_variables");
        assert_eq!(g.field(g.input(decl, "PARAMS0").unwrap(), "TEXT"), X);
        assert_eq!(g.next(decl), Some("set"));
        assert_eq!(g.field("set", "variable"), storage::descriptor(X));

        let pg = Graph::lift(&r["procedures"][0]["workspaceData"]).unwrap();
        assert_eq!(pg.statement("def", "STACK"), Some("p_use"));
        assert_eq!(pg.kind("p_get"), "script_variables_value");
        assert_eq!(pg.field("p_get", "TEXT"), X);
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

mod cse {
    use super::{block, input, num, statement};
    use nekoc::mir::{Graph, cse, storage};
    use nekoc::optimizer::optimize_report_for_kn;
    use serde_json::{Value, json};

    fn var(id: &str, parent: &str, kind: &str, name: &str) -> (String, Value) {
        block(
            id,
            parent,
            kind,
            json!({"variable": name}),
            kind == "variables_get",
        )
    }

    fn list_ref(id: &str, parent: &str, name: &str) -> (String, Value) {
        (
            id.into(),
            json!({"id": id, "type": "pure_list_get", "parent_id": parent, "fields": {"list": name}, "is_output": true, "is_shadow": true}),
        )
    }

    fn add(id: &str, parent: &str) -> (String, Value) {
        block(id, parent, "math_arithmetic", json!({"type": "add"}), true)
    }

    fn edges(pairs: &[(&str, &str, Value)]) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        for (parent, child, edge) in pairs {
            map.entry(parent.to_string()).or_insert_with(|| json!({}))[*child] = edge.clone();
        }
        map
    }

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
        json!({
            "workspaceData": {"blocks": all, "connections": edges},
            "initialValues": {"g": 1, "total": 0, "xs": [1, 2, 3], "ys": [4, 5]},
            "procedures": [],
        })
    }

    fn graph(report: &Value) -> Graph {
        Graph::lift(&report["workspaceData"]).unwrap()
    }

    #[test]
    fn repeated_global_reads_are_hoisted_and_promoted() {
        // total = (g + g) + g
        let mut r = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "total"),
                add("a1", "set"),
                add("a2", "a1"),
                var("g1", "a2", "variables_get", "g"),
                var("g2", "a2", "variables_get", "g"),
                var("g3", "a1", "variables_get", "g"),
            ],
            edges(&[
                ("set", "a1", input("value")),
                ("a1", "a2", input("A")),
                ("a1", "g3", input("B")),
                ("a2", "g1", input("A")),
                ("a2", "g2", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut r), 1);
        let g = graph(&r);
        let cse_set = g.next("hat").unwrap().to_owned();
        assert_eq!(g.kind(&cse_set), "variables_set");
        let tmp = g.field(&cse_set, "variable").to_owned();
        assert!(tmp.starts_with("__nekoc_ts_cse_"));
        assert_eq!(g.next(&cse_set), Some("set"));
        let rhs_in_cse = g.input(&cse_set, "value").unwrap();
        assert_eq!(g.kind(rhs_in_cse), "variables_get");
        assert_eq!(g.field(rhs_in_cse, "variable"), "g");
        // 原语句里的三次读都改成新临时变量。
        let a1 = g.input("set", "value").unwrap();
        let a2 = g.input(a1, "A").unwrap();
        assert_eq!(g.field(g.input(a2, "A").unwrap(), "variable"), tmp);
        assert_eq!(g.field(g.input(a2, "B").unwrap(), "variable"), tmp);
        assert_eq!(g.field(g.input(a1, "B").unwrap(), "variable"), tmp);

        // storage::promote_temporaries 必须能把它提升成脚本变量。
        assert_eq!(storage::promote_temporaries(&mut r), 1);
        let g = graph(&r);
        let decl = g.next("hat").unwrap();
        assert_eq!(g.kind(decl), "script_variables");
        assert_eq!(g.field(g.input(decl, "PARAMS0").unwrap(), "TEXT"), tmp);
    }

    #[test]
    fn repeated_list_item_and_length_are_hoisted() {
        // total = xs[i + 1] + xs[i + 1]
        let r = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "total"),
                add("sum", "set"),
                block("it1", "sum", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                add("idx1", "it1"),
                var("i1", "idx1", "variables_get", "i"),
                num("one1", "idx1", "1"),
                block("it2", "sum", "list_item", json!({"item": "any"}), true),
                list_ref("l2", "it2", "xs"),
                add("idx2", "it2"),
                var("i2", "idx2", "variables_get", "i"),
                num("one2", "idx2", "1"),
            ],
            edges(&[
                ("set", "sum", input("value")),
                ("sum", "it1", input("A")),
                ("sum", "it2", input("B")),
                ("it1", "l1", input("list")),
                ("it1", "idx1", input("list_index")),
                ("idx1", "i1", input("A")),
                ("idx1", "one1", input("B")),
                ("it2", "l2", input("list")),
                ("it2", "idx2", input("list_index")),
                ("idx2", "i2", input("A")),
                ("idx2", "one2", input("B")),
            ]),
        );
        let optimized = optimize_report_for_kn(&r);
        assert_eq!(optimized["optimization"]["cse"], 1);
        assert_eq!(optimized["optimization"]["scriptVariables"], 1);
        let g = graph(&optimized);
        let decl = g.next("hat").unwrap();
        assert_eq!(g.kind(decl), "script_variables");
        let cse_set = g.next(decl).unwrap();
        assert_eq!(g.kind(cse_set), "variables_set");
        assert_eq!(g.kind(g.input(cse_set, "value").unwrap()), "list_item");
        assert_eq!(g.next(cse_set), Some("set"));

        // 嵌套 list_item: ys[xs[1]] + ys[xs[1]] 只提取外层，不重复提取内层。
        let mut nested = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "total"),
                add("sum", "set"),
                block("outer1", "sum", "list_item", json!({"item": "any"}), true),
                list_ref("ol1", "outer1", "ys"),
                block(
                    "inner1",
                    "outer1",
                    "list_item",
                    json!({"item": "any"}),
                    true,
                ),
                list_ref("il1", "inner1", "xs"),
                num("n1", "inner1", "1"),
                block("outer2", "sum", "list_item", json!({"item": "any"}), true),
                list_ref("ol2", "outer2", "ys"),
                block(
                    "inner2",
                    "outer2",
                    "list_item",
                    json!({"item": "any"}),
                    true,
                ),
                list_ref("il2", "inner2", "xs"),
                num("n2", "inner2", "1"),
            ],
            edges(&[
                ("set", "sum", input("value")),
                ("sum", "outer1", input("A")),
                ("sum", "outer2", input("B")),
                ("outer1", "ol1", input("list")),
                ("outer1", "inner1", input("list_index")),
                ("inner1", "il1", input("list")),
                ("inner1", "n1", input("list_index")),
                ("outer2", "ol2", input("list")),
                ("outer2", "inner2", input("list_index")),
                ("inner2", "il2", input("list")),
                ("inner2", "n2", input("list_index")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut nested), 1);

        // 同一列表长度读两次也提取，且普通单条件 controls_if 也可提取到 if 前。
        let mut len_if = report(
            &["if"],
            vec![
                block("if", "hat", "controls_if", json!({}), false),
                block("cmp", "if", "logic_compare", json!({"OP": "EQ"}), true),
                add("sum", "cmp"),
                block("len1", "sum", "list_length", json!({}), true),
                list_ref("l1", "len1", "xs"),
                block("len2", "sum", "list_length", json!({}), true),
                list_ref("l2", "len2", "xs"),
                num("zero", "cmp", "0"),
            ],
            edges(&[
                ("if", "cmp", input("IF0")),
                ("cmp", "sum", input("A")),
                ("cmp", "zero", input("B")),
                ("sum", "len1", input("A")),
                ("sum", "len2", input("B")),
                ("len1", "l1", input("list")),
                ("len2", "l2", input("list")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut len_if), 1);
        let g = graph(&len_if);
        let cse_set = g.next("hat").unwrap();
        assert_eq!(g.next(cse_set), Some("if"));
        assert_eq!(g.kind(g.input(cse_set, "value").unwrap()), "list_length");
    }

    #[test]
    fn skips_below_threshold_or_different_indices() {
        // 全局变量只读 2 次不提。
        let mut two_reads = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "total"),
                add("a1", "set"),
                var("g1", "a1", "variables_get", "g"),
                var("g2", "a1", "variables_get", "g"),
            ],
            edges(&[
                ("set", "a1", input("value")),
                ("a1", "g1", input("A")),
                ("a1", "g2", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut two_reads), 0);

        // 同一列表但不同索引不提。
        let mut diff_idx = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "total"),
                add("sum", "set"),
                block("it1", "sum", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                num("n1", "it1", "1"),
                block("it2", "sum", "list_item", json!({"item": "any"}), true),
                list_ref("l2", "it2", "xs"),
                num("n2", "it2", "2"),
            ],
            edges(&[
                ("set", "sum", input("value")),
                ("sum", "it1", input("A")),
                ("sum", "it2", input("B")),
                ("it1", "l1", input("list")),
                ("it1", "n1", input("list_index")),
                ("it2", "l2", input("list")),
                ("it2", "n2", input("list_index")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut diff_idx), 0);
    }

    #[test]
    fn skips_non_promotable_contexts_and_local_temps() {
        // 过程定义里不提升（会退化成全局临时变量）。
        let mut in_proc = json!({
            "workspaceData": {"blocks": {}, "connections": {}},
            "initialValues": {"g": 1, "total": 0},
            "procedures": [{
                "workspaceData": {
                    "blocks": {
                        "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "is_output": false},
                        "set": {"id": "set", "type": "variables_set", "parent_id": "def", "fields": {"variable": "total"}, "is_output": false},
                        "a1": {"id": "a1", "type": "math_arithmetic", "parent_id": "set", "fields": {"type": "add"}, "is_output": true},
                        "a2": {"id": "a2", "type": "math_arithmetic", "parent_id": "a1", "fields": {"type": "add"}, "is_output": true},
                        "g1": {"id": "g1", "type": "variables_get", "parent_id": "a2", "fields": {"variable": "g"}, "is_output": true},
                        "g2": {"id": "g2", "type": "variables_get", "parent_id": "a2", "fields": {"variable": "g"}, "is_output": true},
                        "g3": {"id": "g3", "type": "variables_get", "parent_id": "a1", "fields": {"variable": "g"}, "is_output": true},
                    },
                    "connections": {
                        "def": {"set": statement("STACK")},
                        "set": {"a1": input("value")},
                        "a1": {"a2": input("A"), "g3": input("B")},
                        "a2": {"g1": input("A"), "g2": input("B")},
                    }
                }
            }]
        });
        assert_eq!(cse::eliminate_common_subexpressions(&mut in_proc), 0);

        // 根积木同时有语句槽和 next 时，storage 不提升，CSE 也不做。
        let mut odd_hat = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "total"),
                add("a1", "set"),
                add("a2", "a1"),
                var("g1", "a2", "variables_get", "g"),
                var("g2", "a2", "variables_get", "g"),
                var("g3", "a1", "variables_get", "g"),
                block(
                    "other",
                    "hat",
                    "variables_set",
                    json!({"variable": "total"}),
                    false,
                ),
                num("zero", "other", "0"),
            ],
            edges(&[
                ("hat", "other", statement("DO")),
                ("other", "zero", input("value")),
                ("set", "a1", input("value")),
                ("a1", "a2", input("A")),
                ("a1", "g3", input("B")),
                ("a2", "g1", input("A")),
                ("a2", "g2", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut odd_hat), 0);

        // 即将被 storage 提升成脚本变量的局部变量不再重复 CSE。
        let local = "__nekoc_ts_1_x";
        let mut local_r = report(
            &["init", "set"],
            vec![
                var("init", "hat", "variables_set", local),
                num("one", "init", "1"),
                var("set", "init", "variables_set", "total"),
                add("a1", "set"),
                add("a2", "a1"),
                var("x1", "a2", "variables_get", local),
                var("x2", "a2", "variables_get", local),
                var("x3", "a1", "variables_get", local),
            ],
            edges(&[
                ("init", "one", input("value")),
                ("set", "a1", input("value")),
                ("a1", "a2", input("A")),
                ("a1", "x3", input("B")),
                ("a2", "x1", input("A")),
                ("a2", "x2", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut local_r), 0);
    }

    #[test]
    fn skips_impure_expressions_same_target_writes_and_loop_conditions() {
        // 1. 表达式树里有过程调用。
        let mut with_call = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "total"),
                add("a1", "set"),
                add("a2", "a1"),
                block("call", "a2", "procedures_2_callreturn", json!({}), true),
                var("g1", "a2", "variables_get", "g"),
                add("a3", "a1"),
                var("g2", "a3", "variables_get", "g"),
                var("g3", "a3", "variables_get", "g"),
            ],
            edges(&[
                ("set", "a1", input("value")),
                ("a1", "a2", input("A")),
                ("a1", "a3", input("B")),
                ("a2", "call", input("A")),
                ("a2", "g1", input("B")),
                ("a3", "g2", input("A")),
                ("a3", "g3", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut with_call), 0);

        // 2. 表达式树里有非纯积木（如 random_num）。
        let mut with_random = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "total"),
                add("a1", "set"),
                add("a2", "a1"),
                block("rnd", "a2", "random_num", json!({}), true),
                var("g1", "a2", "variables_get", "g"),
                add("a3", "a1"),
                var("g2", "a3", "variables_get", "g"),
                var("g3", "a3", "variables_get", "g"),
            ],
            edges(&[
                ("set", "a1", input("value")),
                ("a1", "a2", input("A")),
                ("a1", "a3", input("B")),
                ("a2", "rnd", input("A")),
                ("a2", "g1", input("B")),
                ("a3", "g2", input("A")),
                ("a3", "g3", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut with_random), 0);

        // 3. 语句写同一变量：g = g + g + g。
        let mut write_same_var = report(
            &["set"],
            vec![
                var("set", "hat", "variables_set", "g"),
                add("a1", "set"),
                add("a2", "a1"),
                var("g1", "a2", "variables_get", "g"),
                var("g2", "a2", "variables_get", "g"),
                var("g3", "a1", "variables_get", "g"),
            ],
            edges(&[
                ("set", "a1", input("value")),
                ("a1", "a2", input("A")),
                ("a1", "g3", input("B")),
                ("a2", "g1", input("A")),
                ("a2", "g2", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut write_same_var), 0);

        // 4. 语句写同一列表：replace_list_item(xs, 1, xs[1] + xs[1])。
        let mut write_same_list = report(
            &["rep"],
            vec![
                block(
                    "rep",
                    "hat",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                list_ref("rl", "rep", "xs"),
                num("ridx", "rep", "1"),
                add("sum", "rep"),
                block("it1", "sum", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                num("n1", "it1", "1"),
                block("it2", "sum", "list_item", json!({"item": "any"}), true),
                list_ref("l2", "it2", "xs"),
                num("n2", "it2", "1"),
            ],
            edges(&[
                ("rep", "rl", input("list")),
                ("rep", "ridx", input("list_index")),
                ("rep", "sum", input("list_item_value")),
                ("sum", "it1", input("A")),
                ("sum", "it2", input("B")),
                ("it1", "l1", input("list")),
                ("it1", "n1", input("list_index")),
                ("it2", "l2", input("list")),
                ("it2", "n2", input("list_index")),
            ]),
        );
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut write_same_list),
            0
        );

        // 对照：写 xs 但读 ys[1] + ys[1]（不同列表）允许消除。
        write_same_list["workspaceData"]["blocks"]["l1"]["fields"]["list"] = json!("ys");
        write_same_list["workspaceData"]["blocks"]["l2"]["fields"]["list"] = json!("ys");
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut write_same_list),
            1
        );

        // 5. 循环条件（repeat_forever_until / controls_while / wait_until）与 elseif 不提。
        let mut loop_cond = report(
            &["loop"],
            vec![
                block("loop", "hat", "repeat_forever_until", json!({}), false),
                block("cmp", "loop", "logic_compare", json!({"OP": "GT"}), true),
                add("sum", "cmp"),
                block("len1", "sum", "list_length", json!({}), true),
                list_ref("l1", "len1", "xs"),
                block("len2", "sum", "list_length", json!({}), true),
                list_ref("l2", "len2", "xs"),
                num("zero", "cmp", "0"),
            ],
            edges(&[
                ("loop", "cmp", input("condition")),
                ("cmp", "sum", input("A")),
                ("cmp", "zero", input("B")),
                ("sum", "len1", input("A")),
                ("sum", "len2", input("B")),
                ("len1", "l1", input("list")),
                ("len2", "l2", input("list")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut loop_cond), 0);

        let mut wait_cond = loop_cond.clone();
        wait_cond["workspaceData"]["blocks"]["loop"]["type"] = json!("wait_until");
        assert_eq!(cse::eliminate_common_subexpressions(&mut wait_cond), 0);

        let mut elseif_cond = report(
            &["if"],
            vec![
                {
                    let (id, mut b) = block("if", "hat", "controls_if", json!({}), false);
                    b["mutation"] = json!("<mutation elseif=\"1\"></mutation>");
                    (id, b)
                },
                var("c0", "if", "variables_get", "g"),
                block("cmp", "if", "logic_compare", json!({"OP": "EQ"}), true),
                add("sum", "cmp"),
                block("len1", "sum", "list_length", json!({}), true),
                list_ref("l1", "len1", "xs"),
                block("len2", "sum", "list_length", json!({}), true),
                list_ref("l2", "len2", "xs"),
                num("zero", "cmp", "0"),
            ],
            edges(&[
                ("if", "c0", input("IF0")),
                ("if", "cmp", input("IF1")),
                ("cmp", "sum", input("A")),
                ("cmp", "zero", input("B")),
                ("sum", "len1", input("A")),
                ("sum", "len2", input("B")),
                ("len1", "l1", input("list")),
                ("len2", "l2", input("list")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut elseif_cond), 0);
    }

    #[test]
    fn cross_statement_cse_merges_and_promotes_in_safe_regions() {
        // 1. 循环体（repeat_n_times）内部跨语句两次读同一全局 g，合并到循环体内首句前并可提升为脚本变量。
        let mut loop_r = report(
            &["lp"],
            vec![
                block("lp", "hat", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "a"),
                add("a1", "s1"),
                var("g1", "a1", "variables_get", "g"),
                num("n1", "a1", "1"),
                var("s2", "s1", "variables_set", "b"),
                add("a2", "s2"),
                var("g2", "a2", "variables_get", "g"),
                num("n2", "a2", "2"),
            ],
            edges(&[
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "a1", input("value")),
                ("a1", "g1", input("A")),
                ("a1", "n1", input("B")),
                ("s1", "s2", json!({"type": "next"})),
                ("s2", "a2", input("value")),
                ("a2", "g2", input("A")),
                ("a2", "n2", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut loop_r), 1);
        let g = graph(&loop_r);
        let cse_set = g.statement("lp", "DO").unwrap().to_owned();
        assert_eq!(g.kind(&cse_set), "variables_set");
        let tmp = g.field(&cse_set, "variable").to_owned();
        assert!(tmp.starts_with("__nekoc_ts_cse_"));
        assert_eq!(g.next(&cse_set), Some("s1"));
        assert_eq!(g.next("s1"), Some("s2"));
        assert_eq!(
            g.field(g.input(&cse_set, "value").unwrap(), "variable"),
            "g"
        );
        assert_eq!(g.field(g.input("a1", "A").unwrap(), "variable"), tmp);
        assert_eq!(g.field("g2", "variable"), tmp);

        assert_eq!(storage::promote_temporaries(&mut loop_r), 1);
        let g = graph(&loop_r);
        let decl = g.next("hat").unwrap();
        assert_eq!(g.kind(decl), "script_variables");
        assert_eq!(g.field(g.input(decl, "PARAMS0").unwrap(), "TEXT"), tmp);
        assert_eq!(g.next(decl), Some("lp"));
        assert_eq!(g.field(&cse_set, "variable"), storage::descriptor(&tmp));
        assert_eq!(g.kind("g2"), "script_variables_value");
        assert_eq!(g.field("g2", "TEXT"), tmp);

        // 2. 跨语句 list_item(xs, i + 1) 与 list_length(xs) 合并，中间写入无关列表 ys 不阻断。
        let mut list_r = report(
            &["s1", "rep", "s2", "s3", "s4"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                add("sum1", "s1"),
                block("it1", "sum1", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                add("idx1", "it1"),
                var("i1", "idx1", "variables_get", "i"),
                num("one1", "idx1", "1"),
                num("n1", "sum1", "1"),
                block(
                    "rep",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                list_ref("rl", "rep", "ys"),
                num("ridx", "rep", "1"),
                num("rval", "rep", "99"),
                var("s2", "rep", "variables_set", "b"),
                add("sum2", "s2"),
                block("it2", "sum2", "list_item", json!({"item": "any"}), true),
                list_ref("l2", "it2", "xs"),
                add("idx2", "it2"),
                var("i2", "idx2", "variables_get", "i"),
                num("one2", "idx2", "1"),
                num("n2", "sum2", "2"),
                var("s3", "s2", "variables_set", "c"),
                add("sum3", "s3"),
                block("len1", "sum3", "list_length", json!({}), true),
                list_ref("ll1", "len1", "xs"),
                num("n3", "sum3", "1"),
                var("s4", "s3", "variables_set", "d"),
                add("sum4", "s4"),
                block("len2", "sum4", "list_length", json!({}), true),
                list_ref("ll2", "len2", "xs"),
                num("n4", "sum4", "2"),
            ],
            edges(&[
                ("s1", "sum1", input("value")),
                ("sum1", "it1", input("A")),
                ("sum1", "n1", input("B")),
                ("it1", "l1", input("list")),
                ("it1", "idx1", input("list_index")),
                ("idx1", "i1", input("A")),
                ("idx1", "one1", input("B")),
                ("rep", "rl", input("list")),
                ("rep", "ridx", input("list_index")),
                ("rep", "rval", input("list_item_value")),
                ("s2", "sum2", input("value")),
                ("sum2", "it2", input("A")),
                ("sum2", "n2", input("B")),
                ("it2", "l2", input("list")),
                ("it2", "idx2", input("list_index")),
                ("idx2", "i2", input("A")),
                ("idx2", "one2", input("B")),
                ("s3", "sum3", input("value")),
                ("sum3", "len1", input("A")),
                ("sum3", "n3", input("B")),
                ("len1", "ll1", input("list")),
                ("s4", "sum4", input("value")),
                ("sum4", "len2", input("A")),
                ("sum4", "n4", input("B")),
                ("len2", "ll2", input("list")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut list_r), 2);
        let gl = graph(&list_r);
        let set_item = gl.next("hat").unwrap();
        assert_eq!(gl.kind(gl.input(set_item, "value").unwrap()), "list_item");
        assert_eq!(gl.next(set_item), Some("s1"));
        assert_eq!(gl.next("s1"), Some("rep"));
        assert_eq!(gl.next("rep"), Some("s2"));
        let set_len = gl.next("s2").unwrap();
        assert_eq!(gl.kind(gl.input(set_len, "value").unwrap()), "list_length");
        assert_eq!(gl.next(set_len), Some("s3"));
        assert_eq!(gl.next("s3"), Some("s4"));

        // 3. 分支里的读计入：s1 读 g，if(c) { s2 读 g } -> 在 s1 前缓存 g 并替换两处。
        let mut branch_read = report(
            &["s1", "if_b"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                add("a1", "s1"),
                var("g1", "a1", "variables_get", "g"),
                num("n1", "a1", "1"),
                block("if_b", "s1", "controls_if", json!({}), false),
                var("cond", "if_b", "variables_get", "c"),
                var("s2", "if_b", "variables_set", "b"),
                add("a2", "s2"),
                var("g2", "a2", "variables_get", "g"),
                num("n2", "a2", "2"),
            ],
            edges(&[
                ("s1", "a1", input("value")),
                ("a1", "g1", input("A")),
                ("a1", "n1", input("B")),
                ("if_b", "cond", input("IF0")),
                ("if_b", "s2", statement("DO0")),
                ("s2", "a2", input("value")),
                ("a2", "g2", input("A")),
                ("a2", "n2", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut branch_read), 1);
        let gb = graph(&branch_read);
        let cse_set = gb.next("hat").unwrap();
        assert_eq!(gb.next(cse_set), Some("s1"));
        assert_eq!(gb.next("s1"), Some("if_b"));
        let tmp = gb.field(cse_set, "variable");
        assert_eq!(gb.field(gb.input("a1", "A").unwrap(), "variable"), tmp);
        assert_eq!(gb.field("g2", "variable"), tmp);

        // 4. 独占非递归过程内部跨语句 CSE，并由 storage 提升为调用方脚本变量。
        let mut proc_r = report(
            &["call"],
            vec![block(
                "call",
                "hat",
                "procedures_2_callnoreturn",
                json!({"NAME": "p1"}),
                false,
            )],
            edges(&[]),
        );
        proc_r["procedures"] = json!([{
            "id": "p1",
            "name": "p1",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p1"}, "is_output": false},
                    "s1": {"id": "s1", "type": "variables_set", "parent_id": "def", "fields": {"variable": "a"}, "is_output": false},
                    "a1": {"id": "a1", "type": "math_arithmetic", "parent_id": "s1", "fields": {"type": "add"}, "is_output": true},
                    "g1": {"id": "g1", "type": "variables_get", "parent_id": "a1", "fields": {"variable": "g"}, "is_output": true},
                    "n1": {"id": "n1", "type": "math_number", "parent_id": "a1", "fields": {"NUM": "1"}, "is_output": true},
                    "s2": {"id": "s2", "type": "variables_set", "parent_id": "s1", "fields": {"variable": "b"}, "is_output": false},
                    "a2": {"id": "a2", "type": "math_arithmetic", "parent_id": "s2", "fields": {"type": "add"}, "is_output": true},
                    "g2": {"id": "g2", "type": "variables_get", "parent_id": "a2", "fields": {"variable": "g"}, "is_output": true},
                    "n2": {"id": "n2", "type": "math_number", "parent_id": "a2", "fields": {"NUM": "2"}, "is_output": true},
                },
                "connections": {
                    "def": {"s1": statement("STACK")},
                    "s1": {"a1": input("value"), "s2": {"type": "next"}},
                    "a1": {"g1": input("A"), "n1": input("B")},
                    "s2": {"a2": input("value")},
                    "a2": {"g2": input("A"), "n2": input("B")},
                }
            }
        }]);
        let opt = optimize_report_for_kn(&proc_r);
        assert_eq!(opt["optimization"]["cse"], 1);
        assert_eq!(opt["optimization"]["scriptVariables"], 1);
        let gs = graph(&opt);
        let decl = gs.next("hat").unwrap();
        assert_eq!(gs.kind(decl), "script_variables");
        let tmp_name = gs.field(gs.input(decl, "PARAMS0").unwrap(), "TEXT");
        assert!(tmp_name.starts_with("__nekoc_ts_cse_"));
        let pg = Graph::lift(&opt["procedures"][0]["workspaceData"]).unwrap();
        let p_cse = pg.statement("def", "STACK").unwrap();
        assert_eq!(pg.kind(p_cse), "variables_set");
        assert_eq!(pg.field(p_cse, "variable"), storage::descriptor(tmp_name));
        assert_eq!(pg.next(p_cse), Some("s1"));
        assert_eq!(pg.kind("g2"), "script_variables_value");
        assert_eq!(pg.field("g2", "TEXT"), tmp_name);
    }

    #[test]
    fn cross_statement_cse_respects_yields_writes_loops_and_branch_writes() {
        // 1. 跨让出点（wait / 过程调用 / broadcast_and_wait / 未知积木）不合并。
        for (mid_kind, extra_blocks, extra_edges) in [
            (
                "wait",
                vec![num("wt", "mid", "1")],
                vec![("mid", "wt", input("time"))],
            ),
            ("procedures_2_callnoreturn", vec![], vec![]),
            (
                "self_broadcast_and_wait",
                vec![block("msg", "mid", "text", json!({"TEXT": "go"}), true)],
                vec![("mid", "msg", input("message"))],
            ),
            ("mystery_plugin_stmt", vec![], vec![]),
        ] {
            let mut blocks = vec![
                var("s1", "hat", "variables_set", "a"),
                var("g1", "s1", "variables_get", "g"),
                block("mid", "s1", mid_kind, json!({"NAME": "p"}), false),
                var("s2", "mid", "variables_set", "b"),
                var("g2", "s2", "variables_get", "g"),
            ];
            blocks.extend(extra_blocks);
            let mut edge_list = vec![("s1", "g1", input("value")), ("s2", "g2", input("value"))];
            edge_list.extend(extra_edges);
            let mut r = report(&["s1", "mid", "s2"], blocks, edges(&edge_list));
            assert_eq!(
                cse::eliminate_common_subexpressions(&mut r),
                0,
                "{mid_kind} must act as CSE barrier"
            );
        }

        // 2. R 内写 v（s1 读 g → g = 10 → s2 读 g；以及 s1 读 g → g = g + 2）不合并。
        let mut write_between = report(
            &["s1", "wg", "s2"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                var("g1", "s1", "variables_get", "g"),
                var("wg", "s1", "variables_set", "g"),
                num("ten", "wg", "10"),
                var("s2", "wg", "variables_set", "b"),
                var("g2", "s2", "variables_get", "g"),
            ],
            edges(&[
                ("s1", "g1", input("value")),
                ("wg", "ten", input("value")),
                ("s2", "g2", input("value")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut write_between), 0);

        let mut write_second = report(
            &["s1", "wg"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                var("g1", "s1", "variables_get", "g"),
                var("wg", "s1", "variables_set", "g"),
                add("addw", "wg"),
                var("g2", "addw", "variables_get", "g"),
                num("two", "addw", "2"),
            ],
            edges(&[
                ("s1", "g1", input("value")),
                ("wg", "addw", input("value")),
                ("addw", "g2", input("A")),
                ("addw", "two", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut write_second), 0);

        // 3. list_item 的索引脚本变量被写或目标列表被写，不合并。
        let mut idx_script_written = report(
            &["s1", "wi", "s2"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                block("it1", "s1", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                block(
                    "iv1",
                    "it1",
                    "script_variables_value",
                    json!({"TEXT": "idx"}),
                    true,
                ),
                var("wi", "s1", "variables_set", &storage::descriptor("idx")),
                num("n1", "wi", "1"),
                var("s2", "wi", "variables_set", "b"),
                block("it2", "s2", "list_item", json!({"item": "any"}), true),
                list_ref("l2", "it2", "xs"),
                block(
                    "iv2",
                    "it2",
                    "script_variables_value",
                    json!({"TEXT": "idx"}),
                    true,
                ),
            ],
            edges(&[
                ("s1", "it1", input("value")),
                ("it1", "l1", input("list")),
                ("it1", "iv1", input("list_index")),
                ("wi", "n1", input("value")),
                ("s2", "it2", input("value")),
                ("it2", "l2", input("list")),
                ("it2", "iv2", input("list_index")),
            ]),
        );
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut idx_script_written),
            0
        );

        let mut list_written = report(
            &["s1", "app", "s2"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                block("it1", "s1", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                num("i1", "it1", "1"),
                block("app", "s1", "list_append", json!({}), false),
                list_ref("la", "app", "xs"),
                num("av", "app", "9"),
                var("s2", "app", "variables_set", "b"),
                block("it2", "s2", "list_item", json!({"item": "any"}), true),
                list_ref("l2", "it2", "xs"),
                num("i2", "it2", "1"),
            ],
            edges(&[
                ("s1", "it1", input("value")),
                ("it1", "l1", input("list")),
                ("it1", "i1", input("list_index")),
                ("app", "la", input("list")),
                ("app", "av", input("list_item_value")),
                ("s2", "it2", input("value")),
                ("it2", "l2", input("list")),
                ("it2", "i2", input("list_index")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut list_written), 0);

        // 4. 含循环（哪怕是 warp 内的 counted 循环）不跨循环合并。
        let mut warp_with_loop = report(
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                var("s1", "w", "variables_set", "a"),
                var("g1", "s1", "variables_get", "g"),
                block("lp", "s1", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("lx", "lp", "variables_set", "x"),
                num("one", "lx", "1"),
                var("s2", "lp", "variables_set", "b"),
                var("g2", "s2", "variables_get", "g"),
            ],
            edges(&[
                ("w", "s1", statement("DO")),
                ("s1", "g1", input("value")),
                ("s1", "lp", json!({"type": "next"})),
                ("lp", "times", input("times")),
                ("lp", "lx", statement("DO")),
                ("lx", "one", input("value")),
                ("lp", "s2", json!({"type": "next"})),
                ("s2", "g2", input("value")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut warp_with_loop), 0);

        // 5. 分支内写 g 使其前后不合并；互斥分支各读一次不合并。
        let mut branch_write = report(
            &["s1", "if_b", "s2"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                var("g1", "s1", "variables_get", "g"),
                block("if_b", "s1", "controls_if", json!({}), false),
                var("cond", "if_b", "variables_get", "c"),
                var("wg", "if_b", "variables_set", "g"),
                num("ten", "wg", "10"),
                var("s2", "if_b", "variables_set", "b"),
                var("g2", "s2", "variables_get", "g"),
            ],
            edges(&[
                ("s1", "g1", input("value")),
                ("if_b", "cond", input("IF0")),
                ("if_b", "wg", statement("DO0")),
                ("wg", "ten", input("value")),
                ("s2", "g2", input("value")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut branch_write), 0);

        let mut exclusive_branches = report(
            &["if_b"],
            vec![
                {
                    let (id, mut b) = block("if_b", "hat", "controls_if", json!({}), false);
                    b["mutation"] = json!("<mutation else=\"1\"></mutation>");
                    (id, b)
                },
                var("cond", "if_b", "variables_get", "c"),
                var("s1", "if_b", "variables_set", "a"),
                var("g1", "s1", "variables_get", "g"),
                var("s2", "if_b", "variables_set", "b"),
                var("g2", "s2", "variables_get", "g"),
            ],
            edges(&[
                ("if_b", "cond", input("IF0")),
                ("if_b", "s1", statement("DO0")),
                ("if_b", "s2", statement("ELSE")),
                ("s1", "g1", input("value")),
                ("s2", "g2", input("value")),
            ]),
        );
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut exclusive_branches),
            0
        );

        // 6. 被并发帽子（如 on_keydown）调用的过程不能提升脚本变量，不改写。
        let mut concurrent_proc = json!({
            "workspaceData": {
                "blocks": {
                    "hat": {"id": "hat", "type": "on_keydown", "parent_id": "", "is_output": false},
                    "call": {"id": "call", "type": "procedures_2_callnoreturn", "parent_id": "hat", "fields": {"NAME": "p1"}, "is_output": false},
                },
                "connections": {"hat": {"call": {"type": "next"}}}
            },
            "initialValues": {"g": 1, "a": 0, "b": 0},
            "procedures": [{
                "id": "p1",
                "name": "p1",
                "workspaceData": {
                    "blocks": {
                        "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p1"}, "is_output": false},
                        "s1": {"id": "s1", "type": "variables_set", "parent_id": "def", "fields": {"variable": "a"}, "is_output": false},
                        "g1": {"id": "g1", "type": "variables_get", "parent_id": "s1", "fields": {"variable": "g"}, "is_output": true},
                        "s2": {"id": "s2", "type": "variables_set", "parent_id": "s1", "fields": {"variable": "b"}, "is_output": false},
                        "g2": {"id": "g2", "type": "variables_get", "parent_id": "s2", "fields": {"variable": "g"}, "is_output": true},
                    },
                    "connections": {
                        "def": {"s1": statement("STACK")},
                        "s1": {"g1": input("value"), "s2": {"type": "next"}},
                        "s2": {"g2": input("value")},
                    }
                }
            }]
        });
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut concurrent_proc),
            0
        );
    }

    #[test]
    fn cross_statement_cse_crosses_non_yielding_procs_and_stops_at_yielding_or_conflicting_procs() {
        // 1. 跨越不让出、只写无关变量 h 与无关列表 ys 的非独占过程调用，合并 g + 1 并提升为脚本变量。
        let mut cross_proc = report(
            &["s1", "call", "s2"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                add("a1", "s1"),
                var("g1", "a1", "variables_get", "g"),
                num("n1", "a1", "1"),
                block(
                    "call",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_other"}),
                    false,
                ),
                var("s2", "call", "variables_set", "b"),
                add("a2", "s2"),
                var("g2", "a2", "variables_get", "g"),
                num("n2", "a2", "1"),
            ],
            edges(&[
                ("s1", "a1", input("value")),
                ("a1", "g1", input("A")),
                ("a1", "n1", input("B")),
                ("s2", "a2", input("value")),
                ("a2", "g2", input("A")),
                ("a2", "n2", input("B")),
            ]),
        );
        cross_proc["initialValues"] = json!({"g": 1, "h": 0, "a": 0, "b": 0, "ys": [1]});
        cross_proc["procedures"] = json!([{
            "id": "p_other",
            "name": "p_other",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_other"}, "is_output": false},
                    "wh": {"id": "wh", "type": "variables_set", "parent_id": "def", "fields": {"variable": "h"}, "is_output": false},
                    "hn": {"id": "hn", "type": "math_number", "parent_id": "wh", "fields": {"NUM": "2"}, "is_output": true},
                    "app": {"id": "app", "type": "list_append", "parent_id": "wh", "is_output": false},
                    "yl": {"id": "yl", "type": "pure_list_get", "parent_id": "app", "fields": {"list": "ys"}, "is_output": true, "is_shadow": true},
                    "yv": {"id": "yv", "type": "math_number", "parent_id": "app", "fields": {"NUM": "9"}, "is_output": true},
                },
                "connections": {
                    "def": {"wh": statement("STACK")},
                    "wh": {"hn": input("value"), "app": {"type": "next"}},
                    "app": {"yl": input("list"), "yv": input("list_item_value")},
                }
            }
        }]);
        cross_proc["resources"] = json!({
            "sprites": [{
                "workspaceData": {
                    "blocks": {
                        "h2": {"id": "h2", "type": "on_keydown", "parent_id": "", "is_output": false},
                        "c2": {"id": "c2", "type": "procedures_2_callnoreturn", "parent_id": "h2", "fields": {"NAME": "p_other"}, "is_output": false},
                    },
                    "connections": {"h2": {"c2": {"type": "next"}}}
                }
            }]
        });
        assert_eq!(cse::eliminate_common_subexpressions(&mut cross_proc), 1);
        assert_eq!(storage::promote_temporaries(&mut cross_proc), 1);
        let g = graph(&cross_proc);
        let decl = g.next("hat").unwrap();
        assert_eq!(g.kind(decl), "script_variables");
        let tmp = g
            .field(g.input(decl, "PARAMS0").unwrap(), "TEXT")
            .to_owned();
        assert!(tmp.starts_with("__nekoc_ts_cse_"));
        let cse_set = g.next(decl).unwrap();
        assert_eq!(g.kind(cse_set), "variables_set");
        assert_eq!(g.field(cse_set, "variable"), storage::descriptor(&tmp));
        assert_eq!(g.input(cse_set, "value"), Some("a1"));
        assert_eq!(g.kind("a1"), "math_arithmetic");
        assert_eq!(g.next(cse_set), Some("s1"));
        assert_eq!(g.next("s1"), Some("call"));
        assert_eq!(g.next("call"), Some("s2"));
        let s1_rhs = g.input("s1", "value").unwrap();
        assert_eq!(g.kind(s1_rhs), "script_variables_value");
        assert_eq!(g.field(s1_rhs, "TEXT"), tmp);
        assert_eq!(g.kind("a2"), "script_variables_value");
        assert_eq!(g.field("a2", "TEXT"), tmp);
        assert!(g.block("g2").is_none() && g.block("n2").is_none());

        // 2. 过程传递写 g 阻断 g 的跨调用合并，但无关全局变量 z 仍可跨越该调用。
        let mut partial_block = report(
            &["s0", "s1", "call", "s2", "s3"],
            vec![
                var("s0", "hat", "variables_set", "x"),
                var("z1", "s0", "variables_get", "z"),
                var("s1", "s0", "variables_set", "a"),
                var("g1", "s1", "variables_get", "g"),
                block(
                    "call",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_outer"}),
                    false,
                ),
                var("s2", "call", "variables_set", "b"),
                var("g2", "s2", "variables_get", "g"),
                var("s3", "s2", "variables_set", "y"),
                var("z2", "s3", "variables_get", "z"),
            ],
            edges(&[
                ("s0", "z1", input("value")),
                ("s1", "g1", input("value")),
                ("s2", "g2", input("value")),
                ("s3", "z2", input("value")),
            ]),
        );
        partial_block["initialValues"] = json!({"g": 1, "z": 2, "a": 0, "b": 0, "x": 0, "y": 0});
        partial_block["procedures"] = json!([
            {
                "id": "p_outer",
                "name": "p_outer",
                "workspaceData": {
                    "blocks": {
                        "def1": {"id": "def1", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_outer"}, "is_output": false},
                        "c_in": {"id": "c_in", "type": "procedures_2_callnoreturn", "parent_id": "def1", "fields": {"NAME": "p_inner"}, "is_output": false},
                    },
                    "connections": {"def1": {"c_in": statement("STACK")}}
                }
            },
            {
                "id": "p_inner",
                "name": "p_inner",
                "workspaceData": {
                    "blocks": {
                        "def2": {"id": "def2", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_inner"}, "is_output": false},
                        "wg": {"id": "wg", "type": "variables_set", "parent_id": "def2", "fields": {"variable": "g"}, "is_output": false},
                        "gn": {"id": "gn", "type": "math_number", "parent_id": "wg", "fields": {"NUM": "5"}, "is_output": true},
                    },
                    "connections": {"def2": {"wg": statement("STACK")}, "wg": {"gn": input("value")}}
                }
            }
        ]);
        assert_eq!(cse::eliminate_common_subexpressions(&mut partial_block), 1);
        let gp = graph(&partial_block);
        let cse_z = gp.next("hat").unwrap();
        assert_eq!(gp.kind(cse_z), "variables_set");
        assert_eq!(gp.field(gp.input(cse_z, "value").unwrap(), "variable"), "z");
        assert_eq!(gp.next(cse_z), Some("s0"));
        assert_eq!(gp.field("g1", "variable"), "g");
        assert_eq!(gp.field("g2", "variable"), "g");

        // 3. 会让出的过程（wait / 非 warp 循环 / 未知积木）仍然是 CSE 边界。
        for (proc_blocks, proc_edges) in [
            (
                json!({
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_yield"}, "is_output": false},
                    "w": {"id": "w", "type": "wait", "parent_id": "def", "is_output": false},
                    "wt": {"id": "wt", "type": "math_number", "parent_id": "w", "fields": {"NUM": "1"}, "is_output": true},
                }),
                json!({"def": {"w": statement("STACK")}, "w": {"wt": input("time")}}),
            ),
            (
                json!({
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_yield"}, "is_output": false},
                    "lp": {"id": "lp", "type": "repeat_n_times", "parent_id": "def", "is_output": false},
                    "n": {"id": "n", "type": "math_number", "parent_id": "lp", "fields": {"NUM": "2"}, "is_output": true},
                    "noop": {"id": "noop", "type": "kitten4_noop", "parent_id": "lp", "is_output": false},
                }),
                json!({"def": {"lp": statement("STACK")}, "lp": {"n": input("times"), "noop": statement("DO")}}),
            ),
            (
                json!({
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_yield"}, "is_output": false},
                    "unk": {"id": "unk", "type": "mystery_plugin_stmt", "parent_id": "def", "is_output": false},
                }),
                json!({"def": {"unk": statement("STACK")}}),
            ),
        ] {
            let mut yield_case = report(
                &["s1", "call", "s2"],
                vec![
                    var("s1", "hat", "variables_set", "a"),
                    var("g1", "s1", "variables_get", "g"),
                    block(
                        "call",
                        "s1",
                        "procedures_2_callnoreturn",
                        json!({"NAME": "p_yield"}),
                        false,
                    ),
                    var("s2", "call", "variables_set", "b"),
                    var("g2", "s2", "variables_get", "g"),
                ],
                edges(&[("s1", "g1", input("value")), ("s2", "g2", input("value"))]),
            );
            yield_case["procedures"] = json!([{
                "id": "p_yield",
                "name": "p_yield",
                "workspaceData": {"blocks": proc_blocks, "connections": proc_edges}
            }]);
            assert_eq!(cse::eliminate_common_subexpressions(&mut yield_case), 0);
        }
    }

    #[test]
    fn composite_pure_expressions_greedy_cse_cost_gate_and_impure_rejection() {
        let x_var = "__nekoc_ts_1_x";
        let y_var = "__nekoc_ts_1_y";
        let mul = |id: &str, parent: &str| {
            block(
                id,
                parent,
                "math_arithmetic",
                json!({"type": "multiply"}),
                true,
            )
        };

        // 1. 最大公共子树贪心匹配：s1 = (x+y)*2, s2 = (x+y)*2 + 1, s3 = (x+y) + 5
        //    先提 (x+y)*2（size=5），再提复用的 x+y（size=3）。
        let mut greedy = report(
            &["ix", "iy", "s1", "s2", "s3"],
            vec![
                var("ix", "hat", "variables_set", x_var),
                var("px", "ix", "variables_get", "p_in1"),
                var("iy", "ix", "variables_set", y_var),
                var("py", "iy", "variables_get", "p_in2"),
                var("s1", "iy", "variables_set", "a"),
                mul("m1", "s1"),
                add("xy1", "m1"),
                var("x1", "xy1", "variables_get", x_var),
                var("y1", "xy1", "variables_get", y_var),
                num("two1", "m1", "2"),
                var("s2", "s1", "variables_set", "b"),
                add("b_add", "s2"),
                mul("m2", "b_add"),
                add("xy2", "m2"),
                var("x2", "xy2", "variables_get", x_var),
                var("y2", "xy2", "variables_get", y_var),
                num("two2", "m2", "2"),
                num("one2", "b_add", "1"),
                var("s3", "s2", "variables_set", "c"),
                add("c_add", "s3"),
                add("xy3", "c_add"),
                var("x3", "xy3", "variables_get", x_var),
                var("y3", "xy3", "variables_get", y_var),
                num("five3", "c_add", "5"),
            ],
            edges(&[
                ("ix", "px", input("value")),
                ("iy", "py", input("value")),
                ("s1", "m1", input("value")),
                ("m1", "xy1", input("A")),
                ("m1", "two1", input("B")),
                ("xy1", "x1", input("A")),
                ("xy1", "y1", input("B")),
                ("s2", "b_add", input("value")),
                ("b_add", "m2", input("A")),
                ("b_add", "one2", input("B")),
                ("m2", "xy2", input("A")),
                ("m2", "two2", input("B")),
                ("xy2", "x2", input("A")),
                ("xy2", "y2", input("B")),
                ("s3", "c_add", input("value")),
                ("c_add", "xy3", input("A")),
                ("c_add", "five3", input("B")),
                ("xy3", "x3", input("A")),
                ("xy3", "y3", input("B")),
            ]),
        );
        greedy["initialValues"] = json!({"p_in1": 3, "p_in2": 4, "a": 0, "b": 0, "c": 0});
        assert_eq!(cse::eliminate_common_subexpressions(&mut greedy), 2);
        assert_eq!(storage::promote_temporaries(&mut greedy), 4);
        let gg = graph(&greedy);
        let decl = gg.next("hat").unwrap();
        assert_eq!(gg.kind(decl), "script_variables");
        assert_eq!(gg.next(decl), Some("ix"));
        assert_eq!(gg.next("ix"), Some("iy"));
        let cse_xy = gg.next("iy").unwrap();
        let cse_mul = gg.next(cse_xy).unwrap();
        assert_eq!(gg.next(cse_mul), Some("s1"));
        assert_eq!(gg.next("s1"), Some("s2"));
        assert_eq!(gg.next("s2"), Some("s3"));
        assert_eq!(gg.input(cse_xy, "value"), Some("xy1"));
        assert_eq!(gg.input(cse_mul, "value"), Some("m1"));
        let xy_tmp = {
            let v = gg.field(cse_xy, "variable");
            let parsed: Value = serde_json::from_str(v).unwrap();
            parsed["name"].as_str().unwrap().to_owned()
        };
        assert!(xy_tmp.starts_with("__nekoc_ts_cse_"));
        let mul_tmp = {
            let v = gg.field(cse_mul, "variable");
            let parsed: Value = serde_json::from_str(v).unwrap();
            parsed["name"].as_str().unwrap().to_owned()
        };
        assert!(mul_tmp.starts_with("__nekoc_ts_cse_"));
        assert_eq!(
            gg.kind(gg.input("m1", "A").unwrap()),
            "script_variables_value"
        );
        assert_eq!(gg.field(gg.input("m1", "A").unwrap(), "TEXT"), xy_tmp);
        assert_eq!(
            gg.kind(gg.input("s1", "value").unwrap()),
            "script_variables_value"
        );
        assert_eq!(gg.field(gg.input("s1", "value").unwrap(), "TEXT"), mul_tmp);
        assert_eq!(gg.kind("m2"), "script_variables_value");
        assert_eq!(gg.field("m2", "TEXT"), mul_tmp);
        assert_eq!(gg.kind("xy3"), "script_variables_value");
        assert_eq!(gg.field("xy3", "TEXT"), xy_tmp);

        // 2. 代价门控：x + 1（1.63 µs）重复 2 次不划算（3.39 > 3.26），重复 3 次才合并（4.02 < 4.89）。
        let mut two_x_plus_1 = report(
            &["ix", "s1", "s2"],
            vec![
                var("ix", "hat", "variables_set", x_var),
                var("px", "ix", "variables_get", "p_in1"),
                var("s1", "ix", "variables_set", "a"),
                add("a1", "s1"),
                var("x1", "a1", "variables_get", x_var),
                num("n1", "a1", "1"),
                var("s2", "s1", "variables_set", "b"),
                add("a2", "s2"),
                var("x2", "a2", "variables_get", x_var),
                num("n2", "a2", "1"),
            ],
            edges(&[
                ("ix", "px", input("value")),
                ("s1", "a1", input("value")),
                ("a1", "x1", input("A")),
                ("a1", "n1", input("B")),
                ("s2", "a2", input("value")),
                ("a2", "x2", input("A")),
                ("a2", "n2", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut two_x_plus_1), 0);

        let mut three_x_plus_1 = report(
            &["ix", "s1", "s2", "s3"],
            vec![
                var("ix", "hat", "variables_set", x_var),
                var("px", "ix", "variables_get", "p_in1"),
                var("s1", "ix", "variables_set", "a"),
                add("a1", "s1"),
                var("x1", "a1", "variables_get", x_var),
                num("n1", "a1", "1"),
                var("s2", "s1", "variables_set", "b"),
                add("a2", "s2"),
                var("x2", "a2", "variables_get", x_var),
                num("n2", "a2", "1"),
                var("s3", "s2", "variables_set", "c"),
                add("a3", "s3"),
                var("x3", "a3", "variables_get", x_var),
                num("n3", "a3", "1"),
            ],
            edges(&[
                ("ix", "px", input("value")),
                ("s1", "a1", input("value")),
                ("a1", "x1", input("A")),
                ("a1", "n1", input("B")),
                ("s2", "a2", input("value")),
                ("a2", "x2", input("A")),
                ("a2", "n2", input("B")),
                ("s3", "a3", input("value")),
                ("a3", "x3", input("A")),
                ("a3", "n3", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut three_x_plus_1), 1);

        // 3. 含 random_num / timer / check_key 的表达式绝不处理。
        for (impure_kind, impure_fields, impure_blocks, impure_edges) in [
            (
                "random_num",
                json!({}),
                vec![
                    num("r1a", "imp1", "1"),
                    num("r1b", "imp1", "10"),
                    num("r2a", "imp2", "1"),
                    num("r2b", "imp2", "10"),
                ],
                vec![
                    ("imp1", "r1a", input("A")),
                    ("imp1", "r1b", input("B")),
                    ("imp2", "r2a", input("A")),
                    ("imp2", "r2b", input("B")),
                ],
            ),
            ("timer", json!({}), vec![], vec![]),
            ("check_key", json!({"key": "space"}), vec![], vec![]),
        ] {
            let mut blocks = vec![
                var("ix", "hat", "variables_set", x_var),
                var("px", "ix", "variables_get", "p_in1"),
                var("s1", "ix", "variables_set", "a"),
                add("a1", "s1"),
                block("imp1", "a1", impure_kind, impure_fields.clone(), true),
                var("x1", "a1", "variables_get", x_var),
                var("s2", "s1", "variables_set", "b"),
                add("a2", "s2"),
                block("imp2", "a2", impure_kind, impure_fields, true),
                var("x2", "a2", "variables_get", x_var),
            ];
            blocks.extend(impure_blocks);
            let mut el = vec![
                ("ix", "px", input("value")),
                ("s1", "a1", input("value")),
                ("a1", "imp1", input("A")),
                ("a1", "x1", input("B")),
                ("s2", "a2", input("value")),
                ("a2", "imp2", input("A")),
                ("a2", "x2", input("B")),
            ];
            el.extend(impure_edges);
            let mut impure_r = report(&["ix", "s1", "s2"], blocks, edges(&el));
            assert_eq!(
                cse::eliminate_common_subexpressions(&mut impure_r),
                0,
                "{impure_kind} must not be CSE'd"
            );
        }

        // 4. 只在条件分支内出现的 list_item 不跨分支提前求值。
        let mut branch_list_item = report(
            &["if1", "if2"],
            vec![
                block("if1", "hat", "controls_if", json!({}), false),
                var("c1", "if1", "variables_get", "cond1"),
                var("s1", "if1", "variables_set", "a"),
                block("it1", "s1", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                num("n1", "it1", "1"),
                block("if2", "if1", "controls_if", json!({}), false),
                var("c2", "if2", "variables_get", "cond2"),
                var("s2", "if2", "variables_set", "b"),
                block("it2", "s2", "list_item", json!({"item": "any"}), true),
                list_ref("l2", "it2", "xs"),
                num("n2", "it2", "1"),
            ],
            edges(&[
                ("if1", "c1", input("IF0")),
                ("if1", "s1", statement("DO0")),
                ("s1", "it1", input("value")),
                ("it1", "l1", input("list")),
                ("it1", "n1", input("list_index")),
                ("if2", "c2", input("IF0")),
                ("if2", "s2", statement("DO0")),
                ("s2", "it2", input("value")),
                ("it2", "l2", input("list")),
                ("it2", "n2", input("list_index")),
            ]),
        );
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut branch_list_item),
            0
        );
    }

    #[test]
    fn skips_single_read_and_script_variable_reads() {
        // 1. 已外提/可提升的脚本变量影子（如 __nekoc_ts_hoist_0）只读不建 CSE 缓存，不生成 cse_0 = hoist_0 纯拷贝。
        let h_var = "__nekoc_ts_hoist_0";
        let mut hoisted_reads = report(
            &["h0", "s1", "s2", "s3"],
            vec![
                var("h0", "hat", "variables_set", h_var),
                var("gw", "h0", "variables_get", "g"),
                var("s1", "h0", "variables_set", "a"),
                var("r1", "s1", "variables_get", h_var),
                var("s2", "s1", "variables_set", "b"),
                var("r2", "s2", "variables_get", h_var),
                var("s3", "s2", "variables_set", "c"),
                add("a3", "s3"),
                var("r3", "a3", "variables_get", h_var),
                num("one", "a3", "1"),
            ],
            edges(&[
                ("h0", "gw", input("value")),
                ("s1", "r1", input("value")),
                ("s2", "r2", input("value")),
                ("s3", "a3", input("value")),
                ("a3", "r3", input("A")),
                ("a3", "one", input("B")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut hoisted_reads), 0);
        let gh = graph(&hoisted_reads);
        assert_eq!(gh.next("hat"), Some("h0"));
        assert_eq!(gh.next("h0"), Some("s1"));
        assert_eq!(gh.next("s1"), Some("s2"));
        assert_eq!(gh.next("s2"), Some("s3"));

        // 2. 前端脚本变量 script_variables_value 多次读取（单语句 >=3 次及跨语句）不建缓存。
        let mut script_reads = report(
            &["decl", "init_sv", "s1", "s2"],
            vec![
                block("decl", "hat", "script_variables", json!({}), false),
                block(
                    "dp",
                    "decl",
                    "script_variables_param",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                var(
                    "init_sv",
                    "decl",
                    "variables_set",
                    &storage::descriptor("sv"),
                ),
                num("n3", "init_sv", "3"),
                var("s1", "init_sv", "variables_set", "a"),
                add("a1", "s1"),
                add("a2", "a1"),
                block(
                    "sv1",
                    "a2",
                    "script_variables_value",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                block(
                    "sv2",
                    "a2",
                    "script_variables_value",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                block(
                    "sv3",
                    "a1",
                    "script_variables_value",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                var("s2", "s1", "variables_set", "b"),
                block(
                    "sv4",
                    "s2",
                    "script_variables_value",
                    json!({"TEXT": "sv"}),
                    true,
                ),
            ],
            edges(&[
                ("decl", "dp", input("PARAMS0")),
                ("init_sv", "n3", input("value")),
                ("s1", "a1", input("value")),
                ("a1", "a2", input("A")),
                ("a1", "sv3", input("B")),
                ("a2", "sv1", input("A")),
                ("a2", "sv2", input("B")),
                ("s2", "sv4", input("value")),
            ]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut script_reads), 0);

        // 3. 单个全局变量读或单个 x + 1（出现 1 次）不建缓存。
        let mut single_read = report(
            &["s1", "s2"],
            vec![
                var("s1", "hat", "variables_set", "a"),
                var("g1", "s1", "variables_get", "g"),
                var("s2", "s1", "variables_set", "b"),
                num("n1", "s2", "1"),
            ],
            edges(&[("s1", "g1", input("value")), ("s2", "n1", input("value"))]),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut single_read), 0);
    }

    #[test]
    fn slot_sensitive_list_cse() {
        let list_read = |id: &str, parent: &str, list_name: &str, idx: Value| {
            let l_id = format!("{id}_l");
            let i_id = format!("{id}_i");
            (
                vec![
                    block(id, parent, "list_item", json!({"item": "any"}), true),
                    list_ref(&l_id, id, list_name),
                    (
                        i_id.clone(),
                        json!({"id": i_id, "type": "math_number", "parent_id": id, "fields": {"NUM": idx}, "is_output": true}),
                    ),
                ],
                vec![
                    (id.to_owned(), l_id, input("list")),
                    (id.to_owned(), i_id, input("list_index")),
                ],
            )
        };
        let make_cross = |mid_write: Vec<(String, Value)>,
                          mid_edges: Vec<(&str, &str, Value)>,
                          idx1: Value,
                          idx2: Value| {
            let (mut b1, e1) = list_read("it1", "s1", "xs", idx1);
            let (mut b2, e2) = list_read("it2", "s2", "xs", idx2);
            let mut blocks = vec![
                var("s1", "hat", "variables_set", "a"),
                var("s2", "mid", "variables_set", "b"),
            ];
            blocks.append(&mut b1);
            blocks.append(&mut b2);
            blocks.extend(mid_write);
            let mut all_edges = vec![("s1", "it1", input("value")), ("s2", "it2", input("value"))];
            for (p, c, e) in mid_edges {
                all_edges.push((p, c, e));
            }
            let mut map = edges(&all_edges);
            for (p, c, e) in e1.into_iter().chain(e2) {
                map.entry(p).or_insert_with(|| json!({}))[c] = e;
            }
            report(&["s1", "mid", "s2"], blocks, map)
        };

        // 1. 写别的常量槽位（replace_list_item(xs, 2, 99)）时，同槽位 "1" 与 1.0 规范化合并。
        let mut diff_slot = make_cross(
            vec![
                block(
                    "mid",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                list_ref("ml", "mid", "xs"),
                num("mi", "mid", "2"),
                num("mv", "mid", "99"),
            ],
            vec![
                ("mid", "ml", input("list")),
                ("mid", "mi", input("list_index")),
                ("mid", "mv", input("list_item_value")),
            ],
            json!("1"),
            json!(1.0),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut diff_slot), 1);

        // 2. 写同一常量槽位（"1" vs 1.0）时不允许合并。
        let mut same_slot = make_cross(
            vec![
                block(
                    "mid",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                list_ref("ml", "mid", "xs"),
                (
                    "mi".into(),
                    json!({"id": "mi", "type": "math_number", "parent_id": "mid", "fields": {"NUM": 1.0}, "is_output": true}),
                ),
                num("mv", "mid", "99"),
            ],
            vec![
                ("mid", "ml", input("list")),
                ("mid", "mi", input("list_index")),
                ("mid", "mv", input("list_item_value")),
            ],
            json!("1"),
            json!("1"),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut same_slot), 0);

        // 3. 动态下标写与 append 不允许合并。
        let mut dyn_write = make_cross(
            vec![
                block(
                    "mid",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                list_ref("ml", "mid", "xs"),
                var("mi", "mid", "variables_get", "idx"),
                num("mv", "mid", "99"),
            ],
            vec![
                ("mid", "ml", input("list")),
                ("mid", "mi", input("list_index")),
                ("mid", "mv", input("list_item_value")),
            ],
            json!(1),
            json!(1),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut dyn_write), 0);

        let mut append_write = make_cross(
            vec![
                block("mid", "s1", "list_append", json!({}), false),
                list_ref("ml", "mid", "xs"),
                num("mv", "mid", "99"),
            ],
            vec![
                ("mid", "ml", input("list")),
                ("mid", "mv", input("list_item_value")),
            ],
            json!(1),
            json!(1),
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut append_write), 0);

        // 4. 调用写同槽位的过程不允许合并；调用只写别的常量槽位的过程允许合并。
        let mut proc_same_slot = make_cross(
            vec![block(
                "mid",
                "s1",
                "procedures_2_callnoreturn",
                json!({"NAME": "p_rep"}),
                false,
            )],
            vec![],
            json!(1),
            json!(1),
        );
        proc_same_slot["procedures"] = json!([{
            "id": "p_rep",
            "name": "p_rep",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_rep"}, "is_output": false},
                    "rep": {"id": "rep", "type": "replace_list_item", "parent_id": "def", "fields": {"item": "any"}, "is_output": false},
                    "rl": {"id": "rl", "type": "pure_list_get", "parent_id": "rep", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true},
                    "ri": {"id": "ri", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "1"}, "is_output": true},
                    "rv": {"id": "rv", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "7"}, "is_output": true}
                },
                "connections": {
                    "def": {"rep": statement("STACK")},
                    "rep": {"rl": input("list"), "ri": input("list_index"), "rv": input("list_item_value")}
                }
            }
        }]);
        assert_eq!(cse::eliminate_common_subexpressions(&mut proc_same_slot), 0);

        proc_same_slot["procedures"][0]["workspaceData"]["blocks"]["ri"]["fields"]["NUM"] =
            json!("2");
        assert_eq!(cse::eliminate_common_subexpressions(&mut proc_same_slot), 1);

        // 5. 独占过程 P(S) 内的 __nekocFrame：写槽位 2 时允许合并槽位 1 的重复读。
        let mut frame_cse = report(
            &["call"],
            vec![
                block(
                    "call",
                    "hat",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_frame"}),
                    false,
                ),
                block("tl", "call", "temporary_list", json!({}), true),
                num("t0", "tl", "0"),
                num("t1", "tl", "0"),
            ],
            edges(&[
                ("call", "tl", input("p_f")),
                ("tl", "t0", input("ITEM0")),
                ("tl", "t1", input("ITEM1")),
            ]),
        );
        frame_cse["procedures"] = json!([{
            "id": "p_frame",
            "name": "p_frame",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_frame"}, "is_output": false},
                    "p_f": {"id": "p_f", "type": "procedures_2_stable_parameter", "parent_id": "def", "fields": {"param_name": "__nekocFrame"}, "is_output": true},
                    "s1": {"id": "s1", "type": "variables_set", "parent_id": "def", "fields": {"variable": "a"}, "is_output": false},
                    "it1": {"id": "it1", "type": "list_item", "parent_id": "s1", "fields": {"item": "any"}, "is_output": true},
                    "f1": {"id": "f1", "type": "procedures_2_parameter", "parent_id": "it1", "fields": {"param_name": "__nekocFrame"}, "mutation": "<mutation id=\"p_f\"></mutation>", "is_output": true},
                    "i1": {"id": "i1", "type": "math_number", "parent_id": "it1", "fields": {"NUM": "1"}, "is_output": true},
                    "rep": {"id": "rep", "type": "replace_list_item", "parent_id": "s1", "fields": {"item": "any"}, "is_output": false},
                    "f2": {"id": "f2", "type": "procedures_2_parameter", "parent_id": "rep", "fields": {"param_name": "__nekocFrame"}, "mutation": "<mutation id=\"p_f\"></mutation>", "is_output": true},
                    "i2": {"id": "i2", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "2"}, "is_output": true},
                    "v2": {"id": "v2", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "9"}, "is_output": true},
                    "s2": {"id": "s2", "type": "variables_set", "parent_id": "rep", "fields": {"variable": "b"}, "is_output": false},
                    "it2": {"id": "it2", "type": "list_item", "parent_id": "s2", "fields": {"item": "any"}, "is_output": true},
                    "f3": {"id": "f3", "type": "procedures_2_parameter", "parent_id": "it2", "fields": {"param_name": "__nekocFrame"}, "mutation": "<mutation id=\"p_f\"></mutation>", "is_output": true},
                    "i3": {"id": "i3", "type": "math_number", "parent_id": "it2", "fields": {"NUM": "1"}, "is_output": true}
                },
                "connections": {
                    "def": {"p_f": input("PARAMS1"), "s1": statement("STACK")},
                    "s1": {"it1": input("value"), "rep": {"type": "next"}},
                    "it1": {"f1": input("list"), "i1": input("list_index")},
                    "rep": {"f2": input("list"), "i2": input("list_index"), "v2": input("list_item_value"), "s2": {"type": "next"}},
                    "s2": {"it2": input("value")},
                    "it2": {"f3": input("list"), "i3": input("list_index")}
                }
            }
        }]);
        assert_eq!(cse::eliminate_common_subexpressions(&mut frame_cse), 1);
    }

    #[test]
    fn skips_unresolved_and_dynamic_list_writes_in_cse() {
        let make_cross = |mid_write: Vec<(String, Value)>, mid_edges: Vec<(&str, &str, Value)>| {
            let mut blocks = vec![
                var("s1", "hat", "variables_set", "a"),
                block("it1", "s1", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                num("i1", "it1", "1"),
                var("s2", "mid", "variables_set", "b"),
                block("it2", "s2", "list_item", json!({"item": "any"}), true),
                list_ref("l2", "it2", "xs"),
                num("i2", "it2", "1"),
            ];
            let mut all_edges = vec![
                ("s1", "it1", input("value")),
                ("it1", "l1", input("list")),
                ("it1", "i1", input("list_index")),
                ("s2", "it2", input("value")),
                ("it2", "l2", input("list")),
                ("it2", "i2", input("list_index")),
            ];
            blocks.extend(mid_write);
            for (p, c, e) in mid_edges {
                all_edges.push((p, c, e));
            }
            report(&["s1", "mid", "s2"], blocks, edges(&all_edges))
        };

        // 1. 动态目标（variables_get）写其他槽位或 append，作废全部列表读，不允许合并 xs[1]。
        let mut dyn_replace_other_slot = make_cross(
            vec![
                block(
                    "mid",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                var("ml", "mid", "variables_get", "__dyn"),
                num("mi", "mid", "2"),
                num("mv", "mid", "99"),
            ],
            vec![
                ("mid", "ml", input("list")),
                ("mid", "mi", input("list_index")),
                ("mid", "mv", input("list_item_value")),
            ],
        );
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut dyn_replace_other_slot),
            0
        );

        let mut dyn_append = make_cross(
            vec![
                block("mid", "s1", "list_append", json!({}), false),
                var("ml", "mid", "variables_get", "__dyn"),
                num("mv", "mid", "99"),
            ],
            vec![
                ("mid", "ml", input("list")),
                ("mid", "mv", input("list_item_value")),
            ],
        );
        assert_eq!(cse::eliminate_common_subexpressions(&mut dyn_append), 0);

        // 2. 动态表达式目标（list_item(ys, 1)）写槽位 2，作废全部列表读，不允许合并 xs[1]。
        let mut expr_target_write = make_cross(
            vec![
                block(
                    "mid",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                block("ml", "mid", "list_item", json!({"item": "any"}), true),
                list_ref("mll", "ml", "ys"),
                num("mli", "ml", "1"),
                num("mi", "mid", "2"),
                num("mv", "mid", "99"),
            ],
            vec![
                ("mid", "ml", input("list")),
                ("ml", "mll", input("list")),
                ("ml", "mli", input("list_index")),
                ("mid", "mi", input("list_index")),
                ("mid", "mv", input("list_item_value")),
            ],
        );
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut expr_target_write),
            0
        );

        // 3. 过程对参数做 replace_list_item(..., 2, 99)，调用点缺实参或传动态表达式时作废全部列表读。
        let mut proc_missing_arg = make_cross(
            vec![block(
                "mid",
                "s1",
                "procedures_2_callnoreturn",
                json!({"NAME": "p_param_rep"}),
                false,
            )],
            vec![],
        );
        proc_missing_arg["procedures"] = json!([{
            "id": "p_param_rep",
            "name": "p_param_rep",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_param_rep"}, "is_output": false},
                    "p_arr": {"id": "p_arr", "type": "procedures_2_stable_parameter", "parent_id": "def", "fields": {"param_name": "arr"}, "is_output": true},
                    "rep": {"id": "rep", "type": "replace_list_item", "parent_id": "def", "fields": {"item": "any"}, "is_output": false},
                    "prm": {"id": "prm", "type": "procedures_2_parameter", "parent_id": "rep", "fields": {"param_name": "arr"}, "mutation": "<mutation id=\"p_arr\"></mutation>", "is_output": true},
                    "idx": {"id": "idx", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "2"}, "is_output": true},
                    "val": {"id": "val", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "99"}, "is_output": true}
                },
                "connections": {
                    "def": {"p_arr": input("PARAMS1"), "rep": statement("STACK")},
                    "rep": {"prm": input("list"), "idx": input("list_index"), "val": input("list_item_value")}
                }
            }
        }]);
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut proc_missing_arg),
            0
        );

        let mut proc_dyn_arg = make_cross(
            vec![
                block(
                    "mid",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_param_rep"}),
                    false,
                ),
                var("arg", "mid", "variables_get", "__dyn"),
            ],
            vec![("mid", "arg", input("p_arr"))],
        );
        proc_dyn_arg["procedures"] = proc_missing_arg["procedures"].clone();
        assert_eq!(cse::eliminate_common_subexpressions(&mut proc_dyn_arg), 0);

        // 4. 过程内写非新建 temporary_list 的过程参数 arr[2]，过程体内 xs[1] 也不得跨越合并。
        let mut inside_non_fresh_proc = report(
            &["call"],
            vec![
                block(
                    "call",
                    "hat",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_non_fresh"}),
                    false,
                ),
                list_ref("arg", "call", "xs"),
            ],
            edges(&[("call", "arg", input("p_arr"))]),
        );
        inside_non_fresh_proc["procedures"] = json!([{
            "id": "p_non_fresh",
            "name": "p_non_fresh",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_non_fresh"}, "is_output": false},
                    "p_arr": {"id": "p_arr", "type": "procedures_2_stable_parameter", "parent_id": "def", "fields": {"param_name": "arr"}, "is_output": true},
                    "s1": {"id": "s1", "type": "variables_set", "parent_id": "def", "fields": {"variable": "a"}, "is_output": false},
                    "it1": {"id": "it1", "type": "list_item", "parent_id": "s1", "fields": {"item": "any"}, "is_output": true},
                    "l1": {"id": "l1", "type": "pure_list_get", "parent_id": "it1", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true},
                    "i1": {"id": "i1", "type": "math_number", "parent_id": "it1", "fields": {"NUM": "1"}, "is_output": true},
                    "rep": {"id": "rep", "type": "replace_list_item", "parent_id": "s1", "fields": {"item": "any"}, "is_output": false},
                    "prm": {"id": "prm", "type": "procedures_2_parameter", "parent_id": "rep", "fields": {"param_name": "arr"}, "mutation": "<mutation id=\"p_arr\"></mutation>", "is_output": true},
                    "i2": {"id": "i2", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "2"}, "is_output": true},
                    "v2": {"id": "v2", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "9"}, "is_output": true},
                    "s2": {"id": "s2", "type": "variables_set", "parent_id": "rep", "fields": {"variable": "b"}, "is_output": false},
                    "it2": {"id": "it2", "type": "list_item", "parent_id": "s2", "fields": {"item": "any"}, "is_output": true},
                    "l2": {"id": "l2", "type": "pure_list_get", "parent_id": "it2", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true},
                    "i3": {"id": "i3", "type": "math_number", "parent_id": "it2", "fields": {"NUM": "1"}, "is_output": true}
                },
                "connections": {
                    "def": {"p_arr": input("PARAMS1"), "s1": statement("STACK")},
                    "s1": {"it1": input("value"), "rep": {"type": "next"}},
                    "it1": {"l1": input("list"), "i1": input("list_index")},
                    "rep": {"prm": input("list"), "i2": input("list_index"), "v2": input("list_item_value"), "s2": {"type": "next"}},
                    "s2": {"it2": input("value")},
                    "it2": {"l2": input("list"), "i3": input("list_index")}
                }
            }
        }]);
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut inside_non_fresh_proc),
            0
        );

        // 5. 动态目标读 list_item(script_variables_value(dyn_list), 1) 不允许跨越静态列表 ys 的 list_append 合并。
        let mut dyn_read_static_append = report(
            &["decl", "s1", "mid", "s2"],
            vec![
                block("decl", "hat", "script_variables", json!({}), false),
                block(
                    "dp",
                    "decl",
                    "script_variables_param",
                    json!({"TEXT": "dyn_list"}),
                    true,
                ),
                var("s1", "decl", "variables_set", "a"),
                block("it1", "s1", "list_item", json!({"item": "any"}), true),
                block(
                    "l1",
                    "it1",
                    "script_variables_value",
                    json!({"TEXT": "dyn_list"}),
                    true,
                ),
                num("i1", "it1", "1"),
                block("mid", "s1", "list_append", json!({}), false),
                list_ref("ml", "mid", "ys"),
                num("mv", "mid", "99"),
                var("s2", "mid", "variables_set", "b"),
                block("it2", "s2", "list_item", json!({"item": "any"}), true),
                block(
                    "l2",
                    "it2",
                    "script_variables_value",
                    json!({"TEXT": "dyn_list"}),
                    true,
                ),
                num("i2", "it2", "1"),
            ],
            edges(&[
                ("decl", "dp", input("PARAMS0")),
                ("s1", "it1", input("value")),
                ("it1", "l1", input("list")),
                ("it1", "i1", input("list_index")),
                ("mid", "ml", input("list")),
                ("mid", "mv", input("list_item_value")),
                ("s2", "it2", input("value")),
                ("it2", "l2", input("list")),
                ("it2", "i2", input("list_index")),
            ]),
        );
        assert_eq!(
            cse::eliminate_common_subexpressions(&mut dyn_read_static_append),
            0
        );
    }
}

mod constprop {
    use super::{block, input, num, statement};
    use nekoc::mir::{self, Graph, constprop};
    use nekoc::optimizer::optimize_report_for_kn;
    use serde_json::{Value, json};

    const T: &str = "__nekoc_ts_1_t";
    const U: &str = "__for_local_1_u";

    fn var(id: &str, parent: &str, kind: &str, name: &str) -> (String, Value) {
        block(
            id,
            parent,
            kind,
            json!({"variable": name}),
            kind == "variables_get",
        )
    }

    fn text(id: &str, parent: &str, s: &str) -> (String, Value) {
        block(id, parent, "text", json!({"TEXT": s}), true)
    }

    fn boolean(id: &str, parent: &str, b: bool) -> (String, Value) {
        block(
            id,
            parent,
            "logic_boolean",
            json!({"BOOL": if b { "true" } else { "false" }}),
            true,
        )
    }

    fn edges(pairs: &[(&str, &str, Value)]) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        for (parent, child, edge) in pairs {
            map.entry(parent.to_string()).or_insert_with(|| json!({}))[*child] = edge.clone();
        }
        map
    }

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
        json!({
            "workspaceData": {"blocks": all, "connections": edges},
            "initialValues": {"total": 0, "g": 1, "xs": [1, 2]},
            "procedures": [],
        })
    }

    fn graph(report: &Value) -> Graph {
        Graph::lift(&report["workspaceData"]).unwrap()
    }

    #[test]
    fn folds_literal_text_join_and_same_type_comparisons() {
        // text_join("hi ", 10, true) -> "hi 10true"
        let ws = json!({
            "blocks": {
                "hat": block("hat", "", "on_running_group_activated", json!({}), false).1,
                "set": var("set", "hat", "variables_set", "total").1,
                "join": {
                    "id": "join", "type": "text_join", "parent_id": "set",
                    "mutation": "<mutation items=\"3\"></mutation>", "is_output": true
                },
                "p0": text("p0", "join", "hi ").1,
                "p1": num("p1", "join", "10").1,
                "p2": boolean("p2", "join", true).1,
            },
            "connections": {
                "hat": {"set": {"type": "next"}},
                "set": {"join": input("value")},
                "join": {"p0": input("ADD0"), "p1": input("ADD1"), "p2": input("ADD2")},
            }
        });
        let (out, stats) = mir::optimize_workspace(&ws);
        let g = Graph::lift(&out).unwrap();
        assert_eq!(g.kind("join"), "text");
        assert_eq!(g.field("join", "TEXT"), "hi 10true");
        assert_eq!(stats.constant_folded, 1);

        // 含非字面量或缺少槽位的 text_join 不折叠。
        let mut with_var = ws.clone();
        with_var["blocks"]["p2"] = var("p2", "join", "variables_get", "g").1;
        let (_, stats) = mir::optimize_workspace(&with_var);
        assert_eq!(stats.constant_folded, 0);

        let mut missing_slot = ws.clone();
        missing_slot["blocks"]["join"]["mutation"] = json!("<mutation items=\"4\"></mutation>");
        let (_, stats) = mir::optimize_workspace(&missing_slot);
        assert_eq!(stats.constant_folded, 0);

        // Kitten N 文本比较：区分格式（"02" != "2"），关系按 UTF-16 码元字典序（"10" < "2"，"😀" < "\u{E000}"）。
        let cmp_case = |op: &str, a: (String, Value), b: (String, Value)| {
            let mut blocks = serde_json::Map::new();
            blocks.insert(
                "hat".into(),
                block("hat", "", "on_running_group_activated", json!({}), false).1,
            );
            blocks.insert("set".into(), var("set", "hat", "variables_set", "total").1);
            blocks.insert(
                "cmp".into(),
                block("cmp", "set", "logic_compare", json!({"OP": op}), true).1,
            );
            blocks.insert("a".into(), a.1);
            blocks.insert("b".into(), b.1);
            json!({
                "blocks": blocks,
                "connections": {
                    "hat": {"set": {"type": "next"}},
                    "set": {"cmp": input("value")},
                    "cmp": {"a": input("A"), "b": input("B")},
                }
            })
        };

        for (op, a, b, expected) in [
            ("EQ", text("a", "cmp", "02"), text("b", "cmp", "2"), false),
            ("NEQ", text("a", "cmp", "02"), text("b", "cmp", "2"), true),
            ("LT", text("a", "cmp", "10"), text("b", "cmp", "2"), true),
            ("GT", text("a", "cmp", "10"), text("b", "cmp", "2"), false),
            (
                "EQ",
                boolean("a", "cmp", true),
                boolean("b", "cmp", false),
                false,
            ),
            (
                "NEQ",
                boolean("a", "cmp", true),
                boolean("b", "cmp", false),
                true,
            ),
        ] {
            let (out, stats) = mir::optimize_workspace(&cmp_case(op, a, b));
            let g = Graph::lift(&out).unwrap();
            assert_eq!(g.kind("cmp"), "logic_boolean");
            assert_eq!(
                g.field("cmp", "BOOL"),
                if expected { "true" } else { "false" }
            );
            assert_eq!(stats.constant_folded, 1);
        }

        // 非 ASCII 文本的大小比较不折叠（官方 UTF-16 序与字节序可能不同）。
        let (out, _) = mir::optimize_workspace(&cmp_case(
            "LT",
            text("a", "cmp", "😀"),
            text("b", "cmp", "\u{E000}"),
        ));
        assert_eq!(Graph::lift(&out).unwrap().kind("cmp"), "logic_compare");

        // 混合类型组合与布尔大小比较不折叠。
        for (op, a, b) in [
            ("EQ", text("a", "cmp", "10"), num("b", "cmp", "10")),
            ("GT", text("a", "cmp", "10"), num("b", "cmp", "2")),
            ("EQ", boolean("a", "cmp", true), num("b", "cmp", "1")),
            ("EQ", text("a", "cmp", "true"), boolean("b", "cmp", true)),
            ("LT", boolean("a", "cmp", false), boolean("b", "cmp", true)),
        ] {
            let (_, stats) = mir::optimize_workspace(&cmp_case(op, a, b));
            assert_eq!(stats.constant_folded, 0);
        }
    }

    #[test]
    fn propagates_single_literal_assignment_across_script_and_folds_chain() {
        // t = 2; u = t + 3; total = u * 4  ->  total = 20
        let r = report(
            &["set_t", "set_u", "set_total"],
            vec![
                var("set_t", "hat", "variables_set", T),
                num("two", "set_t", "2"),
                var("set_u", "set_t", "variables_set", U),
                block(
                    "add",
                    "set_u",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                var("gt", "add", "variables_get", T),
                num("three", "add", "3"),
                var("set_total", "set_u", "variables_set", "total"),
                block(
                    "mul",
                    "set_total",
                    "math_arithmetic",
                    json!({"type": "multiply"}),
                    true,
                ),
                var("gu", "mul", "variables_get", U),
                num("four", "mul", "4"),
            ],
            edges(&[
                ("set_t", "two", input("value")),
                ("set_u", "add", input("value")),
                ("add", "gt", input("A")),
                ("add", "three", input("B")),
                ("set_total", "mul", input("value")),
                ("mul", "gu", input("A")),
                ("mul", "four", input("B")),
            ]),
        );
        let opt = optimize_report_for_kn(&r);
        assert_eq!(opt["optimization"]["propagated"], 2);
        assert_eq!(opt["optimization"]["constantFolded"], 2);
        assert_eq!(opt["optimization"]["deadStores"], 2);
        let g = graph(&opt);
        assert_eq!(g.next("hat"), Some("set_total"));
        assert_eq!(g.kind("mul"), "math_number");
        assert_eq!(g.field("mul", "NUM"), "20");

        // 文本/布尔传播并跨语句、在后续分支与循环中多次读取。
        let r_multi = report(
            &["set_s", "mid", "if"],
            vec![
                var("set_s", "hat", "variables_set", T),
                text("hi", "set_s", "hi"),
                var("mid", "set_s", "variables_set", "g"),
                num("one", "mid", "1"),
                block("if", "mid", "controls_if", json!({}), false),
                boolean("cond", "if", true),
                block("log1", "if", "console_log", json!({}), false),
                var("gs1", "log1", "variables_get", T),
                block("log2", "log1", "console_log", json!({}), false),
                var("gs2", "log2", "variables_get", T),
            ],
            edges(&[
                ("set_s", "hi", input("value")),
                ("mid", "one", input("value")),
                ("if", "cond", input("IF0")),
                ("if", "log1", statement("DO0")),
                ("log1", "gs1", input("console_log")),
                ("log1", "log2", json!({"type": "next"})),
                ("log2", "gs2", input("console_log")),
            ]),
        );
        let mut r_prop = r_multi.clone();
        assert_eq!(constprop::propagate_constants(&mut r_prop), 2);
        let g = graph(&r_prop);
        assert_eq!(g.kind("gs1"), "text");
        assert_eq!(g.field("gs1", "TEXT"), "hi");
        assert_eq!(g.kind("gs2"), "text");
        assert_eq!(g.field("gs2", "TEXT"), "hi");
    }

    #[test]
    fn propagates_inside_same_branch_or_statement_body_hat() {
        // if (g) { t = true; total = t; }
        let mut r = report(
            &["if"],
            vec![
                block("if", "hat", "controls_if", json!({}), false),
                var("cond", "if", "variables_get", "g"),
                var("set", "if", "variables_set", T),
                boolean("bt", "set", true),
                var("use", "set", "variables_set", "total"),
                var("get", "use", "variables_get", T),
            ],
            edges(&[
                ("if", "cond", input("IF0")),
                ("if", "set", statement("DO0")),
                ("set", "bt", input("value")),
                ("set", "use", json!({"type": "next"})),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(constprop::propagate_constants(&mut r), 1);
        let g = graph(&r);
        assert_eq!(g.kind("get"), "logic_boolean");
        assert_eq!(g.field("get", "BOOL"), "true");

        // self_listen 语句槽内先写后读。
        let mut listen = json!({
            "workspaceData": {
                "blocks": {
                    "hat": {"id": "hat", "type": "self_listen", "parent_id": "", "is_output": false},
                    "msg": {"id": "msg", "type": "text", "parent_id": "hat", "fields": {"TEXT": "go"}, "is_output": true},
                    "set": var("set", "hat", "variables_set", T).1,
                    "n": num("n", "set", "7").1,
                    "use": var("use", "set", "variables_set", "total").1,
                    "get": var("get", "use", "variables_get", T).1,
                },
                "connections": {
                    "hat": {"msg": input("message"), "set": statement("DO")},
                    "set": {"n": input("value"), "use": {"type": "next"}},
                    "use": {"get": input("value")},
                }
            },
            "initialValues": {"total": 0},
            "procedures": [],
        });
        assert_eq!(constprop::propagate_constants(&mut listen), 1);
        assert_eq!(graph(&listen).field("get", "NUM"), "7");
    }

    #[test]
    fn propagation_rejects_all_unsafe_variables_and_control_flow() {
        // 1. 用户变量与 `__` 库变量不处理。
        for name in ["user_var", "__pd_color"] {
            let mut r = report(
                &["set", "use"],
                vec![
                    var("set", "hat", "variables_set", name),
                    num("one", "set", "1"),
                    var("use", "set", "variables_set", "total"),
                    var("get", "use", "variables_get", name),
                ],
                edges(&[
                    ("set", "one", input("value")),
                    ("use", "get", input("value")),
                ]),
            );
            assert_eq!(constprop::propagate_constants(&mut r), 0, "{name}");
        }

        // 2. 在 initialValues 里不处理。
        let mut in_init = report(
            &["set", "use"],
            vec![
                var("set", "hat", "variables_set", T),
                num("one", "set", "1"),
                var("use", "set", "variables_set", "total"),
                var("get", "use", "variables_get", T),
            ],
            edges(&[
                ("set", "one", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        in_init["initialValues"][T] = json!(0);
        assert_eq!(constprop::propagate_constants(&mut in_init), 0);

        // 3. 被赋值两次不处理。
        let mut two_sets = report(
            &["s1", "s2", "use"],
            vec![
                var("s1", "hat", "variables_set", T),
                num("n1", "s1", "1"),
                var("s2", "s1", "variables_set", T),
                num("n2", "s2", "2"),
                var("use", "s2", "variables_set", "total"),
                var("get", "use", "variables_get", T),
            ],
            edges(&[
                ("s1", "n1", input("value")),
                ("s2", "n2", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(constprop::propagate_constants(&mut two_sets), 0);

        // 4. 有 change_variables 引用不处理。
        let mut with_chg = report(
            &["set", "chg", "use"],
            vec![
                var("set", "hat", "variables_set", T),
                num("n1", "set", "1"),
                block(
                    "chg",
                    "set",
                    "change_variables",
                    json!({"variable": T, "increase": "increase"}),
                    false,
                ),
                num("n2", "chg", "1"),
                var("use", "chg", "variables_set", "total"),
                var("get", "use", "variables_get", T),
            ],
            edges(&[
                ("set", "n1", input("value")),
                ("chg", "n2", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(constprop::propagate_constants(&mut with_chg), 0);

        // 5. 先读后写不处理。
        let mut read_before = report(
            &["use", "set"],
            vec![
                var("use", "hat", "variables_set", "total"),
                var("get", "use", "variables_get", T),
                var("set", "use", "variables_set", T),
                num("n1", "set", "1"),
            ],
            edges(&[
                ("use", "get", input("value")),
                ("set", "n1", input("value")),
            ]),
        );
        assert_eq!(constprop::propagate_constants(&mut read_before), 0);

        // 6. if 分支内赋值、分支外或 else 分支读取不处理。
        let mut if_escape = report(
            &["if", "use"],
            vec![
                block("if", "hat", "controls_if", json!({}), false),
                var("cond", "if", "variables_get", "g"),
                var("set", "if", "variables_set", T),
                num("n1", "set", "1"),
                var("use", "if", "variables_set", "total"),
                var("get", "use", "variables_get", T),
            ],
            edges(&[
                ("if", "cond", input("IF0")),
                ("if", "set", statement("DO0")),
                ("set", "n1", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        assert_eq!(constprop::propagate_constants(&mut if_escape), 0);

        // 7. 循环体里赋值、循环条件或循环后读取不处理；循环体里先读后写不处理。
        let mut loop_cond = report(
            &["loop"],
            vec![
                block("loop", "hat", "repeat_forever_until", json!({}), false),
                var("get", "loop", "variables_get", T),
                var("set", "loop", "variables_set", T),
                num("n1", "set", "1"),
            ],
            edges(&[
                ("loop", "get", input("condition")),
                ("loop", "set", statement("DO")),
                ("set", "n1", input("value")),
            ]),
        );
        assert_eq!(constprop::propagate_constants(&mut loop_cond), 0);

        let mut loop_read_first = report(
            &["loop"],
            vec![
                block("loop", "hat", "repeat_n_times", json!({}), false),
                num("times", "loop", "3"),
                var("use", "loop", "variables_set", "total"),
                var("get", "use", "variables_get", T),
                var("set", "use", "variables_set", T),
                num("n1", "set", "1"),
            ],
            edges(&[
                ("loop", "times", input("times")),
                ("loop", "use", statement("DO")),
                ("use", "get", input("value")),
                ("use", "set", json!({"type": "next"})),
                ("set", "n1", input("value")),
            ]),
        );
        assert_eq!(constprop::propagate_constants(&mut loop_read_first), 0);

        // 8. 跨事件脚本读取或过程定义内引用不处理。
        let mut cross_root = json!({
            "workspaceData": {
                "blocks": {
                    "hat1": block("hat1", "", "on_running_group_activated", json!({}), false).1,
                    "set": var("set", "hat1", "variables_set", T).1,
                    "n1": num("n1", "set", "1").1,
                    "hat2": block("hat2", "", "on_running_group_activated", json!({}), false).1,
                    "use": var("use", "hat2", "variables_set", "total").1,
                    "get": var("get", "use", "variables_get", T).1,
                },
                "connections": {
                    "hat1": {"set": {"type": "next"}},
                    "set": {"n1": input("value")},
                    "hat2": {"use": {"type": "next"}},
                    "use": {"get": input("value")},
                }
            },
            "initialValues": {"total": 0},
            "procedures": [],
        });
        assert_eq!(constprop::propagate_constants(&mut cross_root), 0);

        let mut in_proc = report(
            &["set", "use"],
            vec![
                var("set", "hat", "variables_set", T),
                num("n1", "set", "1"),
                var("use", "set", "variables_set", "total"),
                var("get", "use", "variables_get", T),
            ],
            edges(&[
                ("set", "n1", input("value")),
                ("use", "get", input("value")),
            ]),
        );
        in_proc["procedures"] = json!([{
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "is_output": false},
                    "g": var("g", "def", "variables_get", T).1,
                },
                "connections": {"def": {"g": statement("STACK")}}
            }
        }]);
        assert_eq!(constprop::propagate_constants(&mut in_proc), 0);
    }

    #[test]
    fn eliminates_dead_stores_only_when_unread_and_pure() {
        // 级联无用存储：u = 5; t = u + 1; total = 9（t、u 都没人读）。
        let mut r = report(
            &["su", "st", "keep"],
            vec![
                var("su", "hat", "variables_set", U),
                num("five", "su", "5"),
                var("st", "su", "variables_set", T),
                block("add", "st", "math_arithmetic", json!({"type": "add"}), true),
                var("gu", "add", "variables_get", U),
                num("one", "add", "1"),
                var("keep", "st", "variables_set", "total"),
                num("nine", "keep", "9"),
            ],
            edges(&[
                ("su", "five", input("value")),
                ("st", "add", input("value")),
                ("add", "gu", input("A")),
                ("add", "one", input("B")),
                ("keep", "nine", input("value")),
            ]),
        );
        assert_eq!(constprop::eliminate_dead_stores(&mut r), 2);
        let g = graph(&r);
        assert_eq!(g.next("hat"), Some("keep"));
        assert!(g.block("su").is_none() && g.block("st").is_none());

        // 含过程调用或非纯积木（random_num）时不删除。
        let mut with_call = report(
            &["st"],
            vec![
                var("st", "hat", "variables_set", T),
                block("call", "st", "procedures_2_callreturn", json!({}), true),
            ],
            edges(&[("st", "call", input("value"))]),
        );
        assert_eq!(constprop::eliminate_dead_stores(&mut with_call), 0);

        let mut with_rng = report(
            &["st"],
            vec![
                var("st", "hat", "variables_set", T),
                block("rng", "st", "random_num", json!({}), true),
            ],
            edges(&[("st", "rng", input("value"))]),
        );
        assert_eq!(constprop::eliminate_dead_stores(&mut with_rng), 0);

        // 用户变量 / `__` 变量 / initialValues 中的变量不删除。
        for name in ["total", "__pd_color"] {
            let mut user_r = report(
                &["st"],
                vec![
                    var("st", "hat", "variables_set", name),
                    num("one", "st", "1"),
                ],
                edges(&[("st", "one", input("value"))]),
            );
            assert_eq!(constprop::eliminate_dead_stores(&mut user_r), 0, "{name}");
        }
        let mut init_r = report(
            &["st"],
            vec![var("st", "hat", "variables_set", T), num("one", "st", "1")],
            edges(&[("st", "one", input("value"))]),
        );
        init_r["initialValues"][T] = json!(0);
        assert_eq!(constprop::eliminate_dead_stores(&mut init_r), 0);
    }
}

mod sink {
    use super::{block, input, num, statement};
    use nekoc::mir::{Graph, sink, storage};
    use nekoc::optimizer::optimize_report_for_kn;
    use serde_json::{Value, json};

    fn var(id: &str, parent: &str, kind: &str, name: &str) -> (String, Value) {
        block(
            id,
            parent,
            kind,
            json!({"variable": name}),
            kind == "variables_get",
        )
    }

    fn add(id: &str, parent: &str) -> (String, Value) {
        block(id, parent, "math_arithmetic", json!({"type": "add"}), true)
    }

    fn edges(pairs: &[(&str, &str, Value)]) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        for (parent, child, edge) in pairs {
            map.entry(parent.to_string()).or_insert_with(|| json!({}))[*child] = edge.clone();
        }
        map
    }

    fn report(
        hat_kind: &str,
        chain: &[&str],
        blocks: Vec<(String, Value)>,
        mut edges: serde_json::Map<String, Value>,
    ) -> Value {
        let mut all: serde_json::Map<String, Value> =
            [block("hat", "", hat_kind, json!({}), false)]
                .into_iter()
                .collect();
        all.extend(blocks);
        let mut previous = "hat".to_owned();
        for id in chain {
            edges.entry(previous.clone()).or_insert_with(|| json!({}))[*id] =
                json!({"type": "next"});
            previous = (*id).to_owned();
        }
        json!({
            "workspaceData": {"blocks": all, "connections": edges},
            "initialValues": {"g": 0},
            "procedures": [],
        })
    }

    fn collect_chain(graph: &Graph, first: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = first.map(str::to_owned);
        while let Some(id) = cur {
            out.push(id.clone());
            cur = graph.next(&id).map(str::to_owned);
        }
        out
    }

    #[test]
    fn sinks_multi_write_and_flushes_at_yield_call_and_end() {
        // g = 1; wait(1); g = g + 2; callProc(); g = 3;
        let r = report(
            "on_running_group_activated",
            &["s1", "w", "s2", "call", "s3"],
            vec![
                var("s1", "hat", "variables_set", "g"),
                num("n1", "s1", "1"),
                block("w", "s1", "wait", json!({}), false),
                num("wt", "w", "1"),
                var("s2", "w", "variables_set", "g"),
                add("a", "s2"),
                var("gg", "a", "variables_get", "g"),
                num("n2", "a", "2"),
                block("call", "s2", "procedures_2_callnoreturn", json!({}), false),
                var("s3", "call", "variables_set", "g"),
                num("n3", "s3", "3"),
            ],
            edges(&[
                ("s1", "n1", input("value")),
                ("w", "wt", input("time")),
                ("s2", "a", input("value")),
                ("a", "gg", input("A")),
                ("a", "n2", input("B")),
                ("s3", "n3", input("value")),
            ]),
        );

        let optimized = optimize_report_for_kn(&r);
        assert_eq!(optimized["optimization"]["sunk"], 1);
        assert_eq!(optimized["optimization"]["scriptVariables"], 1);

        let graph = Graph::lift(&optimized["workspaceData"]).unwrap();
        let chain = collect_chain(&graph, graph.next("hat"));
        // 声明 -> 初值加载(shadow=g) -> s1 -> flush -> w -> s2 -> flush -> call -> s3 -> flush
        assert_eq!(graph.kind(&chain[0]), "script_variables");
        assert_eq!(graph.kind(&chain[1]), "variables_set");
        assert!(storage::is_descriptor(graph.field(&chain[1], "variable")));
        assert_eq!(
            graph.kind(graph.input(&chain[1], "value").unwrap()),
            "variables_get"
        );
        assert_eq!(
            graph.field(graph.input(&chain[1], "value").unwrap(), "variable"),
            "g"
        );

        assert_eq!(chain[2], "s1");
        assert!(storage::is_descriptor(graph.field("s1", "variable")));
        // s1 之后、wait 之前插回 g = shadow
        assert_eq!(graph.kind(&chain[3]), "variables_set");
        assert_eq!(graph.field(&chain[3], "variable"), "g");
        assert_eq!(
            graph.kind(graph.input(&chain[3], "value").unwrap()),
            "script_variables_value"
        );
        assert_eq!(chain[4], "w");

        assert_eq!(chain[5], "s2");
        assert_eq!(graph.kind("gg"), "script_variables_value");
        // s2 之后、call 之前插回 g = shadow
        assert_eq!(graph.kind(&chain[6]), "variables_set");
        assert_eq!(graph.field(&chain[6], "variable"), "g");
        assert_eq!(chain[7], "call");

        assert_eq!(chain[8], "s3");
        // 脚本末尾插回 g = shadow
        assert_eq!(graph.kind(&chain[9]), "variables_set");
        assert_eq!(graph.field(&chain[9], "variable"), "g");
        assert_eq!(chain.len(), 10);
    }

    #[test]
    fn a_final_continue_is_an_exit_from_a_counted_warp_loop() {
        let mut r = report(
            "on_running_group_activated",
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                block("lp", "w", "repeat_n_times", json!({}), false),
                num("times", "lp", "3"),
                var("inc", "lp", "change_variables", "g"),
                num("one", "inc", "1"),
                block("skip", "inc", "_continue_statement", json!({}), false),
            ],
            edges(&[
                ("w", "lp", statement("DO")),
                ("lp", "times", input("times")),
                ("lp", "inc", statement("DO")),
                ("inc", "one", input("value")),
                ("inc", "skip", json!({"type": "next"})),
            ]),
        );
        assert_eq!(sink::sink_globals(&mut r), 1);
        let g = Graph::lift(&r["workspaceData"]).unwrap();
        assert_eq!(g.next("inc"), Some("skip"));
        let store = g.next("lp").expect("write back after final continue");
        assert_eq!(g.kind(store), "variables_set");
        assert_eq!(g.field(store, "variable"), "g");
    }

    #[test]
    fn flushes_non_warp_loop_end_and_skips_inside_warp_loop() {
        // 非 warp 循环：循环体末尾插回，含 break/continue 时在跳转前也插回。
        let mut non_warp = report(
            "on_running_group_activated",
            &["loop"],
            vec![
                block("loop", "hat", "repeat_n_times", json!({}), false),
                num("times", "loop", "5"),
                var("inc", "loop", "change_variables", "g"),
                num("one", "inc", "1"),
                block("ifb", "inc", "controls_if", json!({}), false),
                block("c1", "ifb", "logic_boolean", json!({"BOOL": "true"}), true),
                block("brk", "ifb", "break", json!({}), false),
                block("cont", "ifb", "_continue_statement", json!({}), false),
            ],
            edges(&[
                ("loop", "times", input("times")),
                ("loop", "inc", statement("DO")),
                ("inc", "one", input("value")),
                ("inc", "ifb", json!({"type": "next"})),
                ("ifb", "c1", input("IF0")),
                ("ifb", "brk", statement("DO0")),
                ("ifb", "cont", json!({"type": "next"})),
            ]),
        );
        assert_eq!(sink::sink_globals(&mut non_warp), 1);
        let g = Graph::lift(&non_warp["workspaceData"]).unwrap();
        let top = collect_chain(&g, g.next("hat"));
        // 非 warp 循环体内已插回，循环后不再重复插回。
        assert_eq!(top.last().map(String::as_str), Some("loop"));
        let do_chain = collect_chain(&g, g.statement("loop", "DO"));
        assert_eq!(do_chain[0], "inc");
        assert_eq!(do_chain[1], "ifb");
        // continue 前插回
        assert_eq!(g.kind(&do_chain[2]), "variables_set");
        assert_eq!(g.field(&do_chain[2], "variable"), "g");
        assert_eq!(do_chain[3], "cont");
        // continue 之后执行不到，不再重复插回循环体末尾的写回。
        assert_eq!(do_chain.len(), 4);
        // break 前插回
        let if_do = collect_chain(&g, g.statement("ifb", "DO0"));
        assert_eq!(g.kind(&if_do[0]), "variables_set");
        assert_eq!(g.field(&if_do[0], "variable"), "g");
        assert_eq!(if_do[1], "brk");

        // warp 嵌套循环：内部循环体与内层循环后均不插回，仅在外层 warp 循环结束后插回一次。
        let mut warped = report(
            "on_running_group_activated",
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                block("outer", "w", "repeat_n_times", json!({}), false),
                num("t1", "outer", "4"),
                block("inner", "outer", "repeat_n_times", json!({}), false),
                num("t2", "inner", "3"),
                var("inc", "inner", "change_variables", "g"),
                num("one", "inc", "1"),
            ],
            edges(&[
                ("w", "outer", statement("DO")),
                ("outer", "t1", input("times")),
                ("outer", "inner", statement("DO")),
                ("inner", "t2", input("times")),
                ("inner", "inc", statement("DO")),
                ("inc", "one", input("value")),
            ]),
        );
        assert_eq!(sink::sink_globals(&mut warped), 1);
        let gw = Graph::lift(&warped["workspaceData"]).unwrap();
        let inner_do = collect_chain(&gw, gw.statement("inner", "DO"));
        assert_eq!(inner_do, vec!["inc"]);
        let outer_do = collect_chain(&gw, gw.statement("outer", "DO"));
        assert_eq!(outer_do, vec!["inner"]);
        let w_do = collect_chain(&gw, gw.statement("w", "DO"));
        assert_eq!(w_do[0], "outer");
        assert_eq!(gw.kind(&w_do[1]), "variables_set");
        assert_eq!(gw.field(&w_do[1], "variable"), "g");
        assert_eq!(w_do.len(), 2);
    }

    #[test]
    fn skips_all_safety_and_profitability_counterexamples() {
        let two_writes_for = |hat_kind: &str, name: &str| {
            report(
                hat_kind,
                &["s1", "s2"],
                vec![
                    var("s1", "hat", "variables_set", name),
                    num("n1", "s1", "1"),
                    var("s2", "s1", "variables_set", name),
                    num("n2", "s2", "2"),
                ],
                edges(&[("s1", "n1", input("value")), ("s2", "n2", input("value"))]),
            )
        };

        // 1. 编译器临时变量与 __ 库变量不处理。
        assert_eq!(
            sink::sink_globals(&mut two_writes_for(
                "on_running_group_activated",
                "__nekoc_ts_1_x"
            )),
            0
        );
        assert_eq!(
            sink::sink_globals(&mut two_writes_for(
                "on_running_group_activated",
                "__lib_state"
            )),
            0
        );

        // 2. 过程定义引用不处理。
        let mut with_proc = two_writes_for("on_running_group_activated", "g");
        with_proc["procedures"] = json!([{
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "is_output": false},
                    "ps": {"id": "ps", "type": "variables_set", "parent_id": "def", "fields": {"variable": "g"}, "is_output": false},
                    "pn": {"id": "pn", "type": "math_number", "parent_id": "ps", "fields": {"NUM": "9"}, "is_output": true}
                },
                "connections": {"def": {"ps": statement("STACK")}, "ps": {"pn": input("value")}}
            }
        }]);
        assert_eq!(sink::sink_globals(&mut with_proc), 0);

        // 3. 其他事件脚本 / 角色引用不处理。
        let mut with_sprite = two_writes_for("on_running_group_activated", "g");
        with_sprite["resources"] = json!({
            "sprites": [{
                "workspaceData": {
                    "blocks": {
                        "h2": {"id": "h2", "type": "on_running_group_activated", "parent_id": "", "is_output": false},
                        "rg": {"id": "rg", "type": "variables_get", "parent_id": "h2", "fields": {"variable": "g"}, "is_output": true},
                        "log": {"id": "log", "type": "console_log", "parent_id": "h2", "is_output": false}
                    },
                    "connections": {"h2": {"log": {"type": "next"}}, "log": {"rg": input("console_log")}}
                }
            }]
        });
        assert_eq!(sink::sink_globals(&mut with_sprite), 0);

        // 4. show_hide_variables 显示积木与 when 监视帽子不处理。
        let mut with_show = report(
            "on_running_group_activated",
            &["s1", "s2", "show"],
            vec![
                var("s1", "hat", "variables_set", "g"),
                num("n1", "s1", "1"),
                var("s2", "s1", "variables_set", "g"),
                num("n2", "s2", "2"),
                block(
                    "show",
                    "s2",
                    "show_hide_variables",
                    json!({"variable": "g", "show_hide": "show"}),
                    false,
                ),
            ],
            edges(&[("s1", "n1", input("value")), ("s2", "n2", input("value"))]),
        );
        assert_eq!(sink::sink_globals(&mut with_show), 0);

        // 5. 可能并发的帽子（on_keydown / self_listen / when / sprite_on_tap / on_bump_actor / start_as_clone）不处理。
        for hat in [
            "on_keydown",
            "self_listen",
            "when",
            "sprite_on_tap",
            "on_bump_actor",
            "start_as_clone",
        ] {
            assert_eq!(
                sink::sink_globals(&mut two_writes_for(hat, "g")),
                0,
                "concurrent hat {hat} must be skipped"
            );
        }

        // 6. 含克隆（mirror）的工程里，角色自己的开始帽子不处理。
        let mut cloned_sprite = json!({
            "workspaceData": {
                "blocks": {
                    "h0": {"id": "h0", "type": "on_running_group_activated", "parent_id": "", "is_output": false},
                    "m": {"id": "m", "type": "mirror", "parent_id": "h0", "fields": {"sprite": "s"}, "is_output": false}
                },
                "connections": {"h0": {"m": {"type": "next"}}}
            },
            "resources": {
                "sprites": [{
                    "workspaceData": two_writes_for("on_running_group_activated", "g")["workspaceData"].clone()
                }]
            },
            "initialValues": {"g": 0},
            "procedures": []
        });
        assert_eq!(sink::sink_globals(&mut cloned_sprite), 0);

        // 7. tell / sync_tell 语句槽内访问的变量不处理。
        let mut with_tell = report(
            "on_running_group_activated",
            &["s1", "t"],
            vec![
                var("s1", "hat", "variables_set", "g"),
                num("n1", "s1", "1"),
                block("t", "s1", "tell", json!({"sprite": "other"}), false),
                var("s2", "t", "variables_set", "g"),
                num("n2", "s2", "2"),
            ],
            edges(&[
                ("s1", "n1", input("value")),
                ("t", "s2", statement("DO")),
                ("s2", "n2", input("value")),
            ]),
        );
        assert_eq!(sink::sink_globals(&mut with_tell), 0);

        // 8. 未知语句槽或循环条件含过程调用的控制流不处理。
        let mut call_in_while = report(
            "on_running_group_activated",
            &["s1", "wh"],
            vec![
                var("s1", "hat", "variables_set", "g"),
                num("n1", "s1", "1"),
                block("wh", "s1", "controls_while", json!({}), false),
                block("cr", "wh", "procedures_2_callreturn", json!({}), true),
                var("s2", "wh", "variables_set", "g"),
                num("n2", "s2", "2"),
            ],
            edges(&[
                ("s1", "n1", input("value")),
                ("wh", "cr", input("BOOL")),
                ("wh", "s2", statement("DO")),
                ("s2", "n2", input("value")),
            ]),
        );
        assert_eq!(sink::sink_globals(&mut call_in_while), 0);

        // 9. 只读（writes=0）或单次循环外写入且读<=1 不下沉。
        let mut single_write = report(
            "on_running_group_activated",
            &["s1"],
            vec![var("s1", "hat", "variables_set", "g"), num("n1", "s1", "1")],
            edges(&[("s1", "n1", input("value"))]),
        );
        assert_eq!(sink::sink_globals(&mut single_write), 0);
    }

    #[test]
    fn sinks_single_script_called_procedures_and_frontend_globals_without_inner_call_flush() {
        // S: warp { repeat(5) { call p1(); } }
        // p1: __flow_1 += 1; g = call p2();
        // p2: return __flow_1 + 1;
        let mut r = report(
            "on_running_group_activated",
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                block("lp", "w", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                block(
                    "call1",
                    "lp",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p1"}),
                    false,
                ),
            ],
            edges(&[
                ("w", "lp", statement("DO")),
                ("lp", "times", input("times")),
                ("lp", "call1", statement("DO")),
            ]),
        );
        r["initialValues"] = json!({"g": 0, "__flow_1": 0});
        r["procedures"] = json!([
            {
                "id": "p1",
                "name": "p1",
                "workspaceData": {
                    "blocks": {
                        "def1": {"id": "def1", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p1"}, "is_output": false},
                        "p1_inc": {"id": "p1_inc", "type": "change_variables", "parent_id": "def1", "fields": {"variable": "__flow_1", "increase": "increase"}, "is_output": false},
                        "p1_one": {"id": "p1_one", "type": "math_number", "parent_id": "p1_inc", "fields": {"NUM": "1"}, "is_output": true},
                        "p1_set": {"id": "p1_set", "type": "variables_set", "parent_id": "p1_inc", "fields": {"variable": "g"}, "is_output": false},
                        "call2": {"id": "call2", "type": "procedures_2_callreturn", "parent_id": "p1_set", "fields": {"NAME": "p2"}, "is_output": true}
                    },
                    "connections": {
                        "def1": {"p1_inc": statement("STACK")},
                        "p1_inc": {"p1_one": input("value"), "p1_set": {"type": "next"}},
                        "p1_set": {"call2": input("value")}
                    }
                }
            },
            {
                "id": "p2",
                "name": "p2",
                "workspaceData": {
                    "blocks": {
                        "def2": {"id": "def2", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p2"}, "is_output": false},
                        "p2_ret": {"id": "p2_ret", "type": "procedures_2_return_value", "parent_id": "def2", "mutation": "<mutation xmlns=\"http://www.w3.org/1999/xhtml\" items=\"1\"></mutation>", "is_output": false},
                        "p2_add": {"id": "p2_add", "type": "math_arithmetic", "parent_id": "p2_ret", "fields": {"type": "add"}, "is_output": true},
                        "p2_get": {"id": "p2_get", "type": "variables_get", "parent_id": "p2_add", "fields": {"variable": "__flow_1"}, "is_output": true},
                        "p2_one": {"id": "p2_one", "type": "math_number", "parent_id": "p2_add", "fields": {"NUM": "1"}, "is_output": true}
                    },
                    "connections": {
                        "def2": {"p2_ret": statement("STACK")},
                        "p2_ret": {"p2_add": input("VALUE")},
                        "p2_add": {"p2_get": input("A"), "p2_one": input("B")}
                    }
                }
            }
        ]);

        let optimized = optimize_report_for_kn(&r);
        assert_eq!(optimized["optimization"]["sunk"], 2);
        assert_eq!(optimized["optimization"]["scriptVariables"], 2);

        let sg = Graph::lift(&optimized["workspaceData"]).unwrap();
        let top = collect_chain(&sg, sg.next("hat"));
        // 声明 -> load(__flow_1) -> load(g) -> warp
        assert_eq!(top.len(), 4);
        assert_eq!(sg.kind(&top[0]), "script_variables");
        let load0_rhs = sg.input(&top[1], "value").unwrap();
        let load1_rhs = sg.input(&top[2], "value").unwrap();
        assert_eq!(sg.kind(load0_rhs), "variables_get");
        assert_eq!(sg.kind(load1_rhs), "variables_get");
        let loaded_vars = [
            sg.field(load0_rhs, "variable"),
            sg.field(load1_rhs, "variable"),
        ];
        assert_eq!(loaded_vars, ["__flow_1", "g"]);
        assert!(storage::is_descriptor(sg.field(&top[1], "variable")));
        assert!(storage::is_descriptor(sg.field(&top[2], "variable")));
        assert_eq!(top[3], "w");

        // warp 内循环体只有 call1，不写回；循环结束后一次性写回 __flow_1 和 g。
        assert_eq!(collect_chain(&sg, sg.statement("lp", "DO")), vec!["call1"]);
        let w_do = collect_chain(&sg, sg.statement("w", "DO"));
        assert_eq!(w_do.len(), 3);
        assert_eq!(w_do[0], "lp");
        assert_eq!(sg.kind(&w_do[1]), "variables_set");
        assert_eq!(sg.field(&w_do[1], "variable"), "__flow_1");
        assert_eq!(
            sg.kind(sg.input(&w_do[1], "value").unwrap()),
            "script_variables_value"
        );
        assert_eq!(sg.kind(&w_do[2]), "variables_set");
        assert_eq!(sg.field(&w_do[2], "variable"), "g");
        assert_eq!(
            sg.kind(sg.input(&w_do[2], "value").unwrap()),
            "script_variables_value"
        );

        // 过程 p1 与 p2 内不插 script_variables，也不在内部过程调用/返回前写回。
        let p1g = Graph::lift(&optimized["procedures"][0]["workspaceData"]).unwrap();
        let p1_chain = collect_chain(&p1g, p1g.statement("def1", "STACK"));
        assert_eq!(p1_chain, vec!["p1_inc", "p1_set"]);
        assert!(storage::is_descriptor(p1g.field("p1_inc", "variable")));
        assert!(storage::is_descriptor(p1g.field("p1_set", "variable")));

        let p2g = Graph::lift(&optimized["procedures"][1]["workspaceData"]).unwrap();
        let p2_chain = collect_chain(&p2g, p2g.statement("def2", "STACK"));
        assert_eq!(p2_chain, vec!["p2_ret"]);
        assert_eq!(p2g.kind("p2_get"), "script_variables_value");
    }

    #[test]
    fn flushes_before_wait_and_non_warp_loop_end_inside_called_procedure() {
        // S: g = 1; call p1(); g = 4;
        // p1: g += 1; wait(1); repeat(3) { g += 2; }
        let mut r = report(
            "on_running_group_activated",
            &["s1", "call", "s2"],
            vec![
                var("s1", "hat", "variables_set", "g"),
                num("n1", "s1", "1"),
                block(
                    "call",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p1"}),
                    false,
                ),
                var("s2", "call", "variables_set", "g"),
                num("n4", "s2", "4"),
            ],
            edges(&[("s1", "n1", input("value")), ("s2", "n4", input("value"))]),
        );
        r["procedures"] = json!([{
            "id": "p1",
            "name": "p1",
            "workspaceData": {
                "blocks": {
                    "def1": {"id": "def1", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p1"}, "is_output": false},
                    "p_inc": {"id": "p_inc", "type": "change_variables", "parent_id": "def1", "fields": {"variable": "g", "increase": "increase"}, "is_output": false},
                    "p_one": {"id": "p_one", "type": "math_number", "parent_id": "p_inc", "fields": {"NUM": "1"}, "is_output": true},
                    "p_wait": {"id": "p_wait", "type": "wait", "parent_id": "p_inc", "is_output": false},
                    "p_wt": {"id": "p_wt", "type": "math_number", "parent_id": "p_wait", "fields": {"NUM": "1"}, "is_output": true},
                    "p_lp": {"id": "p_lp", "type": "repeat_n_times", "parent_id": "p_wait", "is_output": false},
                    "p_times": {"id": "p_times", "type": "math_number", "parent_id": "p_lp", "fields": {"NUM": "3"}, "is_output": true},
                    "p_lp_inc": {"id": "p_lp_inc", "type": "change_variables", "parent_id": "p_lp", "fields": {"variable": "g", "increase": "increase"}, "is_output": false},
                    "p_two": {"id": "p_two", "type": "math_number", "parent_id": "p_lp_inc", "fields": {"NUM": "2"}, "is_output": true}
                },
                "connections": {
                    "def1": {"p_inc": statement("STACK")},
                    "p_inc": {"p_one": input("value"), "p_wait": {"type": "next"}},
                    "p_wait": {"p_wt": input("time"), "p_lp": {"type": "next"}},
                    "p_lp": {"p_times": input("times"), "p_lp_inc": statement("DO")},
                    "p_lp_inc": {"p_two": input("value")}
                }
            }
        }]);

        let optimized = optimize_report_for_kn(&r);
        assert_eq!(optimized["optimization"]["sunk"], 1);
        assert_eq!(optimized["optimization"]["scriptVariables"], 1);

        let sg = Graph::lift(&optimized["workspaceData"]).unwrap();
        let top = collect_chain(&sg, sg.next("hat"));
        // 声明 -> load -> s1 -> call(不写回) -> s2 -> flush(末尾写回)
        assert_eq!(top.len(), 6);
        assert_eq!(sg.kind(&top[0]), "script_variables");
        assert_eq!(sg.kind(&top[1]), "variables_set");
        assert!(storage::is_descriptor(sg.field(&top[1], "variable")));
        assert_eq!(top[2], "s1");
        assert!(storage::is_descriptor(sg.field("s1", "variable")));
        assert_eq!(top[3], "call");
        assert_eq!(top[4], "s2");
        assert!(storage::is_descriptor(sg.field("s2", "variable")));
        assert_eq!(sg.kind(&top[5]), "variables_set");
        assert_eq!(sg.field(&top[5], "variable"), "g");
        assert_eq!(
            sg.kind(sg.input(&top[5], "value").unwrap()),
            "script_variables_value"
        );

        let p1g = Graph::lift(&optimized["procedures"][0]["workspaceData"]).unwrap();
        let p1_chain = collect_chain(&p1g, p1g.statement("def1", "STACK"));
        // p_inc -> flush(wait 前写回) -> p_wait -> p_lp (过程末尾不重复写回)
        assert_eq!(p1_chain.len(), 4);
        assert_eq!(p1_chain[0], "p_inc");
        assert!(storage::is_descriptor(p1g.field("p_inc", "variable")));
        assert_eq!(p1g.kind(&p1_chain[1]), "variables_set");
        assert_eq!(p1g.field(&p1_chain[1], "variable"), "g");
        assert_eq!(
            p1g.kind(p1g.input(&p1_chain[1], "value").unwrap()),
            "script_variables_value"
        );
        assert_eq!(p1_chain[2], "p_wait");
        assert_eq!(p1_chain[3], "p_lp");

        let lp_do = collect_chain(&p1g, p1g.statement("p_lp", "DO"));
        // 非 warp 循环体末尾写回
        assert_eq!(lp_do.len(), 2);
        assert_eq!(lp_do[0], "p_lp_inc");
        assert!(storage::is_descriptor(p1g.field("p_lp_inc", "variable")));
        assert_eq!(p1g.kind(&lp_do[1]), "variables_set");
        assert_eq!(p1g.field(&lp_do[1], "variable"), "g");
    }

    #[test]
    fn skips_shared_recursive_and_tell_called_procedures_but_flushes_outside_calls() {
        let make_base = || {
            let mut r = report(
                "on_running_group_activated",
                &["s1", "call"],
                vec![
                    var("s1", "hat", "variables_set", "g"),
                    num("n1", "s1", "1"),
                    block(
                        "call",
                        "s1",
                        "procedures_2_callnoreturn",
                        json!({"NAME": "p1"}),
                        false,
                    ),
                ],
                edges(&[("s1", "n1", input("value"))]),
            );
            r["procedures"] = json!([{
                "id": "p1",
                "name": "p1",
                "workspaceData": {
                    "blocks": {
                        "def1": {"id": "def1", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p1"}, "is_output": false},
                        "p_set": {"id": "p_set", "type": "variables_set", "parent_id": "def1", "fields": {"variable": "g"}, "is_output": false},
                        "p_num": {"id": "p_num", "type": "math_number", "parent_id": "p_set", "fields": {"NUM": "2"}, "is_output": true}
                    },
                    "connections": {
                        "def1": {"p_set": statement("STACK")},
                        "p_set": {"p_num": input("value")}
                    }
                }
            }]);
            r
        };

        // 1. 过程被另一个脚本调用 -> 不下沉。
        let mut shared_proc = make_base();
        shared_proc["resources"] = json!({
            "sprites": [{
                "workspaceData": {
                    "blocks": {
                        "h2": {"id": "h2", "type": "on_keydown", "parent_id": "", "is_output": false},
                        "c2": {"id": "c2", "type": "procedures_2_callnoreturn", "parent_id": "h2", "fields": {"NAME": "p1"}, "is_output": false}
                    },
                    "connections": {"h2": {"c2": {"type": "next"}}}
                }
            }]
        });
        assert_eq!(sink::sink_globals(&mut shared_proc), 0);

        // 2. 直接递归过程 -> 不下沉。
        let mut direct_rec = make_base();
        direct_rec["procedures"][0]["workspaceData"]["blocks"]["rec"] = json!({
            "id": "rec", "type": "procedures_2_callnoreturn", "parent_id": "p_set", "fields": {"NAME": "p1"}, "is_output": false
        });
        direct_rec["procedures"][0]["workspaceData"]["connections"]["p_set"]["rec"] =
            json!({"type": "next"});
        assert_eq!(sink::sink_globals(&mut direct_rec), 0);

        // 3. 互递归过程 (p1 -> p2 -> p1) -> 不下沉。
        let mut mutual_rec = make_base();
        mutual_rec["procedures"][0]["workspaceData"]["blocks"]["c12"] = json!({
            "id": "c12", "type": "procedures_2_callnoreturn", "parent_id": "p_set", "fields": {"NAME": "p2"}, "is_output": false
        });
        mutual_rec["procedures"][0]["workspaceData"]["connections"]["p_set"]["c12"] =
            json!({"type": "next"});
        mutual_rec["procedures"].as_array_mut().unwrap().push(json!({
            "id": "p2",
            "name": "p2",
            "workspaceData": {
                "blocks": {
                    "def2": {"id": "def2", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p2"}, "is_output": false},
                    "c21": {"id": "c21", "type": "procedures_2_callnoreturn", "parent_id": "def2", "fields": {"NAME": "p1"}, "is_output": false}
                },
                "connections": {"def2": {"c21": statement("STACK")}}
            }
        }));
        assert_eq!(sink::sink_globals(&mut mutual_rec), 0);

        // 4. 在 tell 体内被调用的过程 -> 不下沉。
        let mut tell_proc = make_base();
        tell_proc["workspaceData"]["blocks"]["t"] = json!({"id": "t", "type": "tell", "parent_id": "call", "fields": {"sprite": "other"}, "is_output": false});
        tell_proc["workspaceData"]["blocks"]["ct"] = json!({"id": "ct", "type": "procedures_2_callnoreturn", "parent_id": "t", "fields": {"NAME": "p1"}, "is_output": false});
        tell_proc["workspaceData"]["connections"]["call"] = json!({"t": {"type": "next"}});
        tell_proc["workspaceData"]["connections"]["t"] = json!({"ct": statement("DO")});
        assert_eq!(sink::sink_globals(&mut tell_proc), 0);

        // 5. 独占过程 p1 写 g，同时 S 还调用了不碰 g 的共享过程 p_ext：
        //    g 仍可下沉，调用 p1 前不写回，调用 P(S) 以外的 p_ext 前仍写回。
        let mut with_ext = make_base();
        with_ext["workspaceData"]["blocks"]["call_ext"] = json!({
            "id": "call_ext", "type": "procedures_2_callnoreturn", "parent_id": "call", "fields": {"NAME": "p_ext"}, "is_output": false
        });
        with_ext["workspaceData"]["connections"]["call"] = json!({"call_ext": {"type": "next"}});
        with_ext["procedures"].as_array_mut().unwrap().push(json!({
            "id": "p_ext",
            "name": "p_ext",
            "workspaceData": {
                "blocks": {
                    "def_e": {"id": "def_e", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_ext"}, "is_output": false}
                },
                "connections": {}
            }
        }));
        with_ext["resources"] = json!({
            "sprites": [{
                "workspaceData": {
                    "blocks": {
                        "h2": {"id": "h2", "type": "on_keydown", "parent_id": "", "is_output": false},
                        "c2": {"id": "c2", "type": "procedures_2_callnoreturn", "parent_id": "h2", "fields": {"NAME": "p_ext"}, "is_output": false}
                    },
                    "connections": {"h2": {"c2": {"type": "next"}}}
                }
            }]
        });
        assert_eq!(sink::sink_globals(&mut with_ext), 1);
        let sg = Graph::lift(&with_ext["workspaceData"]).unwrap();
        let chain = collect_chain(&sg, sg.next("hat"));
        // load -> s1 -> call(p1, 不写回) -> flush(call_ext 前写回) -> call_ext
        assert_eq!(chain.len(), 5);
        assert_eq!(chain[1], "s1");
        assert_eq!(chain[2], "call");
        assert_eq!(sg.kind(&chain[3]), "variables_set");
        assert_eq!(sg.field(&chain[3], "variable"), "g");
        assert_eq!(chain[4], "call_ext");
    }

    #[test]
    fn flushes_only_dirty_variables_across_branches_loops_and_unmodified_skip() {
        // 1. 未写变量不写回：g = 1; h = 2; h = 4; wait(1); g = 3; wait(1);
        //    第一个 wait 前写回 g 和 h；第二个 wait 前只写回 g，未写过的 h 不写回；末尾无写回。
        let r = report(
            "on_running_group_activated",
            &["s1", "h1", "h2", "w1", "s3", "w2"],
            vec![
                var("s1", "hat", "variables_set", "g"),
                num("n1", "s1", "1"),
                var("h1", "s1", "variables_set", "h"),
                num("n2", "h1", "2"),
                var("h2", "h1", "variables_set", "h"),
                num("n4", "h2", "4"),
                block("w1", "h2", "wait", json!({}), false),
                num("wt1", "w1", "1"),
                var("s3", "w1", "variables_set", "g"),
                num("n3", "s3", "3"),
                block("w2", "s3", "wait", json!({}), false),
                num("wt2", "w2", "1"),
            ],
            edges(&[
                ("s1", "n1", input("value")),
                ("h1", "n2", input("value")),
                ("h2", "n4", input("value")),
                ("w1", "wt1", input("time")),
                ("s3", "n3", input("value")),
                ("w2", "wt2", input("time")),
            ]),
        );
        let optimized = optimize_report_for_kn(&r);
        assert_eq!(optimized["optimization"]["sunk"], 2);
        let g = Graph::lift(&optimized["workspaceData"]).unwrap();
        let chain = collect_chain(&g, g.next("hat"));
        // decl -> load(g) -> load(h) -> s1 -> h1 -> h2 -> flush(g) -> flush(h) -> w1 -> s3 -> flush(g) -> w2
        assert_eq!(chain.len(), 12);
        assert_eq!(g.kind(&chain[0]), "script_variables");
        assert_eq!(chain[3], "s1");
        assert_eq!(chain[5], "h2");
        assert_eq!(g.kind(&chain[6]), "variables_set");
        assert_eq!(g.field(&chain[6], "variable"), "g");
        assert_eq!(g.kind(&chain[7]), "variables_set");
        assert_eq!(g.field(&chain[7], "variable"), "h");
        assert_eq!(chain[8], "w1");
        assert_eq!(chain[9], "s3");
        assert_eq!(g.kind(&chain[10]), "variables_set");
        assert_eq!(g.field(&chain[10], "variable"), "g");
        assert_eq!(chain[11], "w2");

        // 2. 分支一边写 → 写回；另一边未写的变量不写回。
        let mut branch_r = report(
            "on_running_group_activated",
            &["g0", "h0", "h1", "w1", "ifb", "w2"],
            vec![
                var("g0", "hat", "variables_set", "g"),
                num("n0", "g0", "0"),
                var("h0", "g0", "variables_set", "h"),
                num("hn0", "h0", "0"),
                var("h1", "h0", "variables_set", "h"),
                num("hn1", "h1", "1"),
                block("w1", "h1", "wait", json!({}), false),
                num("wt1", "w1", "1"),
                block("ifb", "w1", "controls_if", json!({}), false),
                var("cond", "ifb", "variables_get", "c"),
                var("g1", "ifb", "variables_set", "g"),
                num("n1", "g1", "1"),
                block("w2", "ifb", "wait", json!({}), false),
                num("wt2", "w2", "1"),
            ],
            edges(&[
                ("g0", "n0", input("value")),
                ("h0", "hn0", input("value")),
                ("h1", "hn1", input("value")),
                ("w1", "wt1", input("time")),
                ("ifb", "cond", input("IF0")),
                ("ifb", "g1", statement("DO0")),
                ("g1", "n1", input("value")),
                ("w2", "wt2", input("time")),
            ]),
        );
        branch_r["initialValues"] = json!({"g": 0, "h": 0, "c": 1});
        let branch_opt = optimize_report_for_kn(&branch_r);
        assert_eq!(branch_opt["optimization"]["sunk"], 2);
        let bg = Graph::lift(&branch_opt["workspaceData"]).unwrap();
        let bchain = collect_chain(&bg, bg.next("hat"));
        // decl -> load(g) -> load(h) -> g0 -> h0 -> h1 -> flush(g) -> flush(h) -> w1 -> ifb -> flush(g) -> w2
        assert_eq!(bchain.len(), 12);
        assert_eq!(bchain[9], "ifb");
        assert_eq!(bg.kind(&bchain[10]), "variables_set");
        assert_eq!(bg.field(&bchain[10], "variable"), "g");
        assert_eq!(bchain[11], "w2");

        // 3. warp 循环不动点：warp { repeat(5) { h = 1; wait(1); g = 2; } }
        //    g 在 wait(1) 之后写，绕回下轮入口使 wait(1) 前写回 g 与 h；循环末尾只写回 g，不写回 h。
        let mut loop_r = report(
            "on_running_group_activated",
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                block("lp", "w", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("sh", "lp", "variables_set", "h"),
                num("nh", "sh", "1"),
                block("w1", "sh", "wait", json!({}), false),
                num("wt1", "w1", "1"),
                var("sg", "w1", "variables_set", "g"),
                num("ng", "sg", "2"),
            ],
            edges(&[
                ("w", "lp", statement("DO")),
                ("lp", "times", input("times")),
                ("lp", "sh", statement("DO")),
                ("sh", "nh", input("value")),
                ("sh", "w1", json!({"type": "next"})),
                ("w1", "wt1", input("time")),
                ("w1", "sg", json!({"type": "next"})),
                ("sg", "ng", input("value")),
            ]),
        );
        loop_r["initialValues"] = json!({"g": 0, "h": 0});
        let loop_opt = optimize_report_for_kn(&loop_r);
        assert_eq!(loop_opt["optimization"]["sunk"], 2);
        let lg = Graph::lift(&loop_opt["workspaceData"]).unwrap();
        let ltop = collect_chain(&lg, lg.next("hat"));
        assert_eq!(ltop.len(), 4);
        let w_do = collect_chain(&lg, lg.statement("w", "DO"));
        // lp -> flush(g)（h 在 wait(1) 前已写回，此处不写回）
        assert_eq!(w_do.len(), 2);
        assert_eq!(w_do[0], "lp");
        assert_eq!(lg.kind(&w_do[1]), "variables_set");
        assert_eq!(lg.field(&w_do[1], "variable"), "g");
        let lp_do = collect_chain(&lg, lg.statement("lp", "DO"));
        // sh -> flush(g) -> flush(h) -> w1 -> sg
        assert_eq!(lp_do.len(), 5);
        assert_eq!(lp_do[0], "sh");
        assert_eq!(lg.field(&lp_do[1], "variable"), "g");
        assert_eq!(lg.field(&lp_do[2], "variable"), "h");
        assert_eq!(lp_do[3], "w1");
        assert_eq!(lp_do[4], "sg");

        // 4. warp 循环内 break 跳过 wait(1) 时，循环后仍需写回 break 前写过的 g。
        let mut break_r = report(
            "on_running_group_activated",
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                block("lp", "w", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                block("ifb", "lp", "controls_if", json!({}), false),
                var("cond", "ifb", "variables_get", "c"),
                var("sg", "ifb", "variables_set", "g"),
                num("ng", "sg", "1"),
                block("brk", "sg", "break", json!({}), false),
                block("w1", "ifb", "wait", json!({}), false),
                num("wt1", "w1", "1"),
                var("sh", "w1", "variables_set", "h"),
                num("nh", "sh", "2"),
            ],
            edges(&[
                ("w", "lp", statement("DO")),
                ("lp", "times", input("times")),
                ("lp", "ifb", statement("DO")),
                ("ifb", "cond", input("IF0")),
                ("ifb", "sg", statement("DO0")),
                ("sg", "ng", input("value")),
                ("sg", "brk", json!({"type": "next"})),
                ("ifb", "w1", json!({"type": "next"})),
                ("w1", "wt1", input("time")),
                ("w1", "sh", json!({"type": "next"})),
                ("sh", "nh", input("value")),
            ]),
        );
        break_r["initialValues"] = json!({"g": 0, "h": 0, "c": 1});
        let break_opt = optimize_report_for_kn(&break_r);
        assert_eq!(break_opt["optimization"]["sunk"], 2);
        let brg = Graph::lift(&break_opt["workspaceData"]).unwrap();
        let br_w_do = collect_chain(&brg, brg.statement("w", "DO"));
        // 写回只许多不许少：循环后必须同时写回 g 和 h。
        // 循环前可能多出外提的读；只看循环之后的语句。
        let lp_at = br_w_do.iter().position(|id| id == "lp").expect("lp");
        let after: Vec<String> = br_w_do[lp_at + 1..]
            .iter()
            .map(|id| brg.field(id, "variable").to_string())
            .collect();
        assert!(after.iter().any(|v| v == "g"), "{after:?}");
        assert!(after.iter().any(|v| v == "h"), "{after:?}");
    }

    #[test]
    fn flushes_procedure_writes_precisely_across_calls_and_yields() {
        // 1. 过程写了 g → 调用后写回 g，未写 h → 不写回 h。
        let mut r1 = report(
            "on_running_group_activated",
            &["s1", "h1", "h2", "w1", "call", "w2"],
            vec![
                var("s1", "hat", "variables_set", "g"),
                num("n1", "s1", "1"),
                var("h1", "s1", "variables_set", "h"),
                num("n2", "h1", "2"),
                var("h2", "h1", "variables_set", "h"),
                num("n4", "h2", "4"),
                block("w1", "h2", "wait", json!({}), false),
                num("wt1", "w1", "1"),
                block(
                    "call",
                    "w1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_write_g"}),
                    false,
                ),
                block("w2", "call", "wait", json!({}), false),
                num("wt2", "w2", "1"),
            ],
            edges(&[
                ("s1", "n1", input("value")),
                ("h1", "n2", input("value")),
                ("h2", "n4", input("value")),
                ("w1", "wt1", input("time")),
                ("w2", "wt2", input("time")),
            ]),
        );
        r1["initialValues"] = json!({"g": 0, "h": 0});
        r1["procedures"] = json!([{
            "id": "p_write_g",
            "name": "p_write_g",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_write_g"}, "is_output": false},
                    "pg": {"id": "pg", "type": "variables_set", "parent_id": "def", "fields": {"variable": "g"}, "is_output": false},
                    "pn": {"id": "pn", "type": "math_number", "parent_id": "pg", "fields": {"NUM": "9"}, "is_output": true}
                },
                "connections": {
                    "def": {"pg": statement("STACK")},
                    "pg": {"pn": input("value")}
                }
            }
        }]);
        let opt1 = optimize_report_for_kn(&r1);
        assert_eq!(opt1["optimization"]["sunk"], 2);
        let g1 = Graph::lift(&opt1["workspaceData"]).unwrap();
        let chain1 = collect_chain(&g1, g1.next("hat"));
        // decl -> load(g) -> load(h) -> s1 -> h1 -> h2 -> flush(g) -> flush(h) -> w1 -> call -> flush(g) -> w2
        assert_eq!(chain1.len(), 12);
        assert_eq!(chain1[9], "call");
        assert_eq!(g1.kind(&chain1[10]), "variables_set");
        assert_eq!(g1.field(&chain1[10], "variable"), "g");
        assert_eq!(chain1[11], "w2");

        // 2. 过程内让出点写回过程写过及入参脏集合的变量；必定写回过程返回后调用点清空已写回集合，
        //    后续调用 p2 时不再重复写回 g、h，只写回 p2 之前写的 k。
        let mut r2 = report(
            "on_running_group_activated",
            &["s1", "s2", "s2b", "c1", "s3", "c2"],
            vec![
                var("s1", "hat", "variables_set", "g"),
                num("n1", "s1", "1"),
                var("s2", "s1", "variables_set", "h"),
                num("n2", "s2", "2"),
                var("s2b", "s2", "variables_set", "h"),
                num("n5", "s2b", "5"),
                block(
                    "c1",
                    "s2b",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p1"}),
                    false,
                ),
                var("s3", "c1", "variables_set", "k"),
                num("n3", "s3", "3"),
                block(
                    "c2",
                    "s3",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p2"}),
                    false,
                ),
            ],
            edges(&[
                ("s1", "n1", input("value")),
                ("s2", "n2", input("value")),
                ("s2b", "n5", input("value")),
                ("s3", "n3", input("value")),
            ]),
        );
        r2["initialValues"] = json!({"g": 0, "h": 0, "k": 0});
        r2["procedures"] = json!([
            {
                "id": "p1",
                "name": "p1",
                "workspaceData": {
                    "blocks": {
                        "def1": {"id": "def1", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p1"}, "is_output": false},
                        "p1_inc": {"id": "p1_inc", "type": "change_variables", "parent_id": "def1", "fields": {"variable": "g", "increase": "increase"}, "is_output": false},
                        "p1_one": {"id": "p1_one", "type": "math_number", "parent_id": "p1_inc", "fields": {"NUM": "1"}, "is_output": true},
                        "p1_wait": {"id": "p1_wait", "type": "wait", "parent_id": "p1_inc", "is_output": false},
                        "p1_wt": {"id": "p1_wt", "type": "math_number", "parent_id": "p1_wait", "fields": {"NUM": "1"}, "is_output": true}
                    },
                    "connections": {
                        "def1": {"p1_inc": statement("STACK")},
                        "p1_inc": {"p1_one": input("value"), "p1_wait": {"type": "next"}},
                        "p1_wait": {"p1_wt": input("time")}
                    }
                }
            },
            {
                "id": "p2",
                "name": "p2",
                "workspaceData": {
                    "blocks": {
                        "def2": {"id": "def2", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p2"}, "is_output": false},
                        "p2_inc": {"id": "p2_inc", "type": "change_variables", "parent_id": "def2", "fields": {"variable": "k", "increase": "increase"}, "is_output": false},
                        "p2_one": {"id": "p2_one", "type": "math_number", "parent_id": "p2_inc", "fields": {"NUM": "1"}, "is_output": true},
                        "p2_wait": {"id": "p2_wait", "type": "wait", "parent_id": "p2_inc", "is_output": false},
                        "p2_wt": {"id": "p2_wt", "type": "math_number", "parent_id": "p2_wait", "fields": {"NUM": "1"}, "is_output": true}
                    },
                    "connections": {
                        "def2": {"p2_inc": statement("STACK")},
                        "p2_inc": {"p2_one": input("value"), "p2_wait": {"type": "next"}},
                        "p2_wait": {"p2_wt": input("time")}
                    }
                }
            }
        ]);
        let opt2 = optimize_report_for_kn(&r2);
        assert_eq!(opt2["optimization"]["sunk"], 3);
        let sg = Graph::lift(&opt2["workspaceData"]).unwrap();
        let top = collect_chain(&sg, sg.next("hat"));
        // decl -> load(g) -> load(h) -> load(k) -> s1 -> s2 -> s2b -> c1 -> s3 -> c2（p2 已写回，末尾无多余写回）
        assert_eq!(top.len(), 10);
        assert_eq!(top[7], "c1");
        assert_eq!(top[8], "s3");
        assert_eq!(top[9], "c2");

        let p1g = Graph::lift(&opt2["procedures"][0]["workspaceData"]).unwrap();
        let p1_chain = collect_chain(&p1g, p1g.statement("def1", "STACK"));
        // p1_inc -> flush(g) -> flush(h) -> p1_wait（不写回 k）
        assert_eq!(p1_chain.len(), 4);
        assert_eq!(p1_chain[0], "p1_inc");
        assert_eq!(p1g.field(&p1_chain[1], "variable"), "g");
        assert_eq!(p1g.field(&p1_chain[2], "variable"), "h");
        assert_eq!(p1_chain[3], "p1_wait");

        let p2g = Graph::lift(&opt2["procedures"][1]["workspaceData"]).unwrap();
        let p2_chain = collect_chain(&p2g, p2g.statement("def2", "STACK"));
        // p2_inc -> flush(k) -> p2_wait（不再重复写回 g、h）
        assert_eq!(p2_chain.len(), 3);
        assert_eq!(p2_chain[0], "p2_inc");
        assert_eq!(p2g.field(&p2_chain[1], "variable"), "k");
        assert_eq!(p2_chain[2], "p2_wait");
    }

    #[test]
    fn sinks_verified_dunder_module_and_destructure_globals_but_keeps_unknown_excluded() {
        let two_writes = |name: &str| {
            let mut r = report(
                "on_running_group_activated",
                &["s1", "s2"],
                vec![
                    var("s1", "hat", "variables_set", name),
                    num("n1", "s1", "1"),
                    var("s2", "s1", "variables_set", name),
                    num("n2", "s2", "2"),
                ],
                edges(&[("s1", "n1", input("value")), ("s2", "n2", input("value"))]),
            );
            r["initialValues"] = json!({name: 0});
            r
        };

        for allowed in [
            "__pd_color",
            "__pf_x0",
            "__pc_0_y",
            "__arrDestructure1",
            "__discardTimer",
            "__flow_12_value",
            "__flow_12_case",
        ] {
            let opt = optimize_report_for_kn(&two_writes(allowed));
            assert_eq!(opt["optimization"]["sunk"], 1, "{allowed} should be sunk");
            assert_eq!(
                opt["optimization"]["scriptVariables"], 1,
                "{allowed} shadow should promote"
            );
        }

        for excluded in [
            "__lib_state",
            "__nekoc_pack_buf",
            "__nekocFrame",
            "__eventFrame_1",
        ] {
            let mut r = two_writes(excluded);
            assert_eq!(
                sink::sink_globals(&mut r),
                0,
                "{excluded} must stay excluded"
            );
        }
    }
}

mod hoist {
    use super::{block, input, num, statement};
    use nekoc::mir::{Graph, hoist, storage};
    use nekoc::optimizer::optimize_report_for_kn;
    use serde_json::{Value, json};

    fn var(id: &str, parent: &str, kind: &str, name: &str) -> (String, Value) {
        block(
            id,
            parent,
            kind,
            json!({"variable": name}),
            kind == "variables_get",
        )
    }

    fn list_ref(id: &str, parent: &str, name: &str) -> (String, Value) {
        (
            id.into(),
            json!({"id": id, "type": "pure_list_get", "parent_id": parent, "fields": {"list": name}, "is_output": true, "is_shadow": true}),
        )
    }

    fn edges(pairs: &[(&str, &str, Value)]) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        for (parent, child, edge) in pairs {
            map.entry(parent.to_string()).or_insert_with(|| json!({}))[*child] = edge.clone();
        }
        map
    }

    fn report(
        hat_kind: &str,
        chain: &[&str],
        blocks: Vec<(String, Value)>,
        mut edges: serde_json::Map<String, Value>,
    ) -> Value {
        let mut all: serde_json::Map<String, Value> =
            [block("hat", "", hat_kind, json!({}), false)]
                .into_iter()
                .collect();
        all.extend(blocks);
        let mut previous = "hat".to_owned();
        for id in chain {
            edges.entry(previous.clone()).or_insert_with(|| json!({}))[*id] =
                json!({"type": "next"});
            previous = (*id).to_owned();
        }
        json!({
            "workspaceData": {"blocks": all, "connections": edges},
            "initialValues": {"g": 3, "xs": [1, 2, 3], "ys": [4, 5]},
            "procedures": [],
        })
    }

    fn collect_chain(graph: &Graph, first: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = first.map(str::to_owned);
        while let Some(id) = cur {
            out.push(id.clone());
            cur = graph.next(&id).map(str::to_owned);
        }
        out
    }

    #[test]
    fn hoists_readonly_global_in_warp_loop_and_multi_read_warp() {
        // 1. warp 嵌套循环内读只读全局 g，经完整 KN 优化后只触发 hoisted + scriptVariables。
        let r = report(
            "on_running_group_activated",
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                block("lp", "w", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                block(
                    "inc",
                    "lp",
                    "change_variables",
                    json!({"variable": "__total", "increase": "increase"}),
                    false,
                ),
                var("get_g", "inc", "variables_get", "g"),
            ],
            edges(&[
                ("w", "lp", statement("DO")),
                ("lp", "times", input("times")),
                ("lp", "inc", statement("DO")),
                ("inc", "get_g", input("value")),
            ]),
        );

        let optimized = optimize_report_for_kn(&r);
        assert_eq!(optimized["optimization"]["sunk"], 0);
        assert_eq!(optimized["optimization"]["hoisted"], 1);
        assert_eq!(optimized["optimization"]["scriptVariables"], 1);

        let g = Graph::lift(&optimized["workspaceData"]).unwrap();
        let top = collect_chain(&g, g.next("hat"));
        assert_eq!(top.len(), 2);
        assert_eq!(g.kind(&top[0]), "script_variables");
        assert_eq!(
            g.field(g.input(&top[0], "PARAMS0").unwrap(), "TEXT"),
            "__nekoc_ts_hoist_0"
        );
        assert_eq!(top[1], "w");

        let w_do = collect_chain(&g, g.statement("w", "DO"));
        assert_eq!(w_do.len(), 2);
        assert_eq!(g.kind(&w_do[0]), "variables_set");
        assert_eq!(
            g.field(&w_do[0], "variable"),
            storage::descriptor("__nekoc_ts_hoist_0")
        );
        let load_rhs = g.input(&w_do[0], "value").unwrap();
        assert_eq!(g.kind(load_rhs), "variables_get");
        assert_eq!(g.field(load_rhs, "variable"), "g");
        assert_eq!(w_do[1], "lp");

        assert_eq!(collect_chain(&g, g.statement("lp", "DO")), vec!["inc"]);
        assert_eq!(g.kind("get_g"), "script_variables_value");
        assert_eq!(g.field("get_g", "TEXT"), "__nekoc_ts_hoist_0");

        // 2. warp 内无循环但静态读 >= 2 次时也会外提。
        let mut two_reads = report(
            "on_running_group_activated",
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                var("s1", "w", "variables_set", "__a"),
                var("g1", "s1", "variables_get", "g"),
                var("s2", "s1", "variables_set", "__b"),
                var("g2", "s2", "variables_get", "g"),
            ],
            edges(&[
                ("w", "s1", statement("DO")),
                ("s1", "g1", input("value")),
                ("s1", "s2", json!({"type": "next"})),
                ("s2", "g2", input("value")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut two_reads), 1);
        let g2 = Graph::lift(&two_reads["workspaceData"]).unwrap();
        let w_do2 = collect_chain(&g2, g2.statement("w", "DO"));
        assert_eq!(w_do2.len(), 3);
        assert_eq!(g2.kind(&w_do2[0]), "variables_set");
        assert_eq!(g2.field(&w_do2[0], "variable"), "__nekoc_ts_hoist_0");
        assert_eq!(
            g2.field(g2.input(&w_do2[0], "value").unwrap(), "variable"),
            "g"
        );
        assert_eq!(w_do2[1], "s1");
        assert_eq!(w_do2[2], "s2");
        assert_eq!(g2.field("g1", "variable"), "__nekoc_ts_hoist_0");
        assert_eq!(g2.field("g2", "variable"), "__nekoc_ts_hoist_0");
    }

    #[test]
    fn hoists_list_length_in_warp_loop_including_loop_condition_and_other_list_writes() {
        // warp 内：先在循环外读一次 list_length(xs)，随后在 repeat_forever_until 条件里再读 list_length(xs)，
        // 循环体里修改另一列表 ys 并把 xs 复制到 ys（只读 xs，不改 xs）；warp 外也允许写 xs。
        let r = report(
            "on_running_group_activated",
            &["init_push", "w", "post_push"],
            vec![
                block("init_push", "hat", "list_append", json!({}), false),
                list_ref("il", "init_push", "xs"),
                num("iv", "init_push", "9"),
                block("w", "init_push", "warp", json!({}), false),
                var("pre", "w", "variables_set", "__a"),
                block("len1", "pre", "list_length", json!({}), true),
                list_ref("l1", "len1", "xs"),
                block("lp", "pre", "repeat_forever_until", json!({}), false),
                block("cmp", "lp", "logic_compare", json!({"OP": "GTE"}), true),
                var("gi", "cmp", "variables_get", "__i"),
                block("len2", "cmp", "list_length", json!({}), true),
                list_ref("l2", "len2", "xs"),
                block("app_y", "lp", "list_append", json!({}), false),
                list_ref("ly", "app_y", "ys"),
                num("vy", "app_y", "1"),
                block("cpy", "app_y", "list_copy", json!({}), false),
                list_ref("c_src", "cpy", "xs"),
                list_ref("c_dst", "cpy", "ys"),
                block(
                    "inc",
                    "cpy",
                    "change_variables",
                    json!({"variable": "__i", "increase": "increase"}),
                    false,
                ),
                num("one", "inc", "1"),
                block("post_push", "w", "list_append", json!({}), false),
                list_ref("pl", "post_push", "xs"),
                num("pv", "post_push", "8"),
            ],
            edges(&[
                ("init_push", "il", input("list")),
                ("init_push", "iv", input("list_item_value")),
                ("w", "pre", statement("DO")),
                ("pre", "len1", input("value")),
                ("len1", "l1", input("list")),
                ("pre", "lp", json!({"type": "next"})),
                ("lp", "cmp", input("condition")),
                ("cmp", "gi", input("A")),
                ("cmp", "len2", input("B")),
                ("len2", "l2", input("list")),
                ("lp", "app_y", statement("DO")),
                ("app_y", "ly", input("list")),
                ("app_y", "vy", input("list_item_value")),
                ("app_y", "cpy", json!({"type": "next"})),
                ("cpy", "c_src", input("list")),
                ("cpy", "c_dst", input("target_list")),
                ("cpy", "inc", json!({"type": "next"})),
                ("inc", "one", input("value")),
                ("post_push", "pl", input("list")),
                ("post_push", "pv", input("list_item_value")),
            ]),
        );

        let optimized = optimize_report_for_kn(&r);
        assert_eq!(optimized["optimization"]["sunk"], 0);
        assert_eq!(optimized["optimization"]["hoisted"], 1);
        assert_eq!(optimized["optimization"]["scriptVariables"], 1);

        let g = Graph::lift(&optimized["workspaceData"]).unwrap();
        let top = collect_chain(&g, g.next("hat"));
        assert_eq!(top.len(), 4);
        assert_eq!(g.kind(&top[0]), "script_variables");
        assert_eq!(top[1], "init_push");
        assert_eq!(top[2], "w");
        assert_eq!(top[3], "post_push");

        let w_do = collect_chain(&g, g.statement("w", "DO"));
        assert_eq!(w_do.len(), 3);
        assert_eq!(g.kind(&w_do[0]), "variables_set");
        assert_eq!(
            g.field(&w_do[0], "variable"),
            storage::descriptor("__nekoc_ts_hoist_0")
        );
        let rhs = g.input(&w_do[0], "value").unwrap();
        assert_eq!(g.kind(rhs), "list_length");
        let rhs_list = g.input(rhs, "list").unwrap();
        assert_eq!(g.kind(rhs_list), "pure_list_get");
        assert_eq!(g.field(rhs_list, "list"), "xs");
        assert_eq!(w_do[1], "pre");
        assert_eq!(w_do[2], "lp");

        assert_eq!(g.kind("len1"), "script_variables_value");
        assert_eq!(g.field("len1", "TEXT"), "__nekoc_ts_hoist_0");
        assert_eq!(g.kind("len2"), "script_variables_value");
        assert_eq!(g.field("len2", "TEXT"), "__nekoc_ts_hoist_0");
        assert!(g.block("l1").is_none() && g.block("l2").is_none());
    }

    #[test]
    fn hoists_loop_invariant_reads_across_nested_loops_and_readonly_peers() {
        // 1. 非 warp 嵌套循环：g 和 xs 在同一脚本循环外有写，且被另一脚本和过程只读；
        //    内层循环调用只读过程 p_read，最终应外提到最外层循环 outer 之前。
        let mut r = report(
            "on_running_group_activated",
            &["set_g", "init_push", "outer", "set_g_after"],
            vec![
                var("set_g", "hat", "variables_set", "g"),
                num("g0", "set_g", "10"),
                block("init_push", "set_g", "list_append", json!({}), false),
                list_ref("il", "init_push", "xs"),
                num("iv", "init_push", "9"),
                block("outer", "init_push", "repeat_n_times", json!({}), false),
                num("t_out", "outer", "3"),
                block("inner", "outer", "repeat_n_times", json!({}), false),
                num("t_in", "inner", "4"),
                block(
                    "inc",
                    "inner",
                    "change_variables",
                    json!({"variable": "__total", "increase": "increase"}),
                    false,
                ),
                block(
                    "sum",
                    "inc",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                var("get_g", "sum", "variables_get", "g"),
                block("len_xs", "sum", "list_length", json!({}), true),
                list_ref("lr", "len_xs", "xs"),
                block(
                    "call_ro",
                    "inc",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_read"}),
                    false,
                ),
                var("set_g_after", "outer", "variables_set", "g"),
                num("g1", "set_g_after", "20"),
            ],
            edges(&[
                ("set_g", "g0", input("value")),
                ("init_push", "il", input("list")),
                ("init_push", "iv", input("list_item_value")),
                ("outer", "t_out", input("times")),
                ("outer", "inner", statement("DO")),
                ("inner", "t_in", input("times")),
                ("inner", "inc", statement("DO")),
                ("inc", "sum", input("value")),
                ("sum", "get_g", input("A")),
                ("sum", "len_xs", input("B")),
                ("len_xs", "lr", input("list")),
                ("inc", "call_ro", json!({"type": "next"})),
            ]),
        );
        r["procedures"] = json!([{
            "id": "p_read",
            "name": "p_read",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_read"}, "is_output": false},
                    "ps": {"id": "ps", "type": "variables_set", "parent_id": "def", "fields": {"variable": "__out"}, "is_output": false},
                    "padd": {"id": "padd", "type": "math_arithmetic", "parent_id": "ps", "fields": {"type": "add"}, "is_output": true},
                    "pg": {"id": "pg", "type": "variables_get", "parent_id": "padd", "fields": {"variable": "g"}, "is_output": true},
                    "plen": {"id": "plen", "type": "list_length", "parent_id": "padd", "is_output": true},
                    "plr": {"id": "plr", "type": "pure_list_get", "parent_id": "plen", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true}
                },
                "connections": {
                    "def": {"ps": statement("STACK")},
                    "ps": {"padd": input("value")},
                    "padd": {"pg": input("A"), "plen": input("B")},
                    "plen": {"plr": input("list")}
                }
            }
        }]);
        r["resources"] = json!({
            "sprites": [{
                "workspaceData": {
                    "blocks": {
                        "h2": {"id": "h2", "type": "on_keydown", "parent_id": "", "is_output": false},
                        "s2": {"id": "s2", "type": "variables_set", "parent_id": "h2", "fields": {"variable": "__obs"}, "is_output": false},
                        "add2": {"id": "add2", "type": "math_arithmetic", "parent_id": "s2", "fields": {"type": "add"}, "is_output": true},
                        "g2": {"id": "g2", "type": "variables_get", "parent_id": "add2", "fields": {"variable": "g"}, "is_output": true},
                        "len2": {"id": "len2", "type": "list_length", "parent_id": "add2", "is_output": true},
                        "lr2": {"id": "lr2", "type": "pure_list_get", "parent_id": "len2", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true}
                    },
                    "connections": {
                        "h2": {"s2": {"type": "next"}},
                        "s2": {"add2": input("value")},
                        "add2": {"g2": input("A"), "len2": input("B")},
                        "len2": {"lr2": input("list")}
                    }
                }
            }]
        });

        let optimized = optimize_report_for_kn(&r);
        assert_eq!(optimized["optimization"]["sunk"], 0);
        // 复合纯表达式 g + list_length(xs) 整棵外提到循环前，只产生 1 个脚本变量。
        assert_eq!(optimized["optimization"]["hoisted"], 1);
        assert_eq!(optimized["optimization"]["scriptVariables"], 1);

        let g = Graph::lift(&optimized["workspaceData"]).unwrap();
        let top = collect_chain(&g, g.next("hat"));
        assert_eq!(top.len(), 6);
        assert_eq!(g.kind(&top[0]), "script_variables");
        assert_eq!(
            g.field(g.input(&top[0], "PARAMS0").unwrap(), "TEXT"),
            "__nekoc_ts_hoist_0"
        );
        assert_eq!(top[1], "set_g");
        assert_eq!(top[2], "init_push");
        assert_eq!(g.kind(&top[3]), "variables_set");
        assert_eq!(
            g.field(&top[3], "variable"),
            storage::descriptor("__nekoc_ts_hoist_0")
        );
        let hoist_rhs = g.input(&top[3], "value").unwrap();
        assert_eq!(g.kind(hoist_rhs), "math_arithmetic");
        assert_eq!(g.field(hoist_rhs, "type"), "add");
        let hoist_a = g.input(hoist_rhs, "A").unwrap();
        assert_eq!(g.kind(hoist_a), "variables_get");
        assert_eq!(g.field(hoist_a, "variable"), "g");
        let hoist_b = g.input(hoist_rhs, "B").unwrap();
        assert_eq!(g.kind(hoist_b), "list_length");
        assert_eq!(g.field(g.input(hoist_b, "list").unwrap(), "list"), "xs");
        assert_eq!(top[4], "outer");
        assert_eq!(top[5], "set_g_after");

        assert_eq!(collect_chain(&g, g.statement("outer", "DO")), vec!["inner"]);
        assert_eq!(
            collect_chain(&g, g.statement("inner", "DO")),
            vec!["inc", "call_ro"]
        );
        assert_eq!(g.kind("sum"), "script_variables_value");
        assert_eq!(g.field("sum", "TEXT"), "__nekoc_ts_hoist_0");
        assert!(g.block("get_g").is_none());
        assert!(g.block("len_xs").is_none());
        assert!(g.block("lr").is_none());

        // 2. 外层循环写 g 而内层循环不写时，外提到内层循环之前（外层循环体内）。
        let mut outer_writes = report(
            "on_running_group_activated",
            &["outer"],
            vec![
                block("outer", "hat", "repeat_n_times", json!({}), false),
                num("t0", "outer", "3"),
                block("inner", "outer", "repeat_n_times", json!({}), false),
                num("t1", "inner", "4"),
                block(
                    "inc",
                    "inner",
                    "change_variables",
                    json!({"variable": "__total", "increase": "increase"}),
                    false,
                ),
                var("get_g", "inc", "variables_get", "g"),
                var("set_g", "inner", "variables_set", "g"),
                num("n5", "set_g", "5"),
            ],
            edges(&[
                ("outer", "t0", input("times")),
                ("outer", "inner", statement("DO")),
                ("inner", "t1", input("times")),
                ("inner", "inc", statement("DO")),
                ("inc", "get_g", input("value")),
                ("inner", "set_g", json!({"type": "next"})),
                ("set_g", "n5", input("value")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut outer_writes), 1);
        let go = Graph::lift(&outer_writes["workspaceData"]).unwrap();
        let outer_do = collect_chain(&go, go.statement("outer", "DO"));
        assert_eq!(outer_do.len(), 3);
        assert_eq!(go.kind(&outer_do[0]), "variables_set");
        assert_eq!(go.field(&outer_do[0], "variable"), "__nekoc_ts_hoist_0");
        assert_eq!(
            go.field(go.input(&outer_do[0], "value").unwrap(), "variable"),
            "g"
        );
        assert_eq!(outer_do[1], "inner");
        assert_eq!(outer_do[2], "set_g");
        assert_eq!(go.field("get_g", "variable"), "__nekoc_ts_hoist_0");

        // 3. 确认前端生成的普通全局（如 __flow_1）在循环内只读时可外提。
        let mut frontend_global = report(
            "on_running_group_activated",
            &["lp"],
            vec![
                block("lp", "hat", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                block(
                    "inc",
                    "lp",
                    "change_variables",
                    json!({"variable": "__total", "increase": "increase"}),
                    false,
                ),
                var("get_flow", "inc", "variables_get", "__flow_1"),
            ],
            edges(&[
                ("lp", "times", input("times")),
                ("lp", "inc", statement("DO")),
                ("inc", "get_flow", input("value")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut frontend_global), 1);
        let gf = Graph::lift(&frontend_global["workspaceData"]).unwrap();
        assert_eq!(gf.field("get_flow", "variable"), "__nekoc_ts_hoist_0");
    }

    #[test]
    fn skips_all_safety_and_profitability_counterexamples() {
        let ro_loop = |hat_kind: &str, name: &str| {
            report(
                hat_kind,
                &["lp"],
                vec![
                    block("lp", "hat", "repeat_n_times", json!({}), false),
                    num("times", "lp", "5"),
                    var("s1", "lp", "variables_set", "__total"),
                    var("g1", "s1", "variables_get", name),
                ],
                edges(&[
                    ("lp", "times", input("times")),
                    ("lp", "s1", statement("DO")),
                    ("s1", "g1", input("value")),
                ]),
            )
        };

        let len_loop = |hat_kind: &str, list_name: &str| {
            report(
                hat_kind,
                &["lp"],
                vec![
                    block("lp", "hat", "repeat_n_times", json!({}), false),
                    num("times", "lp", "5"),
                    var("s1", "lp", "variables_set", "__total"),
                    block("len", "s1", "list_length", json!({}), true),
                    list_ref("lr", "len", list_name),
                ],
                edges(&[
                    ("lp", "times", input("times")),
                    ("lp", "s1", statement("DO")),
                    ("s1", "len", input("value")),
                    ("len", "lr", input("list")),
                ]),
            )
        };

        // 1. 循环内写该变量不外提（包括 variables_set、change_variables 与条件内写）。
        let mut written_in_loop = ro_loop("on_running_group_activated", "g");
        written_in_loop["workspaceData"]["blocks"]["wg"] = json!({
            "id": "wg", "type": "variables_set", "parent_id": "s1", "fields": {"variable": "g"}, "is_output": false
        });
        written_in_loop["workspaceData"]["blocks"]["wn"] = json!({
            "id": "wn", "type": "math_number", "parent_id": "wg", "fields": {"NUM": "1"}, "is_output": true
        });
        written_in_loop["workspaceData"]["connections"]["s1"]["wg"] = json!({"type": "next"});
        written_in_loop["workspaceData"]["connections"]["wg"] = json!({"wn": input("value")});
        assert_eq!(hoist::hoist_warp_reads(&mut written_in_loop), 0);

        // 2. 其他脚本写该变量不外提。
        let mut written_other_script = ro_loop("on_running_group_activated", "g");
        written_other_script["workspaceData"]["blocks"]["h2"] =
            json!({"id": "h2", "type": "on_keydown", "parent_id": "", "is_output": false});
        written_other_script["workspaceData"]["blocks"]["ws"] = json!({
            "id": "ws", "type": "variables_set", "parent_id": "h2", "fields": {"variable": "g"}, "is_output": false
        });
        written_other_script["workspaceData"]["blocks"]["wn"] = json!({
            "id": "wn", "type": "math_number", "parent_id": "ws", "fields": {"NUM": "2"}, "is_output": true
        });
        written_other_script["workspaceData"]["connections"]["h2"] =
            json!({"ws": {"type": "next"}});
        written_other_script["workspaceData"]["connections"]["ws"] = json!({"wn": input("value")});
        assert_eq!(hoist::hoist_warp_reads(&mut written_other_script), 0);

        // 3. 仅在 repeat_n_times.times 求值 1 次时不外提；list_length 不在每轮执行路径也不外提。
        let mut single_in_times = report(
            "on_running_group_activated",
            &["lp"],
            vec![
                block("lp", "hat", "repeat_n_times", json!({}), false),
                var("g1", "lp", "variables_get", "g"),
                var("noop", "lp", "variables_set", "__a"),
                num("n1", "noop", "1"),
            ],
            edges(&[
                ("lp", "g1", input("times")),
                ("lp", "noop", statement("DO")),
                ("noop", "n1", input("value")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut single_in_times), 0);

        let mut len_non_loop = report(
            "on_running_group_activated",
            &["w"],
            vec![
                block("w", "hat", "warp", json!({}), false),
                var("s1", "w", "variables_set", "__a"),
                block("len1", "s1", "list_length", json!({}), true),
                list_ref("l1", "len1", "xs"),
                block("lp", "s1", "repeat_n_times", json!({}), false),
                block("len2", "lp", "list_length", json!({}), true),
                list_ref("l2", "len2", "xs"),
                var("s2", "lp", "variables_set", "__b"),
                num("n2", "s2", "1"),
            ],
            edges(&[
                ("w", "s1", statement("DO")),
                ("s1", "len1", input("value")),
                ("len1", "l1", input("list")),
                ("s1", "lp", json!({"type": "next"})),
                ("lp", "len2", input("times")),
                ("lp", "s2", statement("DO")),
                ("len2", "l2", input("list")),
                ("s2", "n2", input("value")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut len_non_loop), 0);

        // 4. __ 库变量与 LOCAL_PREFIXES 不外提。
        assert_eq!(
            hoist::hoist_warp_reads(&mut ro_loop("on_running_group_activated", "__lib")),
            0
        );
        assert_eq!(
            hoist::hoist_warp_reads(&mut ro_loop("on_running_group_activated", "__nekoc_ts_1_x")),
            0
        );
        assert_eq!(
            hoist::hoist_warp_reads(&mut len_loop(
                "on_running_group_activated",
                "__nekoc_object_heap"
            )),
            0
        );

        // 5. 过程定义写变量/写列表（含循环内调用写它的过程）不外提。
        let mut proc_writes_var = ro_loop("on_running_group_activated", "g");
        proc_writes_var["workspaceData"]["blocks"]["call"] = json!({
            "id": "call", "type": "procedures_2_callnoreturn", "parent_id": "s1", "fields": {"NAME": "p_write"}, "is_output": false
        });
        proc_writes_var["workspaceData"]["connections"]["s1"]["call"] = json!({"type": "next"});
        proc_writes_var["procedures"] = json!([{
            "id": "p_write",
            "name": "p_write",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_write"}, "is_output": false},
                    "ps": {"id": "ps", "type": "variables_set", "parent_id": "def", "fields": {"variable": "g"}, "is_output": false},
                    "pn": {"id": "pn", "type": "math_number", "parent_id": "ps", "fields": {"NUM": "9"}, "is_output": true}
                },
                "connections": {"def": {"ps": statement("STACK")}, "ps": {"pn": input("value")}}
            }
        }]);
        assert_eq!(hoist::hoist_warp_reads(&mut proc_writes_var), 0);

        let mut proc_writes_list = len_loop("on_running_group_activated", "xs");
        proc_writes_list["workspaceData"]["blocks"]["call"] = json!({
            "id": "call", "type": "procedures_2_callnoreturn", "parent_id": "s1", "fields": {"NAME": "p_list"}, "is_output": false
        });
        proc_writes_list["workspaceData"]["connections"]["s1"]["call"] = json!({"type": "next"});
        proc_writes_list["procedures"] = json!([{
            "id": "p_list",
            "name": "p_list",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_list"}, "is_output": false},
                    "papp": {"id": "papp", "type": "list_append", "parent_id": "def", "is_output": false},
                    "plr": {"id": "plr", "type": "pure_list_get", "parent_id": "papp", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true},
                    "pn": {"id": "pn", "type": "math_number", "parent_id": "papp", "fields": {"NUM": "1"}, "is_output": true}
                },
                "connections": {"def": {"papp": statement("STACK")}, "papp": {"plr": input("list"), "pn": input("list_item_value")}}
            }
        }]);
        assert_eq!(hoist::hoist_warp_reads(&mut proc_writes_list), 0);

        // 6. 其他脚本 / 角色写列表不外提。
        let mut other_sprite_list = len_loop("on_running_group_activated", "xs");
        other_sprite_list["resources"] = json!({
            "sprites": [{
                "workspaceData": {
                    "blocks": {
                        "h2": {"id": "h2", "type": "on_running_group_activated", "parent_id": "", "is_output": false},
                        "app": {"id": "app", "type": "list_append", "parent_id": "h2", "is_output": false},
                        "lr2": {"id": "lr2", "type": "pure_list_get", "parent_id": "app", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true},
                        "n2": {"id": "n2", "type": "math_number", "parent_id": "app", "fields": {"NUM": "1"}, "is_output": true}
                    },
                    "connections": {"h2": {"app": {"type": "next"}}, "app": {"lr2": input("list"), "n2": input("list_item_value")}}
                }
            }]
        });
        assert_eq!(hoist::hoist_warp_reads(&mut other_sprite_list), 0);

        // 7. 显示积木 show_hide_variables / show_hide_list 不外提。
        let mut with_show_var = ro_loop("on_running_group_activated", "g");
        with_show_var["workspaceData"]["blocks"]["show"] = json!({
            "id": "show", "type": "show_hide_variables", "parent_id": "lp", "fields": {"variable": "g", "show_hide": "show"}, "is_output": false
        });
        with_show_var["workspaceData"]["connections"]["lp"]["show"] = json!({"type": "next"});
        assert_eq!(hoist::hoist_warp_reads(&mut with_show_var), 0);

        let mut with_show_list = len_loop("on_running_group_activated", "xs");
        with_show_list["workspaceData"]["blocks"]["show"] = json!({
            "id": "show", "type": "show_hide_list", "parent_id": "lp", "fields": {"list": "xs", "show_hide": "show"}, "is_output": false
        });
        with_show_list["workspaceData"]["connections"]["lp"]["show"] = json!({"type": "next"});
        assert_eq!(hoist::hoist_warp_reads(&mut with_show_list), 0);

        // 8. 并发启动帽子不外提。
        for hat in [
            "on_keydown",
            "self_listen",
            "when",
            "sprite_on_tap",
            "start_as_clone",
        ] {
            assert_eq!(hoist::hoist_warp_reads(&mut ro_loop(hat, "g")), 0);
            assert_eq!(hoist::hoist_warp_reads(&mut len_loop(hat, "xs")), 0);
        }

        // 9. 含 mirror 克隆的工程里，角色自己的脚本不外提（变量与列表均跳过）。
        let mut cloned_sprite = json!({
            "workspaceData": {
                "blocks": {
                    "h0": {"id": "h0", "type": "on_running_group_activated", "parent_id": "", "is_output": false},
                    "m": {"id": "m", "type": "mirror", "parent_id": "h0", "fields": {"sprite": "s"}, "is_output": false}
                },
                "connections": {"h0": {"m": {"type": "next"}}}
            },
            "resources": {
                "sprites": [{
                    "workspaceData": len_loop("on_running_group_activated", "xs")["workspaceData"].clone()
                }]
            },
            "initialValues": {"xs": [1, 2]},
            "procedures": []
        });
        assert_eq!(hoist::hoist_warp_reads(&mut cloned_sprite), 0);

        // 10. tell 体内的引用不外提。
        let mut in_tell = len_loop("on_running_group_activated", "xs");
        in_tell["workspaceData"]["blocks"]["t"] = json!({"id": "t", "type": "tell", "parent_id": "lp", "fields": {"sprite": "other"}, "is_output": false});
        in_tell["workspaceData"]["blocks"]["tl"] =
            json!({"id": "tl", "type": "list_append", "parent_id": "t", "is_output": false});
        in_tell["workspaceData"]["blocks"]["tlr"] = json!({"id": "tlr", "type": "pure_list_get", "parent_id": "tl", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true});
        in_tell["workspaceData"]["blocks"]["tv"] = json!({"id": "tv", "type": "math_number", "parent_id": "tl", "fields": {"NUM": "1"}, "is_output": true});
        in_tell["workspaceData"]["connections"]["lp"]["t"] = json!({"type": "next"});
        in_tell["workspaceData"]["connections"]["t"] = json!({"tl": statement("DO")});
        in_tell["workspaceData"]["connections"]["tl"] =
            json!({"tlr": input("list"), "tv": input("list_item_value")});
        assert_eq!(hoist::hoist_warp_reads(&mut in_tell), 0);

        // 11. list_get 逃逸到变量赋值（别名）不外提。
        let mut escaped_list = len_loop("on_running_group_activated", "xs");
        escaped_list["workspaceData"]["blocks"]["alias"] = json!({
            "id": "alias", "type": "variables_set", "parent_id": "lp", "fields": {"variable": "__alias"}, "is_output": false
        });
        escaped_list["workspaceData"]["blocks"]["lg"] = json!({
            "id": "lg", "type": "list_get", "parent_id": "alias", "fields": {"list": "xs"}, "is_output": true
        });
        escaped_list["workspaceData"]["connections"]["lp"]["alias"] = json!({"type": "next"});
        escaped_list["workspaceData"]["connections"]["alias"] = json!({"lg": input("value")});
        assert_eq!(hoist::hoist_warp_reads(&mut escaped_list), 0);

        // 12. 循环内修改同一列表（append/insert/delete/replace/copy target/动态写）不外提。
        for write_kind in [
            "list_append",
            "list_insert_value",
            "replace_list_item",
            "delete_list_item",
            "list_copy",
        ] {
            let mut mut_in_loop = len_loop("on_running_group_activated", "xs");
            mut_in_loop["workspaceData"]["blocks"]["wr"] = json!({
                "id": "wr", "type": write_kind, "parent_id": "lp", "fields": {"item": "all"}, "is_output": false
            });
            mut_in_loop["workspaceData"]["blocks"]["wlr"] = json!({
                "id": "wlr", "type": "pure_list_get", "parent_id": "wr", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true
            });
            let slot = if write_kind == "list_copy" {
                "target_list"
            } else {
                "list"
            };
            mut_in_loop["workspaceData"]["connections"]["s1"]["wr"] = json!({"type": "next"});
            mut_in_loop["workspaceData"]["connections"]["wr"] = json!({"wlr": input(slot)});
            if write_kind == "list_copy" {
                mut_in_loop["workspaceData"]["blocks"]["wsrc"] = json!({
                    "id": "wsrc", "type": "pure_list_get", "parent_id": "wr", "fields": {"list": "ys"}, "is_output": true, "is_shadow": true
                });
                mut_in_loop["workspaceData"]["connections"]["wr"]["wsrc"] = input("list");
            }
            assert_eq!(
                hoist::hoist_warp_reads(&mut mut_in_loop),
                0,
                "{write_kind} inside loop must block hoisting"
            );
        }

        // 动态目标列表写（list_append 的 list 输入是 variables_get）阻止本循环外提。
        let mut dyn_write = len_loop("on_running_group_activated", "xs");
        dyn_write["workspaceData"]["blocks"]["wr"] =
            json!({"id": "wr", "type": "list_append", "parent_id": "lp", "is_output": false});
        dyn_write["workspaceData"]["blocks"]["wvar"] = json!({
            "id": "wvar", "type": "variables_get", "parent_id": "wr", "fields": {"variable": "__dyn"}, "is_output": true
        });
        dyn_write["workspaceData"]["blocks"]["wv"] = json!({"id": "wv", "type": "math_number", "parent_id": "wr", "fields": {"NUM": "1"}, "is_output": true});
        dyn_write["workspaceData"]["connections"]["s1"]["wr"] = json!({"type": "next"});
        dyn_write["workspaceData"]["connections"]["wr"] =
            json!({"wvar": input("list"), "wv": input("list_item_value")});
        assert_eq!(hoist::hoist_warp_reads(&mut dyn_write), 0);

        // 13. 循环内出现未知过程调用或未知积木时跳过整块循环。
        for (unsafe_id, unsafe_block, edge_parent, edge_slot) in [
            (
                "call_stmt",
                json!({"id": "call_stmt", "type": "procedures_2_callnoreturn", "parent_id": "lp", "is_output": false}),
                "s1",
                json!({"type": "next"}),
            ),
            (
                "unk_stmt",
                json!({"id": "unk_stmt", "type": "mystery_plugin_stmt", "parent_id": "lp", "is_output": false}),
                "s1",
                json!({"type": "next"}),
            ),
            (
                "call_expr",
                json!({"id": "call_expr", "type": "procedures_2_callreturn", "parent_id": "lp", "is_output": true}),
                "lp",
                input("times"),
            ),
            (
                "unk_expr",
                json!({"id": "unk_expr", "type": "mystery_plugin_expr", "parent_id": "lp", "is_output": true}),
                "lp",
                input("times"),
            ),
        ] {
            let mut unsafe_var = ro_loop("on_running_group_activated", "g");
            unsafe_var["workspaceData"]["blocks"][unsafe_id] = unsafe_block.clone();
            if edge_slot == input("times") {
                unsafe_var["workspaceData"]["connections"][edge_parent]
                    .as_object_mut()
                    .unwrap()
                    .remove("times");
            }
            unsafe_var["workspaceData"]["connections"][edge_parent][unsafe_id] = edge_slot.clone();
            assert_eq!(
                hoist::hoist_warp_reads(&mut unsafe_var),
                0,
                "{unsafe_id} must block variable hoist"
            );

            let mut unsafe_list = len_loop("on_running_group_activated", "xs");
            unsafe_list["workspaceData"]["blocks"][unsafe_id] = unsafe_block;
            if edge_slot == input("times") {
                unsafe_list["workspaceData"]["connections"][edge_parent]
                    .as_object_mut()
                    .unwrap()
                    .remove("times");
            }
            unsafe_list["workspaceData"]["connections"][edge_parent][unsafe_id] = edge_slot;
            assert_eq!(
                hoist::hoist_warp_reads(&mut unsafe_list),
                0,
                "{unsafe_id} must block list length hoist"
            );
        }

        // 14. 外层 warp 含未知过程调用被跳过时，内层安全 warp 仍可独立外提。
        let mut nested = report(
            "on_running_group_activated",
            &["w_outer"],
            vec![
                block("w_outer", "hat", "warp", json!({}), false),
                block(
                    "call",
                    "w_outer",
                    "procedures_2_callnoreturn",
                    json!({}),
                    false,
                ),
                block("w_inner", "call", "warp", json!({}), false),
                block("lp", "w_inner", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                var("g1", "s1", "variables_get", "g"),
            ],
            edges(&[
                ("w_outer", "call", statement("DO")),
                ("call", "w_inner", json!({"type": "next"})),
                ("w_inner", "lp", statement("DO")),
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "g1", input("value")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut nested), 1);
        let gn = Graph::lift(&nested["workspaceData"]).unwrap();
        let outer_do = collect_chain(&gn, gn.statement("w_outer", "DO"));
        assert_eq!(outer_do, vec!["call", "w_inner"]);
        let inner_do = collect_chain(&gn, gn.statement("w_inner", "DO"));
        assert_eq!(inner_do.len(), 2);
        assert_eq!(gn.kind(&inner_do[0]), "variables_set");
        assert_eq!(gn.field(&inner_do[0], "variable"), "__nekoc_ts_hoist_0");
        assert_eq!(inner_do[1], "lp");
        assert_eq!(gn.field("g1", "variable"), "__nekoc_ts_hoist_0");
    }

    #[test]
    fn hoists_across_non_conflicting_proc_calls_and_recursive_fixed_point() {
        // 1. 循环内调用写无关全局变量 h 和无关列表 ys 的过程，仍外提循环不变的 g 与 list_length(xs)。
        let mut disjoint_proc = report(
            "on_running_group_activated",
            &["set_g", "push_xs", "lp"],
            vec![
                var("set_g", "hat", "variables_set", "g"),
                num("g0", "set_g", "7"),
                block("push_xs", "set_g", "list_append", json!({}), false),
                list_ref("xl", "push_xs", "xs"),
                num("xv", "push_xs", "3"),
                block("lp", "push_xs", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                block(
                    "inc",
                    "lp",
                    "change_variables",
                    json!({"variable": "__total", "increase": "increase"}),
                    false,
                ),
                block(
                    "sum",
                    "inc",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                var("get_g", "sum", "variables_get", "g"),
                block("len_xs", "sum", "list_length", json!({}), true),
                list_ref("lr", "len_xs", "xs"),
                block(
                    "call",
                    "inc",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_write_other"}),
                    false,
                ),
            ],
            edges(&[
                ("set_g", "g0", input("value")),
                ("push_xs", "xl", input("list")),
                ("push_xs", "xv", input("list_item_value")),
                ("lp", "times", input("times")),
                ("lp", "inc", statement("DO")),
                ("inc", "sum", input("value")),
                ("sum", "get_g", input("A")),
                ("sum", "len_xs", input("B")),
                ("len_xs", "lr", input("list")),
                ("inc", "call", json!({"type": "next"})),
            ]),
        );
        disjoint_proc["procedures"] = json!([{
            "id": "p_write_other",
            "name": "p_write_other",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_write_other"}, "is_output": false},
                    "wh": {"id": "wh", "type": "variables_set", "parent_id": "def", "fields": {"variable": "h"}, "is_output": false},
                    "hn": {"id": "hn", "type": "math_number", "parent_id": "wh", "fields": {"NUM": "9"}, "is_output": true},
                    "app": {"id": "app", "type": "list_append", "parent_id": "wh", "is_output": false},
                    "yl": {"id": "yl", "type": "pure_list_get", "parent_id": "app", "fields": {"list": "ys"}, "is_output": true, "is_shadow": true},
                    "yv": {"id": "yv", "type": "math_number", "parent_id": "app", "fields": {"NUM": "1"}, "is_output": true},
                },
                "connections": {
                    "def": {"wh": statement("STACK")},
                    "wh": {"hn": input("value"), "app": {"type": "next"}},
                    "app": {"yl": input("list"), "yv": input("list_item_value")},
                }
            }
        }]);
        assert_eq!(hoist::hoist_warp_reads(&mut disjoint_proc), 1);
        let gd = Graph::lift(&disjoint_proc["workspaceData"]).unwrap();
        let top = collect_chain(&gd, gd.next("hat"));
        assert_eq!(top.len(), 4);
        assert_eq!(top[0], "set_g");
        assert_eq!(top[1], "push_xs");
        assert_eq!(gd.kind(&top[2]), "variables_set");
        assert_eq!(gd.field(&top[2], "variable"), "__nekoc_ts_hoist_0");
        assert_eq!(
            gd.kind(gd.input(&top[2], "value").unwrap()),
            "math_arithmetic"
        );
        assert_eq!(top[3], "lp");
        assert_eq!(gd.kind("sum"), "variables_get");
        assert_eq!(gd.field("sum", "variable"), "__nekoc_ts_hoist_0");
        assert!(gd.block("get_g").is_none() && gd.block("len_xs").is_none());

        // 2. 互递归过程按不动点收敛：只写 h（不写 g），循环内可外提 g。
        let mut recursive_ok = report(
            "on_running_group_activated",
            &["lp"],
            vec![
                block("lp", "hat", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                var("get_g", "s1", "variables_get", "g"),
                block(
                    "call",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_rec_a"}),
                    false,
                ),
            ],
            edges(&[
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "get_g", input("value")),
                ("s1", "call", json!({"type": "next"})),
            ]),
        );
        recursive_ok["procedures"] = json!([
            {
                "id": "p_rec_a",
                "name": "p_rec_a",
                "workspaceData": {
                    "blocks": {
                        "da": {"id": "da", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_rec_a"}, "is_output": false},
                        "ca": {"id": "ca", "type": "procedures_2_callnoreturn", "parent_id": "da", "fields": {"NAME": "p_rec_b"}, "is_output": false},
                    },
                    "connections": {"da": {"ca": statement("STACK")}}
                }
            },
            {
                "id": "p_rec_b",
                "name": "p_rec_b",
                "workspaceData": {
                    "blocks": {
                        "db": {"id": "db", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_rec_b"}, "is_output": false},
                        "wh": {"id": "wh", "type": "variables_set", "parent_id": "db", "fields": {"variable": "h"}, "is_output": false},
                        "hn": {"id": "hn", "type": "math_number", "parent_id": "wh", "fields": {"NUM": "1"}, "is_output": true},
                        "cb": {"id": "cb", "type": "procedures_2_callnoreturn", "parent_id": "wh", "fields": {"NAME": "p_rec_a"}, "is_output": false},
                    },
                    "connections": {
                        "db": {"wh": statement("STACK")},
                        "wh": {"hn": input("value"), "cb": {"type": "next"}},
                    }
                }
            }
        ]);
        assert_eq!(hoist::hoist_warp_reads(&mut recursive_ok), 1);

        // 3. 反例：过程传递写脚本变量 sx，或者执行动态列表写（参数别名写），阻止外提。
        let mut proc_writes_script = report(
            "on_running_group_activated",
            &["decl", "init_sx", "lp"],
            vec![
                block("decl", "hat", "script_variables", json!({}), false),
                block(
                    "dp",
                    "decl",
                    "script_variables_param",
                    json!({"TEXT": "sx"}),
                    true,
                ),
                var(
                    "init_sx",
                    "decl",
                    "variables_set",
                    &storage::descriptor("sx"),
                ),
                num("n1", "init_sx", "3"),
                block("lp", "init_sx", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                block("add", "s1", "math_arithmetic", json!({"type": "add"}), true),
                block(
                    "gsx",
                    "add",
                    "script_variables_value",
                    json!({"TEXT": "sx"}),
                    true,
                ),
                num("n2", "add", "1"),
                block(
                    "call",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_write_sx"}),
                    false,
                ),
            ],
            edges(&[
                ("decl", "dp", input("PARAMS0")),
                ("init_sx", "n1", input("value")),
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "add", input("value")),
                ("add", "gsx", input("A")),
                ("add", "n2", input("B")),
                ("s1", "call", json!({"type": "next"})),
            ]),
        );
        proc_writes_script["procedures"] = json!([{
            "id": "p_write_sx",
            "name": "p_write_sx",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_write_sx"}, "is_output": false},
                    "wsx": {"id": "wsx", "type": "variables_set", "parent_id": "def", "fields": {"variable": storage::descriptor("sx")}, "is_output": false},
                    "wn": {"id": "wn", "type": "math_number", "parent_id": "wsx", "fields": {"NUM": "9"}, "is_output": true},
                },
                "connections": {"def": {"wsx": statement("STACK")}, "wsx": {"wn": input("value")}}
            }
        }]);
        assert_eq!(hoist::hoist_warp_reads(&mut proc_writes_script), 0);

        let mut proc_dyn_list = report(
            "on_running_group_activated",
            &["lp"],
            vec![
                block("lp", "hat", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                block("len", "s1", "list_length", json!({}), true),
                list_ref("lr", "len", "xs"),
                block(
                    "call",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_dyn_list"}),
                    false,
                ),
            ],
            edges(&[
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "len", input("value")),
                ("len", "lr", input("list")),
                ("s1", "call", json!({"type": "next"})),
            ]),
        );
        proc_dyn_list["procedures"] = json!([{
            "id": "p_dyn_list",
            "name": "p_dyn_list",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_dyn_list"}, "is_output": false},
                    "rep": {"id": "rep", "type": "replace_list_item", "parent_id": "def", "fields": {"item": "any"}, "is_output": false},
                    "prm": {"id": "prm", "type": "procedures_2_parameter", "parent_id": "rep", "fields": {"param_name": "arr"}, "is_output": true},
                    "idx": {"id": "idx", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "1"}, "is_output": true},
                    "val": {"id": "val", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "2"}, "is_output": true},
                },
                "connections": {
                    "def": {"rep": statement("STACK")},
                    "rep": {"prm": input("list"), "idx": input("list_index"), "val": input("list_item_value")},
                }
            }
        }]);
        assert_eq!(hoist::hoist_warp_reads(&mut proc_dyn_list), 0);
    }

    #[test]
    fn hoists_maximal_composite_pure_expressions_and_skips_branches_and_random() {
        let x_var = "__nekoc_ts_1_x";
        let y_var = "__nekoc_ts_1_y";
        let i_var = "__for_local_0_i";

        // 1. 循环内复合纯表达式 (x * 2 - y) + i：i 在循环内被写，最大不变纯子树是 x * 2 - y。
        let mut comp = report(
            "on_running_group_activated",
            &["ix", "iy", "lp"],
            vec![
                var("ix", "hat", "variables_set", x_var),
                var("px", "ix", "variables_get", "p_in1"),
                var("iy", "ix", "variables_set", y_var),
                var("py", "iy", "variables_get", "p_in2"),
                block("lp", "iy", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("ii", "lp", "variables_set", i_var),
                num("zero", "ii", "0"),
                var("s1", "ii", "variables_set", "__total"),
                block(
                    "outer_add",
                    "s1",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                block(
                    "sub",
                    "outer_add",
                    "math_arithmetic",
                    json!({"type": "minus"}),
                    true,
                ),
                block(
                    "mul",
                    "sub",
                    "math_arithmetic",
                    json!({"type": "multiply"}),
                    true,
                ),
                var("gx", "mul", "variables_get", x_var),
                num("two", "mul", "2"),
                var("gy", "sub", "variables_get", y_var),
                var("gi", "outer_add", "variables_get", i_var),
            ],
            edges(&[
                ("ix", "px", input("value")),
                ("iy", "py", input("value")),
                ("lp", "times", input("times")),
                ("lp", "ii", statement("DO")),
                ("ii", "zero", input("value")),
                ("ii", "s1", json!({"type": "next"})),
                ("s1", "outer_add", input("value")),
                ("outer_add", "sub", input("A")),
                ("outer_add", "gi", input("B")),
                ("sub", "mul", input("A")),
                ("sub", "gy", input("B")),
                ("mul", "gx", input("A")),
                ("mul", "two", input("B")),
            ]),
        );
        comp["initialValues"] = json!({"p_in1": 3, "p_in2": 1});
        assert_eq!(hoist::hoist_warp_reads(&mut comp), 1);
        assert_eq!(storage::promote_temporaries(&mut comp), 4);
        let gc = Graph::lift(&comp["workspaceData"]).unwrap();
        let top = collect_chain(&gc, gc.next("hat"));
        assert_eq!(top.len(), 5);
        assert_eq!(gc.kind(&top[0]), "script_variables");
        assert_eq!(top[1], "ix");
        assert_eq!(top[2], "iy");
        let hoist_set = &top[3];
        assert_eq!(gc.kind(hoist_set), "variables_set");
        assert_eq!(
            gc.field(hoist_set, "variable"),
            storage::descriptor("__nekoc_ts_hoist_0")
        );
        let cloned_sub = gc.input(hoist_set, "value").unwrap();
        assert_eq!(gc.kind(cloned_sub), "math_arithmetic");
        assert_eq!(gc.field(cloned_sub, "type"), "minus");
        assert_eq!(top[4], "lp");
        assert_eq!(
            collect_chain(&gc, gc.statement("lp", "DO")),
            vec!["ii", "s1"]
        );
        assert_eq!(gc.kind("sub"), "script_variables_value");
        assert_eq!(gc.field("sub", "TEXT"), "__nekoc_ts_hoist_0");
        assert_eq!(gc.kind("gi"), "script_variables_value");
        assert_eq!(gc.field("gi", "TEXT"), i_var);

        // 2. 必达路径上的 list_item(xs, x + 1) + 2 可外提；仅在 if 分支里的 list_item 不外提。
        let mut branch_vs_must = report(
            "on_running_group_activated",
            &["ix", "lp"],
            vec![
                var("ix", "hat", "variables_set", x_var),
                var("px", "ix", "variables_get", "p_in1"),
                block("lp", "ix", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                block("if_b", "lp", "controls_if", json!({}), false),
                var("cond", "if_b", "variables_get", "c"),
                var("s_br", "if_b", "variables_set", "__total"),
                block(
                    "add_br",
                    "s_br",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                block("it_br", "add_br", "list_item", json!({"item": "any"}), true),
                list_ref("l_br", "it_br", "xs"),
                block(
                    "idx_br",
                    "it_br",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                var("gx_br", "idx_br", "variables_get", x_var),
                num("one_br", "idx_br", "1"),
                num("two_br", "add_br", "2"),
            ],
            edges(&[
                ("ix", "px", input("value")),
                ("lp", "times", input("times")),
                ("lp", "if_b", statement("DO")),
                ("if_b", "cond", input("IF0")),
                ("if_b", "s_br", statement("DO0")),
                ("s_br", "add_br", input("value")),
                ("add_br", "it_br", input("A")),
                ("add_br", "two_br", input("B")),
                ("it_br", "l_br", input("list")),
                ("it_br", "idx_br", input("list_index")),
                ("idx_br", "gx_br", input("A")),
                ("idx_br", "one_br", input("B")),
            ]),
        );
        // 必达路径上的 IF0 条件 c 可外提（1 处），但 DO0 分支里的 list_item(xs, x + 1) + 2 不外提；
        // 当 c 在其他脚本有写而不可外提时，整体外提 0 处。
        let mut branch_must_cond = branch_vs_must.clone();
        assert_eq!(hoist::hoist_warp_reads(&mut branch_must_cond), 1);
        let gmc = Graph::lift(&branch_must_cond["workspaceData"]).unwrap();
        assert_eq!(gmc.field("cond", "variable"), "__nekoc_ts_hoist_0");
        assert_eq!(gmc.kind("add_br"), "math_arithmetic");
        assert_eq!(gmc.kind("it_br"), "list_item");

        branch_vs_must["resources"] = json!({
            "sprites": [{
                "workspaceData": {
                    "blocks": {
                        "h2": {"id": "h2", "type": "on_keydown", "parent_id": "", "is_output": false},
                        "sc": {"id": "sc", "type": "variables_set", "parent_id": "h2", "fields": {"variable": "c"}, "is_output": false},
                        "cn": {"id": "cn", "type": "math_number", "parent_id": "sc", "fields": {"NUM": "1"}, "is_output": true}
                    },
                    "connections": {
                        "h2": {"sc": {"type": "next"}},
                        "sc": {"cn": input("value")}
                    }
                }
            }]
        });
        assert_eq!(hoist::hoist_warp_reads(&mut branch_vs_must), 0);

        let mut must_list_item = report(
            "on_running_group_activated",
            &["ix", "lp"],
            vec![
                var("ix", "hat", "variables_set", x_var),
                var("px", "ix", "variables_get", "p_in1"),
                block("lp", "ix", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                block(
                    "add1",
                    "s1",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                block("it1", "add1", "list_item", json!({"item": "any"}), true),
                list_ref("l1", "it1", "xs"),
                block(
                    "idx1",
                    "it1",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                var("gx1", "idx1", "variables_get", x_var),
                num("one1", "idx1", "1"),
                num("two1", "add1", "2"),
            ],
            edges(&[
                ("ix", "px", input("value")),
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "add1", input("value")),
                ("add1", "it1", input("A")),
                ("add1", "two1", input("B")),
                ("it1", "l1", input("list")),
                ("it1", "idx1", input("list_index")),
                ("idx1", "gx1", input("A")),
                ("idx1", "one1", input("B")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut must_list_item), 1);
        let gm = Graph::lift(&must_list_item["workspaceData"]).unwrap();
        assert_eq!(gm.kind("add1"), "variables_get");
        assert_eq!(gm.field("add1", "variable"), "__nekoc_ts_hoist_0");

        // 3. 含 random_num 的表达式不外提，但同语句中纯不变子支 (x + y) 仍可独立外提。
        let mut with_random = report(
            "on_running_group_activated",
            &["ix", "iy", "lp"],
            vec![
                var("ix", "hat", "variables_set", x_var),
                var("px", "ix", "variables_get", "p_in1"),
                var("iy", "ix", "variables_set", y_var),
                var("py", "iy", "variables_get", "p_in2"),
                block("lp", "iy", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                block(
                    "top_add",
                    "s1",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                block("rnd", "top_add", "random_num", json!({}), true),
                num("r_lo", "rnd", "1"),
                num("r_hi", "rnd", "10"),
                block(
                    "pure_xy",
                    "top_add",
                    "math_arithmetic",
                    json!({"type": "add"}),
                    true,
                ),
                var("gx", "pure_xy", "variables_get", x_var),
                var("gy", "pure_xy", "variables_get", y_var),
            ],
            edges(&[
                ("ix", "px", input("value")),
                ("iy", "py", input("value")),
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "top_add", input("value")),
                ("top_add", "rnd", input("A")),
                ("top_add", "pure_xy", input("B")),
                ("rnd", "r_lo", input("A")),
                ("rnd", "r_hi", input("B")),
                ("pure_xy", "gx", input("A")),
                ("pure_xy", "gy", input("B")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut with_random), 1);
        let gr = Graph::lift(&with_random["workspaceData"]).unwrap();
        assert_eq!(gr.kind("rnd"), "random_num");
        assert_eq!(gr.kind("top_add"), "math_arithmetic");
        assert_eq!(gr.kind("pure_xy"), "variables_get");
        assert_eq!(gr.field("pure_xy", "variable"), "__nekoc_ts_hoist_0");
    }

    #[test]
    fn hoists_composite_pure_expressions_over_script_var_leaves_in_e_shape_and_nested_loops() {
        let add = |id: &str, parent: &str| {
            block(id, parent, "math_arithmetic", json!({"type": "add"}), true)
        };
        let mul = |id: &str, parent: &str| {
            block(
                id,
                parent,
                "math_arithmetic",
                json!({"type": "multiply"}),
                true,
            )
        };
        let div = |id: &str, parent: &str| {
            block(
                id,
                parent,
                "math_arithmetic",
                json!({"type": "divide"}),
                true,
            )
        };

        // 1. 复刻 e.ts 形状：w = 5; warp { traverse(i) { s = peek(i); acc += (w*h + w/2)*s + (w*h + w/2); acc2 += floor(w*1.5) + ext*ext } }; done = 1;
        //    经 optimize_report_for_kn：w/acc/acc2/calls 下沉为脚本变量，(w*h+w/2) 与 floor(w*1.5) 直接外提到循环外，
        //    cse = 0，不再生成 cse_0 = hoist_0 拷贝或每轮一次的 cse_1。
        let s_var = "__nekoc_ts_1_s";
        let mut e_shape = report(
            "on_running_group_activated",
            &["set_w", "w_blk", "set_done"],
            vec![
                var("set_w", "hat", "variables_set", "w"),
                num("w5", "set_w", "5"),
                block("w_blk", "set_w", "warp", json!({}), false),
                block("lp", "w_blk", "traverse_number", json!({}), false),
                num("lp_from", "lp", "0"),
                num("lp_to", "lp", "9"),
                num("lp_by", "lp", "1"),
                block(
                    "lp_val",
                    "lp",
                    "traverse_number_param",
                    json!({"TEXT": "__i"}),
                    true,
                ),
                var("set_s", "lp", "variables_set", s_var),
                block(
                    "call_peek",
                    "set_s",
                    "procedures_2_callreturn",
                    json!({"NAME": "peek"}),
                    true,
                ),
                block(
                    "arg_i",
                    "call_peek",
                    "traverse_number_value",
                    json!({"TEXT": "__i"}),
                    true,
                ),
                var("set_acc", "set_s", "variables_set", "acc"),
                add("acc_add", "set_acc"),
                var("g_acc", "acc_add", "variables_get", "acc"),
                add("rhs_acc", "acc_add"),
                mul("prod_s", "rhs_acc"),
                add("e1", "prod_s"),
                mul("wh1", "e1"),
                var("w1", "wh1", "variables_get", "w"),
                var("h1", "wh1", "variables_get", "h"),
                div("wd1", "e1"),
                var("w2", "wd1", "variables_get", "w"),
                num("two1", "wd1", "2"),
                var("get_s", "prod_s", "variables_get", s_var),
                add("e2", "rhs_acc"),
                mul("wh2", "e2"),
                var("w3", "wh2", "variables_get", "w"),
                var("h2", "wh2", "variables_get", "h"),
                div("wd2", "e2"),
                var("w4", "wd2", "variables_get", "w"),
                num("two2", "wd2", "2"),
                var("set_acc2", "set_acc", "variables_set", "acc2"),
                add("acc2_add", "set_acc2"),
                var("g_acc2", "acc2_add", "variables_get", "acc2"),
                add("rhs_acc2", "acc2_add"),
                block(
                    "flr",
                    "rhs_acc2",
                    "math_round",
                    json!({"type": "round_down"}),
                    true,
                ),
                mul("w15", "flr"),
                var("w5_g", "w15", "variables_get", "w"),
                num("n15", "w15", "1.5"),
                mul("ext_sq", "rhs_acc2"),
                var("ext1", "ext_sq", "variables_get", "ext"),
                var("ext2", "ext_sq", "variables_get", "ext"),
                var("set_done", "w_blk", "variables_set", "done"),
                num("one_done", "set_done", "1"),
            ],
            edges(&[
                ("set_w", "w5", input("value")),
                ("w_blk", "lp", statement("DO")),
                ("lp", "lp_from", input("from")),
                ("lp", "lp_to", input("to")),
                ("lp", "lp_by", input("by")),
                ("lp", "lp_val", input("value")),
                ("lp", "set_s", statement("DO")),
                ("set_s", "call_peek", input("value")),
                ("call_peek", "arg_i", input("i")),
                ("set_s", "set_acc", json!({"type": "next"})),
                ("set_acc", "acc_add", input("value")),
                ("acc_add", "g_acc", input("A")),
                ("acc_add", "rhs_acc", input("B")),
                ("rhs_acc", "prod_s", input("A")),
                ("rhs_acc", "e2", input("B")),
                ("prod_s", "e1", input("A")),
                ("prod_s", "get_s", input("B")),
                ("e1", "wh1", input("A")),
                ("e1", "wd1", input("B")),
                ("wh1", "w1", input("A")),
                ("wh1", "h1", input("B")),
                ("wd1", "w2", input("A")),
                ("wd1", "two1", input("B")),
                ("e2", "wh2", input("A")),
                ("e2", "wd2", input("B")),
                ("wh2", "w3", input("A")),
                ("wh2", "h2", input("B")),
                ("wd2", "w4", input("A")),
                ("wd2", "two2", input("B")),
                ("set_acc", "set_acc2", json!({"type": "next"})),
                ("set_acc2", "acc2_add", input("value")),
                ("acc2_add", "g_acc2", input("A")),
                ("acc2_add", "rhs_acc2", input("B")),
                ("rhs_acc2", "flr", input("num")),
                ("rhs_acc2", "ext_sq", input("B")),
                ("flr", "w15", input("num")),
                ("w15", "w5_g", input("A")),
                ("w15", "n15", input("B")),
                ("ext_sq", "ext1", input("A")),
                ("ext_sq", "ext2", input("B")),
                ("set_done", "one_done", input("value")),
            ]),
        );
        // 修正 rhs_acc2 里 flr 挂在 A 槽。
        e_shape["workspaceData"]["connections"]["rhs_acc2"] =
            json!({"flr": input("A"), "ext_sq": input("B")});
        e_shape["initialValues"] =
            json!({"w": 3, "h": 4, "ext": 1, "acc": 0, "acc2": 0, "done": 0, "calls": 0});
        e_shape["procedures"] = json!([{
            "id": "peek",
            "name": "peek",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "peek"}, "is_output": false},
                    "inc_c": {"id": "inc_c", "type": "change_variables", "parent_id": "def", "fields": {"variable": "calls", "increase": "increase"}, "is_output": false},
                    "c1": {"id": "c1", "type": "math_number", "parent_id": "inc_c", "fields": {"NUM": "1"}, "is_output": true},
                    "ret": {"id": "ret", "type": "procedures_2_return_value", "parent_id": "inc_c", "mutation": "<mutation xmlns=\"http://www.w3.org/1999/xhtml\" items=\"1\"></mutation>", "is_output": false},
                    "rm": {"id": "rm", "type": "math_arithmetic", "parent_id": "ret", "fields": {"type": "multiply"}, "is_output": true},
                    "pi": {"id": "pi", "type": "procedures_2_parameter", "parent_id": "rm", "fields": {"param_name": "i"}, "is_output": true},
                    "r2": {"id": "r2", "type": "math_number", "parent_id": "rm", "fields": {"NUM": "2"}, "is_output": true},
                },
                "connections": {
                    "def": {"inc_c": statement("STACK")},
                    "inc_c": {"c1": input("value"), "ret": {"type": "next"}},
                    "ret": {"rm": input("VALUE")},
                    "rm": {"pi": input("A"), "r2": input("B")},
                }
            }
        }]);
        e_shape["resources"] = json!({
            "sprites": [{
                "workspaceData": {
                    "blocks": {
                        "h2": {"id": "h2", "type": "on_keydown", "parent_id": "", "is_output": false},
                        "inc_e": {"id": "inc_e", "type": "change_variables", "parent_id": "h2", "fields": {"variable": "ext", "increase": "increase"}, "is_output": false},
                        "en": {"id": "en", "type": "math_number", "parent_id": "inc_e", "fields": {"NUM": "1"}, "is_output": true},
                    },
                    "connections": {
                        "h2": {"inc_e": {"type": "next"}},
                        "inc_e": {"en": input("value")},
                    }
                }
            }]
        });

        let opt = optimize_report_for_kn(&e_shape);
        assert_eq!(opt["optimization"]["cse"], 0);
        assert_eq!(opt["optimization"]["sunk"], 4);
        assert_eq!(opt["optimization"]["hoisted"], 2);
        assert_eq!(opt["optimization"]["scriptVariables"], 7);

        let ge = Graph::lift(&opt["workspaceData"]).unwrap();
        let w_do = collect_chain(&ge, ge.statement("w_blk", "DO"));
        // warp 内依次为：hoist_0 = sink_w*h + sink_w/2 -> hoist_1 = floor(sink_w*1.5) -> lp -> 4 个 sink 写回。
        assert_eq!(w_do.len(), 7);
        assert_eq!(ge.kind(&w_do[0]), "variables_set");
        assert_eq!(
            ge.field(&w_do[0], "variable"),
            storage::descriptor("__nekoc_ts_hoist_0")
        );
        assert_eq!(
            ge.kind(ge.input(&w_do[0], "value").unwrap()),
            "math_arithmetic"
        );
        assert_eq!(ge.kind(&w_do[1]), "variables_set");
        assert_eq!(
            ge.field(&w_do[1], "variable"),
            storage::descriptor("__nekoc_ts_hoist_1")
        );
        assert_eq!(ge.kind(ge.input(&w_do[1], "value").unwrap()), "math_round");
        assert_eq!(w_do[2], "lp");

        let lp_do = collect_chain(&ge, ge.statement("lp", "DO"));
        assert_eq!(lp_do, vec!["set_s", "set_acc", "set_acc2"]);
        assert_eq!(ge.kind("e1"), "script_variables_value");
        assert_eq!(ge.field("e1", "TEXT"), "__nekoc_ts_hoist_0");
        assert_eq!(ge.kind("e2"), "script_variables_value");
        assert_eq!(ge.field("e2", "TEXT"), "__nekoc_ts_hoist_0");
        assert_eq!(ge.kind("flr"), "script_variables_value");
        assert_eq!(ge.field("flr", "TEXT"), "__nekoc_ts_hoist_1");

        // 2. 已外提叶子（__nekoc_ts_hoist_0）+ 前端脚本变量（sv）+ 外层 traverse 值（k）组合：
        //    外层循环末尾修改 w 阻止外提至最外层，内层循环将复合表达式外提到 hoist_0 赋值之后、inner 之前。
        let mut nested_leaves = report(
            "on_running_group_activated",
            &["decl", "init_sv", "outer"],
            vec![
                block("decl", "hat", "script_variables", json!({}), false),
                block(
                    "dp",
                    "decl",
                    "script_variables_param",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                var(
                    "init_sv",
                    "decl",
                    "variables_set",
                    &storage::descriptor("sv"),
                ),
                num("n3", "init_sv", "3"),
                block("outer", "init_sv", "traverse_number", json!({}), false),
                num("of", "outer", "0"),
                num("ot", "outer", "2"),
                num("ob", "outer", "1"),
                block(
                    "op",
                    "outer",
                    "traverse_number_param",
                    json!({"TEXT": "k"}),
                    true,
                ),
                var("hoist_w", "outer", "variables_set", "__nekoc_ts_hoist_0"),
                var("gw", "hoist_w", "variables_get", "w"),
                block("inner", "hoist_w", "repeat_n_times", json!({}), false),
                num("times", "inner", "5"),
                var("inc_i", "inner", "variables_set", "__for_local_0_i"),
                num("i1", "inc_i", "1"),
                var("s1", "inc_i", "variables_set", "__total"),
                mul("prod", "s1"),
                add("comp", "prod"),
                mul("hw_sv", "comp"),
                var("gh0", "hw_sv", "variables_get", "__nekoc_ts_hoist_0"),
                block(
                    "gsv",
                    "hw_sv",
                    "script_variables_value",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                div("k_half", "comp"),
                block(
                    "gk",
                    "k_half",
                    "traverse_number_value",
                    json!({"TEXT": "k"}),
                    true,
                ),
                num("n2", "k_half", "2"),
                var("gi", "prod", "variables_get", "__for_local_0_i"),
                var("set_w_after", "inner", "variables_set", "w"),
                num("w9", "set_w_after", "9"),
            ],
            edges(&[
                ("decl", "dp", input("PARAMS0")),
                ("init_sv", "n3", input("value")),
                ("outer", "of", input("from")),
                ("outer", "ot", input("to")),
                ("outer", "ob", input("by")),
                ("outer", "op", input("value")),
                ("outer", "hoist_w", statement("DO")),
                ("hoist_w", "gw", input("value")),
                ("hoist_w", "inner", json!({"type": "next"})),
                ("inner", "times", input("times")),
                ("inner", "inc_i", statement("DO")),
                ("inc_i", "i1", input("value")),
                ("inc_i", "s1", json!({"type": "next"})),
                ("s1", "prod", input("value")),
                ("prod", "comp", input("A")),
                ("prod", "gi", input("B")),
                ("comp", "hw_sv", input("A")),
                ("comp", "k_half", input("B")),
                ("hw_sv", "gh0", input("A")),
                ("hw_sv", "gsv", input("B")),
                ("k_half", "gk", input("A")),
                ("k_half", "n2", input("B")),
                ("inner", "set_w_after", json!({"type": "next"})),
                ("set_w_after", "w9", input("value")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut nested_leaves), 1);
        let gn = Graph::lift(&nested_leaves["workspaceData"]).unwrap();
        let outer_do = collect_chain(&gn, gn.statement("outer", "DO"));
        assert_eq!(outer_do.len(), 4);
        assert_eq!(outer_do[0], "hoist_w");
        assert_eq!(gn.kind(&outer_do[1]), "variables_set");
        assert_eq!(gn.field(&outer_do[1], "variable"), "__nekoc_ts_hoist_1");
        assert_eq!(
            gn.kind(gn.input(&outer_do[1], "value").unwrap()),
            "math_arithmetic"
        );
        assert_eq!(outer_do[2], "inner");
        assert_eq!(outer_do[3], "set_w_after");
        assert_eq!(gn.kind("comp"), "variables_get");
        assert_eq!(gn.field("comp", "variable"), "__nekoc_ts_hoist_1");
    }

    #[test]
    fn skips_script_vars_written_in_loop_or_by_called_procedures() {
        let mul = |id: &str, parent: &str| {
            block(
                id,
                parent,
                "math_arithmetic",
                json!({"type": "multiply"}),
                true,
            )
        };

        // 1. 脚本变量 sv 在循环体中被直接写入 -> 含 sv 的复合表达式不外提。
        let mut direct_write = report(
            "on_running_group_activated",
            &["decl", "init_sv", "lp"],
            vec![
                block("decl", "hat", "script_variables", json!({}), false),
                block(
                    "dp",
                    "decl",
                    "script_variables_param",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                var(
                    "init_sv",
                    "decl",
                    "variables_set",
                    &storage::descriptor("sv"),
                ),
                num("n3", "init_sv", "3"),
                block("lp", "init_sv", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                mul("m", "s1"),
                block(
                    "gsv",
                    "m",
                    "script_variables_value",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                num("n2", "m", "2"),
                var("wsv", "s1", "variables_set", &storage::descriptor("sv")),
                num("n9", "wsv", "9"),
            ],
            edges(&[
                ("decl", "dp", input("PARAMS0")),
                ("init_sv", "n3", input("value")),
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "m", input("value")),
                ("m", "gsv", input("A")),
                ("m", "n2", input("B")),
                ("s1", "wsv", json!({"type": "next"})),
                ("wsv", "n9", input("value")),
            ]),
        );
        assert_eq!(hoist::hoist_warp_reads(&mut direct_write), 0);

        // 2. 循环内调用过程 p_outer -> 传递调用 p_inner 写入脚本变量 sv（过程间共享）-> 不外提。
        let mut proc_write = report(
            "on_running_group_activated",
            &["decl", "init_sv", "lp"],
            vec![
                block("decl", "hat", "script_variables", json!({}), false),
                block(
                    "dp",
                    "decl",
                    "script_variables_param",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                var(
                    "init_sv",
                    "decl",
                    "variables_set",
                    &storage::descriptor("sv"),
                ),
                num("n3", "init_sv", "3"),
                block("lp", "init_sv", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                mul("m", "s1"),
                block(
                    "gsv",
                    "m",
                    "script_variables_value",
                    json!({"TEXT": "sv"}),
                    true,
                ),
                num("n2", "m", "2"),
                block(
                    "call",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_outer"}),
                    false,
                ),
            ],
            edges(&[
                ("decl", "dp", input("PARAMS0")),
                ("init_sv", "n3", input("value")),
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "m", input("value")),
                ("m", "gsv", input("A")),
                ("m", "n2", input("B")),
                ("s1", "call", json!({"type": "next"})),
            ]),
        );
        proc_write["procedures"] = json!([
            {
                "id": "p_outer",
                "name": "p_outer",
                "workspaceData": {
                    "blocks": {
                        "d1": {"id": "d1", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_outer"}, "is_output": false},
                        "c2": {"id": "c2", "type": "procedures_2_callnoreturn", "parent_id": "d1", "fields": {"NAME": "p_inner"}, "is_output": false},
                    },
                    "connections": {"d1": {"c2": statement("STACK")}}
                }
            },
            {
                "id": "p_inner",
                "name": "p_inner",
                "workspaceData": {
                    "blocks": {
                        "d2": {"id": "d2", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_inner"}, "is_output": false},
                        "wsv": {"id": "wsv", "type": "change_variables", "parent_id": "d2", "fields": {"variable": storage::descriptor("sv"), "increase": "increase"}, "is_output": false},
                        "one": {"id": "one", "type": "math_number", "parent_id": "wsv", "fields": {"NUM": "1"}, "is_output": true},
                    },
                    "connections": {"d2": {"wsv": statement("STACK")}, "wsv": {"one": input("value")}}
                }
            }
        ]);
        assert_eq!(hoist::hoist_warp_reads(&mut proc_write), 0);

        // 3. sink 影子（__nekoc_ts_sink_0）被循环内调用的过程写入 -> 不外提。
        let mut sink_proc_write = report(
            "on_running_group_activated",
            &["init_sk", "lp"],
            vec![
                var("init_sk", "hat", "variables_set", "__nekoc_ts_sink_0"),
                num("n3", "init_sk", "3"),
                block("lp", "init_sk", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                mul("m", "s1"),
                var("gsk", "m", "variables_get", "__nekoc_ts_sink_0"),
                num("n2", "m", "2"),
                block(
                    "call",
                    "s1",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_wsink"}),
                    false,
                ),
            ],
            edges(&[
                ("init_sk", "n3", input("value")),
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "m", input("value")),
                ("m", "gsk", input("A")),
                ("m", "n2", input("B")),
                ("s1", "call", json!({"type": "next"})),
            ]),
        );
        sink_proc_write["procedures"] = json!([{
            "id": "p_wsink",
            "name": "p_wsink",
            "workspaceData": {
                "blocks": {
                    "d": {"id": "d", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_wsink"}, "is_output": false},
                    "ws": {"id": "ws", "type": "variables_set", "parent_id": "d", "fields": {"variable": "__nekoc_ts_sink_0"}, "is_output": false},
                    "one": {"id": "one", "type": "math_number", "parent_id": "ws", "fields": {"NUM": "1"}, "is_output": true},
                },
                "connections": {"d": {"ws": statement("STACK")}, "ws": {"one": input("value")}}
            }
        }]);
        assert_eq!(hoist::hoist_warp_reads(&mut sink_proc_write), 0);
    }

    #[test]
    fn slot_sensitive_list_hoist() {
        let make_loop = |read_idx: Value,
                         write_blocks: Vec<(String, Value)>,
                         write_edges: Vec<(&str, &str, Value)>| {
            let mut blocks = vec![
                block("lp", "hat", "repeat_n_times", json!({}), false),
                num("times", "lp", "5"),
                var("s1", "lp", "variables_set", "__total"),
                block("it", "s1", "list_item", json!({"item": "any"}), true),
                list_ref("rl", "it", "xs"),
                (
                    "ri".into(),
                    json!({"id": "ri", "type": "math_number", "parent_id": "it", "fields": {"NUM": read_idx}, "is_output": true}),
                ),
            ];
            blocks.extend(write_blocks);
            let mut all_edges = vec![
                ("lp", "times", input("times")),
                ("lp", "s1", statement("DO")),
                ("s1", "it", input("value")),
                ("it", "rl", input("list")),
                ("it", "ri", input("list_index")),
                ("s1", "wr", json!({"type": "next"})),
            ];
            all_edges.extend(write_edges);
            report(
                "on_running_group_activated",
                &["lp"],
                blocks,
                edges(&all_edges),
            )
        };

        // 1. 循环内写别的常量槽位（slot 2），读取 slot "1" 允许外提。
        let mut diff_slot = make_loop(
            json!("1"),
            vec![
                block(
                    "wr",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                list_ref("wl", "wr", "xs"),
                num("wi", "wr", "2"),
                num("wv", "wr", "9"),
            ],
            vec![
                ("wr", "wl", input("list")),
                ("wr", "wi", input("list_index")),
                ("wr", "wv", input("list_item_value")),
            ],
        );
        assert_eq!(hoist::hoist_warp_reads(&mut diff_slot), 1);

        // 2. 循环内写同一常量槽位（"1" vs 1.0）、动态下标写、append 不允许外提。
        let mut same_slot = make_loop(
            json!("1"),
            vec![
                block(
                    "wr",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                list_ref("wl", "wr", "xs"),
                (
                    "wi".into(),
                    json!({"id": "wi", "type": "math_number", "parent_id": "wr", "fields": {"NUM": 1.0}, "is_output": true}),
                ),
                num("wv", "wr", "9"),
            ],
            vec![
                ("wr", "wl", input("list")),
                ("wr", "wi", input("list_index")),
                ("wr", "wv", input("list_item_value")),
            ],
        );
        assert_eq!(hoist::hoist_warp_reads(&mut same_slot), 0);

        let mut dyn_write = make_loop(
            json!(1),
            vec![
                block(
                    "wr",
                    "s1",
                    "replace_list_item",
                    json!({"item": "any"}),
                    false,
                ),
                list_ref("wl", "wr", "xs"),
                block(
                    "wi",
                    "wr",
                    "script_variables_value",
                    json!({"TEXT": "idx"}),
                    true,
                ),
                num("wv", "wr", "9"),
            ],
            vec![
                ("wr", "wl", input("list")),
                ("wr", "wi", input("list_index")),
                ("wr", "wv", input("list_item_value")),
            ],
        );
        assert_eq!(hoist::hoist_warp_reads(&mut dyn_write), 0);

        let mut append_write = make_loop(
            json!(1),
            vec![
                block("wr", "s1", "list_append", json!({}), false),
                list_ref("wl", "wr", "xs"),
                num("wv", "wr", "9"),
            ],
            vec![
                ("wr", "wl", input("list")),
                ("wr", "wv", input("list_item_value")),
            ],
        );
        assert_eq!(hoist::hoist_warp_reads(&mut append_write), 0);

        // 3. 循环内调用写 xs[1] 的过程不允许外提；调用仅写 xs[2] 的独占过程允许外提。
        let mut proc_same = make_loop(
            json!(1),
            vec![block(
                "wr",
                "s1",
                "procedures_2_callnoreturn",
                json!({"NAME": "p_rep"}),
                false,
            )],
            vec![],
        );
        proc_same["procedures"] = json!([{
            "id": "p_rep",
            "name": "p_rep",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_rep"}, "is_output": false},
                    "rep": {"id": "rep", "type": "replace_list_item", "parent_id": "def", "fields": {"item": "any"}, "is_output": false},
                    "rl": {"id": "rl", "type": "pure_list_get", "parent_id": "rep", "fields": {"list": "xs"}, "is_output": true, "is_shadow": true},
                    "ri": {"id": "ri", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "1"}, "is_output": true},
                    "rv": {"id": "rv", "type": "math_number", "parent_id": "rep", "fields": {"NUM": "7"}, "is_output": true}
                },
                "connections": {
                    "def": {"rep": statement("STACK")},
                    "rep": {"rl": input("list"), "ri": input("list_index"), "rv": input("list_item_value")}
                }
            }
        }]);
        assert_eq!(hoist::hoist_warp_reads(&mut proc_same), 0);

        proc_same["procedures"][0]["workspaceData"]["blocks"]["ri"]["fields"]["NUM"] = json!("2");
        assert_eq!(hoist::hoist_warp_reads(&mut proc_same), 1);

        // 4. 独占过程 P(S) 内的 __nekocFrame：写槽位 2 时允许外提槽位 1 的常量读。
        let mut frame_hoist = report(
            "on_running_group_activated",
            &["call"],
            vec![
                block(
                    "call",
                    "hat",
                    "procedures_2_callnoreturn",
                    json!({"NAME": "p_frame"}),
                    false,
                ),
                block("tl", "call", "temporary_list", json!({}), true),
                num("t0", "tl", "0"),
                num("t1", "tl", "0"),
            ],
            edges(&[
                ("call", "tl", input("p_f")),
                ("tl", "t0", input("ITEM0")),
                ("tl", "t1", input("ITEM1")),
            ]),
        );
        frame_hoist["procedures"] = json!([{
            "id": "p_frame",
            "name": "p_frame",
            "workspaceData": {
                "blocks": {
                    "def": {"id": "def", "type": "procedures_2_defnoreturn", "parent_id": "", "fields": {"NAME": "p_frame"}, "is_output": false},
                    "p_f": {"id": "p_f", "type": "procedures_2_stable_parameter", "parent_id": "def", "fields": {"param_name": "__nekocFrame"}, "is_output": true},
                    "lp": {"id": "lp", "type": "repeat_n_times", "parent_id": "def", "is_output": false},
                    "times": {"id": "times", "type": "math_number", "parent_id": "lp", "fields": {"NUM": "5"}, "is_output": true},
                    "s1": {"id": "s1", "type": "variables_set", "parent_id": "lp", "fields": {"variable": "__total"}, "is_output": false},
                    "it": {"id": "it", "type": "list_item", "parent_id": "s1", "fields": {"item": "any"}, "is_output": true},
                    "f1": {"id": "f1", "type": "procedures_2_parameter", "parent_id": "it", "fields": {"param_name": "__nekocFrame"}, "mutation": "<mutation id=\"p_f\"></mutation>", "is_output": true},
                    "i1": {"id": "i1", "type": "math_number", "parent_id": "it", "fields": {"NUM": "1"}, "is_output": true},
                    "wr": {"id": "wr", "type": "replace_list_item", "parent_id": "s1", "fields": {"item": "any"}, "is_output": false},
                    "f2": {"id": "f2", "type": "procedures_2_parameter", "parent_id": "wr", "fields": {"param_name": "__nekocFrame"}, "mutation": "<mutation id=\"p_f\"></mutation>", "is_output": true},
                    "i2": {"id": "i2", "type": "math_number", "parent_id": "wr", "fields": {"NUM": "2"}, "is_output": true},
                    "v2": {"id": "v2", "type": "math_number", "parent_id": "wr", "fields": {"NUM": "9"}, "is_output": true}
                },
                "connections": {
                    "def": {"p_f": input("PARAMS1"), "lp": statement("STACK")},
                    "lp": {"times": input("times"), "s1": statement("DO")},
                    "s1": {"it": input("value"), "wr": {"type": "next"}},
                    "it": {"f1": input("list"), "i1": input("list_index")},
                    "wr": {"f2": input("list"), "i2": input("list_index"), "v2": input("list_item_value")}
                }
            }
        }]);
        assert_eq!(hoist::hoist_warp_reads(&mut frame_hoist), 1);
    }
}
