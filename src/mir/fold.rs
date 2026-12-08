//! 常量折叠：算术、比较、逻辑运算，以及条件为常量的 `if`。
//!
//! 只在两边都是字面量、结果在两个运行时里都确定时才折叠。NaN、无穷和除零
//! 留给运行时处理（它们也没法写成 JSON 数字）。
use super::{Graph, Slot, Stats};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
enum Literal {
    Num(f64),
    Bool(bool),
    Text(String),
}

fn literal(graph: &Graph, id: &str) -> Option<Literal> {
    match graph.kind(id) {
        "math_number" => {
            let value = graph.block(id)?.get("fields")?.get("NUM")?;
            let n = value
                .as_f64()
                .or_else(|| value.as_str()?.trim().parse().ok())?;
            n.is_finite().then_some(Literal::Num(n))
        }
        "logic_boolean" => match graph.field(id, "BOOL").to_ascii_lowercase().as_str() {
            "true" => Some(Literal::Bool(true)),
            "false" => Some(Literal::Bool(false)),
            _ => None,
        },
        "text" => graph
            .block(id)?
            .get("fields")?
            .get("TEXT")?
            .as_str()
            .map(|s| Literal::Text(s.to_owned())),
        _ => None,
    }
}

fn arithmetic(op: &str, a: f64, b: f64) -> Option<f64> {
    let result = match op {
        "add" => a + b,
        "minus" | "subtract" => a - b,
        "multiply" => a * b,
        "divide" if b != 0.0 => a / b,
        "mod" if b != 0.0 => a % b,
        "power" => a.powf(b),
        _ => return None,
    };
    result.is_finite().then_some(result)
}

fn compare(op: &str, a: f64, b: f64) -> Option<bool> {
    Some(match op {
        "EQ" => a == b,
        "NEQ" => a != b,
        "LT" => a < b,
        "LTE" => a <= b,
        "GT" => a > b,
        "GTE" => a >= b,
        _ => return None,
    })
}

fn compare_text(op: &str, a: &str, b: &str) -> Option<bool> {
    // 不把数字字符串转成数字。官方运行时按 UTF-16 码元排序，engine.rs 按字节排序，
    // 两者只在 ASCII 范围内必然一致，所以大小比较只折叠纯 ASCII 文本。
    let ord = || a.cmp(b);
    match op {
        "EQ" => return Some(a == b),
        "NEQ" => return Some(a != b),
        _ if !(a.is_ascii() && b.is_ascii()) => return None,
        _ => {}
    }
    Some(match op {
        "LT" => ord().is_lt(),
        "LTE" => ord().is_le(),
        "GT" => ord().is_gt(),
        "GTE" => ord().is_ge(),
        _ => return None,
    })
}

fn compare_bool(op: &str, a: bool, b: bool) -> Option<bool> {
    Some(match op {
        "EQ" => a == b,
        "NEQ" => a != b,
        _ => return None,
    })
}

/// 一定产生数字的积木；`x * 1` 只有在 x 本来就是数字时才能化简成 x。
fn numeric_reporter(graph: &Graph, id: &str) -> bool {
    matches!(
        graph.kind(id),
        "math_number"
            | "math_arithmetic"
            | "math_modulo"
            | "math_round"
            | "math_function"
            | "math_trig"
            | "math_arc_trig"
            | "math_trig_rad"
    )
}

fn set_number(graph: &mut Graph, id: &str, n: f64) {
    graph.replace_with_literal(id, "math_number", json!({"NUM": n.to_string()}));
}

fn set_bool(graph: &mut Graph, id: &str, b: bool) {
    graph.replace_with_literal(
        id,
        "logic_boolean",
        json!({"BOOL": if b { "true" } else { "false" }}),
    );
}

fn set_text(graph: &mut Graph, id: &str, text: &str) {
    graph.replace_with_literal(id, "text", json!({"TEXT": text}));
}

/// 用操作数 `keep` 顶替表达式 `id`：保留 id（父边、源码位置不变），接管 keep 的内容和子边。
fn adopt(graph: &mut Graph, id: &str, keep: &str) {
    let Some(mut replacement) = graph.block(keep).cloned() else {
        return;
    };
    let original = graph.block(id).cloned().unwrap_or_default();
    replacement.insert("id".into(), json!(id));
    if let Some(parent) = original.get("parent_id") {
        replacement.insert("parent_id".into(), parent.clone());
    }
    if let Some(location) = original.get("location") {
        replacement.insert("location".into(), location.clone());
    }
    let children = graph.edges.remove(keep).unwrap_or_default();
    graph.blocks.remove(keep);
    graph.edges.remove(id);
    for edge in &children {
        if let Some(block) = graph.blocks.get_mut(&edge.child) {
            block.insert("parent_id".into(), json!(id));
        }
    }
    if !children.is_empty() {
        if !graph.edge_order.iter().any(|p| p == id) {
            graph.edge_order.push(id.to_owned());
        }
        graph.edges.insert(id.to_owned(), children);
    }
    graph.blocks.insert(id.to_owned(), replacement);
}

