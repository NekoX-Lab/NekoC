//! 性能退化器（`--pessimize`）：每条语句前插入无用的全局写入，结构不乱、原语句都还在。
use nekoc::mir::Graph;
use nekoc::mir::pessimize::{TAX_VARIABLE, pessimize_report};
use serde_json::{Value, json};

fn block(id: &str, parent: &str, kind: &str, fields: Value, output: bool) -> (String, Value) {
    (
        id.into(),
        json!({"id": id, "type": kind, "parent_id": parent, "fields": fields, "is_output": output}),
    )
}

fn num(id: &str, parent: &str, n: &str) -> (String, Value) {
    block(id, parent, "math_number", json!({"NUM": n}), true)
}

/// 帽子 → if (1 < 2) { x = 1 } else { x = 0 } → y = 1
fn workspace() -> Value {
    let blocks: serde_json::Map<String, Value> = [
        block("hat", "", "on_running_group_activated", json!({}), false),
        block("if", "hat", "controls_if", json!({}), false),
        block("cmp", "if", "logic_compare", json!({"OP": "LT"}), true),
        num("c1", "cmp", "1"),
        num("c2", "cmp", "2"),
        block(
            "setx",
            "if",
            "variables_set",
            json!({"variable": "x"}),
            false,
        ),
        num("one_x", "setx", "1"),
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
        num("one_y", "sety", "1"),
    ]
    .into_iter()
    .collect();
    let value = |name: &str| json!({"type": "input", "input_name": name, "input_type": "value"});
    let stmt = |name: &str| json!({"type": "input", "input_name": name, "input_type": "statement"});
    json!({
        "blocks": blocks,
        "connections": {
            "hat": {"if": {"type": "next"}},
            "if": {"cmp": value("IF0"), "setx": stmt("DO0"), "setx0": stmt("ELSE"), "sety": {"type": "next"}},
            "cmp": {"c1": value("A"), "c2": value("B")},
            "setx": {"one_x": value("value")},
            "setx0": {"zero": value("value")},
            "sety": {"one_y": value("value")},
        },
    })
}

fn is_tax(graph: &Graph, id: &str) -> bool {
    graph.kind(id) == "variables_set" && graph.field(id, "variable") == TAX_VARIABLE
}

/// 从 `first` 沿 next 走，跳过的退化写入数和遇到的第一个原积木。
fn skip_tax(graph: &Graph, first: &str) -> (usize, String) {
    let mut id = first.to_owned();
    let mut count = 0;
    while is_tax(graph, &id) {
        let value = graph.input(&id, "value").expect("tax write has a value");
        assert_eq!(graph.kind(value), "math_number");
        count += 1;
        id = graph.next(&id).expect("tax chain continues").to_owned();
    }
    (count, id)
}

#[test]
fn every_statement_gets_level_tax_writes_before_it() {
    let mut report = json!({"workspaceData": workspace(), "initialValues": {}});
    let before = Graph::lift(&report["workspaceData"]).unwrap().len();

    assert_eq!(pessimize_report(&mut report, 3), 4 * 3);
    assert_eq!(report["optimization"]["pessimized"], 12);

    let graph = Graph::lift(&report["workspaceData"]).unwrap();
    // 每次写入是一个赋值积木加一个数字积木。
    assert_eq!(graph.len(), before + 12 * 2);
    assert_eq!(graph.roots(), vec!["hat".to_owned()]);

    let (n, first) = skip_tax(&graph, graph.next("hat").unwrap());
    assert_eq!((n, first.as_str()), (3, "if"));
    let (n, first) = skip_tax(&graph, graph.statement("if", "DO0").unwrap());
    assert_eq!((n, first.as_str()), (3, "setx"));
    let (n, first) = skip_tax(&graph, graph.statement("if", "ELSE").unwrap());
    assert_eq!((n, first.as_str()), (3, "setx0"));
    let (n, first) = skip_tax(&graph, graph.next("if").unwrap());
    assert_eq!((n, first.as_str()), (3, "sety"));

    // 表达式不受影响。
    assert_eq!(graph.input("if", "IF0"), Some("cmp"));
    assert_eq!(graph.input("setx", "value"), Some("one_x"));
}

#[test]
fn level_zero_leaves_the_report_unchanged() {
    let mut report = json!({"workspaceData": workspace()});
    let original = report.clone();
    assert_eq!(pessimize_report(&mut report, 0), 0);
    assert_eq!(report, original);
}