fn fold_expression(graph: &mut Graph, id: &str, stats: &mut Stats) -> bool {
    let operands = |name: &str| graph.input(id, name).map(str::to_owned);
    match graph.kind(id) {
        "math_arithmetic" => {
            let (Some(a), Some(b)) = (operands("A"), operands("B")) else {
                return false;
            };
            let op = graph.field(id, "type").to_owned();
            if let (Some(Literal::Num(x)), Some(Literal::Num(y))) =
                (literal(graph, &a), literal(graph, &b))
                && let Some(n) = arithmetic(&op, x, y)
            {
                set_number(graph, id, n);
                stats.constant_folded += 1;
                return true;
            }
            // x * 0、x ** 0 仍要求值 x（副作用、报错、NaN）；x + 0 对 -0 也不是恒等。
            let one = |v: &str| literal(graph, v) == Some(Literal::Num(1.0));
            let keep = match op.as_str() {
                "multiply" if one(&a) && numeric_reporter(graph, &b) => Some(b),
                "multiply" | "divide" | "power" if one(&b) && numeric_reporter(graph, &a) => {
                    Some(a)
                }
                _ => None,
            };
            if let Some(keep) = keep {
                adopt(graph, id, &keep);
                stats.simplified += 1;
                stats.dead_removed += 1;
                return true;
            }
            false
        }
        "logic_compare" => {
            let (Some(a), Some(b)) = (operands("A"), operands("B")) else {
                return false;
            };
            let op = graph.field(id, "OP");
            let result = match (literal(graph, &a), literal(graph, &b)) {
                (Some(Literal::Num(x)), Some(Literal::Num(y))) => compare(op, x, y),
                (Some(Literal::Text(x)), Some(Literal::Text(y))) => compare_text(op, &x, &y),
                (Some(Literal::Bool(x)), Some(Literal::Bool(y))) => compare_bool(op, x, y),
                _ => None,
            };
            let Some(result) = result else {
                return false;
            };
            set_bool(graph, id, result);
            stats.constant_folded += 1;
            true
        }
        "text_join" => {
            let mut parts: Vec<(usize, String)> = Vec::new();
            for edge in graph.edges(id) {
                let Slot::Input(name) = edge.slot() else {
                    return false;
                };
                let Some(idx) = name
                    .strip_prefix("ADD")
                    .and_then(|s| s.parse::<usize>().ok())
                else {
                    return false;
                };
                let part = match literal(graph, &edge.child) {
                    Some(Literal::Text(s)) => s,
                    Some(Literal::Num(n)) => ryu_js::Buffer::new().format(n).to_owned(),
                    Some(Literal::Bool(b)) => if b { "true" } else { "false" }.to_owned(),
                    None => return false,
                };
                parts.push((idx, part));
            }
            if parts.is_empty() {
                return false;
            }
            parts.sort_by_key(|(idx, _)| *idx);
            if !parts
                .iter()
                .enumerate()
                .all(|(expected, (idx, _))| *idx == expected)
            {
                return false;
            }
            if let Some(items_attr) = graph
                .block(id)
                .and_then(|b| b.get("mutation"))
                .and_then(Value::as_str)
                .and_then(|m| m.split("items=\"").nth(1))
                .and_then(|rest| rest.split('"').next())
                .and_then(|n| n.parse::<usize>().ok())
                && items_attr != parts.len()
            {
                return false;
            }
            let joined: String = parts.into_iter().map(|(_, s)| s).collect();
            set_text(graph, id, &joined);
            stats.constant_folded += 1;
            true
        }
        "logic_operation" => {
            let (Some(a), Some(b)) = (operands("A"), operands("B")) else {
                return false;
            };
            let (Some(Literal::Bool(x)), Some(Literal::Bool(y))) =
                (literal(graph, &a), literal(graph, &b))
            else {
                return false;
            };
            let result = match graph.field(id, "type") {
                "and" => x && y,
                "or" => x || y,
                _ => return false,
            };
            set_bool(graph, id, result);
            stats.constant_folded += 1;
            true
        }
        "logic_negate" => {
            let Some(Literal::Bool(x)) = operands("logic").and_then(|v| literal(graph, &v)) else {
                return false;
            };
            set_bool(graph, id, !x);
            stats.constant_folded += 1;
            true
        }
        _ => false,
    }
}

/// 条件为常量的单分支 if / if-else：换成被选中的分支（可能为空）。
fn fold_if(graph: &mut Graph, id: &str, stats: &mut Stats) -> bool {
    if graph.kind(id) != "controls_if" {
        return false;
    }
    let mutation = graph
        .block(id)
        .and_then(|b| b.get("mutation"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if mutation.contains("elseif") {
        return false;
    }
    // 只认 IF0 / DO0 / ELSE / next，有别的槽就不动。
    let known = graph.edges(id).iter().all(|e| match e.slot() {
        Slot::Next => true,
        Slot::Input(name) => name == "IF0",
        Slot::Statement(name) => name == "DO0" || name == "ELSE",
        Slot::Unknown => false,
    });
    let Some(Literal::Bool(condition)) = graph.input(id, "IF0").and_then(|c| literal(graph, c))
    else {
        return false;
    };
    if !known {
        return false;
    }
    let body = graph
        .statement(id, if condition { "DO0" } else { "ELSE" })
        .map(str::to_owned);
    // Kitten N 的 dispose_clone、restart 没有 next 接口：分支以它们结尾时，if 后面的
    // 语句接不上去（原角色删除克隆后还会继续执行 if 之后的代码），保持原样。
    if let Some(first) = &body
        && graph.next(id).is_some()
        && matches!(
            graph.kind(&graph.chain_last(first)),
            "dispose_clone" | "restart"
        )
    {
        return false;
    }
    if !graph.splice_statement(id, body.as_deref()) {
        return false;
    }
    stats.simplified += 1;
    true
}

/// 反复折叠直到不再变化。
pub fn run(graph: &mut Graph) -> Stats {
    let mut stats = Stats::default();
    loop {
        let mut changed = false;
        for id in graph.ids() {
            if graph.block(&id).is_none() {
                continue;
            }
            changed |= fold_expression(graph, &id, &mut stats);
            changed |= fold_if(graph, &id, &mut stats);
        }
        if !changed {
            break;
        }
    }
    stats
}
