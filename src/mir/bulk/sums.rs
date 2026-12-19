//! Evaluate bounded, independent local reductions before constant propagation.
//! Keep the original order, checking every intermediate with the fill evaluator.
use super::{Expr, Graph, SCALE, collect, iterations, subtree, write_back};
use crate::mir::Slot;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

// Bound compilation work across the whole project, including rejected plans.
const UPDATE_BUDGET: usize = 131_072;

fn local(name: &str) -> bool {
    name.strip_prefix("__nekoc_ts_")
        .and_then(|s| s.split_once('_'))
        .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

fn literal(g: &Graph, id: &str) -> Option<i64> {
    match Expr::parse(g, id, "", 0)? {
        Expr::Literal(units) => Some(units),
        _ => None,
    }
}

fn update<'a>(g: &'a Graph, id: &str, cursor: &str) -> Option<(&'a str, bool, Expr)> {
    let target = g.field(id, "variable");
    if !local(target) || g.edges(id).len() != 1 + usize::from(g.next(id).is_some()) {
        return None;
    }
    let value = g.input(id, "value")?;
    let (subtract, expr) = match g.kind(id) {
        "change_variables" => match g.field(id, "method") {
            "increase" => (false, value),
            "decrease" => (true, value),
            _ => return None,
        },
        "variables_set" if g.kind(value) == "math_arithmetic" => {
            let old = g.input(value, "A")?;
            if g.kind(old) != "variables_get" || g.field(old, "variable") != target {
                return None;
            }
            let subtract = match g.field(value, "type") {
                "add" => false,
                "minus" => true,
                _ => return None,
            };
            (subtract, g.input(value, "B")?)
        }
        _ => return None,
    };
    Some((target, subtract, Expr::parse(g, expr, cursor, 0)?))
}

// All unobserved seeds are numeric literal assignments immediately preceding
// the loop. RHS expressions may use only literals and this loop's own cursor.
fn plan(
    g: &Graph,
    id: &str,
    seeds: &BTreeMap<String, String>,
    reads: &HashMap<&str, usize>,
    remaining: &mut usize,
) -> Option<Vec<(String, i64)>> {
    let range = iterations(g, id)?;
    let count = range.count as usize;
    if count < 8 || count > *remaining || seeds.is_empty() {
        return None;
    }
    let first = g.statement(id, "DO")?;
    if !range.index.is_empty() {
        if !local(range.index) {
            return None;
        }
        let uses = subtree(g, first)
            .iter()
            .filter(|b| g.kind(b) == "traverse_number_value" && g.field(b, "TEXT") == range.index)
            .count();
        if uses != reads.get(range.index).copied().unwrap_or(0) {
            return None;
        }
    }
    let mut values = BTreeMap::new();
    let mut ops = Vec::new();
    let mut next = Some(first);
    while let Some(stmt) = next {
        if ops.len() == 16 {
            return None;
        }
        let (name, subtract, expr) = update(g, stmt, range.index)?;
        let seed = seeds.get(name)?;
        values.entry(seed).or_insert(literal(g, seed)?);
        ops.push((seed, subtract, expr));
        next = g.next(stmt);
    }
    *remaining = remaining.checked_sub(ops.len() * count)?;
    for i in range.values() {
        for (seed, subtract, expr) in &ops {
            let delta = expr.at(i)?;
            let value = values.get_mut(seed)?;
            *value += if *subtract { -delta } else { delta };
            // The same bound as Expr::at, including fractional sums. No
            // reassociation, approximate division or late overflow recovery.
            if value.unsigned_abs() > u64::from(u32::MAX) * SCALE as u64 {
                return None;
            }
        }
    }
    Some(values.into_iter().map(|(k, v)| (k.clone(), v)).collect())
}

pub(crate) fn fold_local_sums(report: &mut Value) -> usize {
    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    // Long warp loops may yield. Another event or a clone must never see
    // a partial sum or a change in ordering relative to its own actions.
    let mut roots = workspaces
        .iter()
        .enumerate()
        .filter(|(_, w)| !w.procedure)
        .flat_map(|(idx, w)| w.graph.roots().into_iter().map(move |r| (idx, r)));
    let Some((idx, root)) = roots.next() else {
        return 0;
    };
    if roots.next().is_some() || workspaces[idx].graph.kind(&root) != "on_running_group_activated" {
        return 0;
    }
    let mut reads = HashMap::new();
    for ws in &workspaces {
        let g = &ws.graph;
        for id in g.ids() {
            match g.kind(&id) {
                "mirror" | "tell" | "sync_tell" => return 0,
                "traverse_number_value" => *reads.entry(g.field(&id, "TEXT")).or_default() += 1,
                _ => {}
            }
        }
    }
    let g = &workspaces[idx].graph;
    let mut remaining = UPDATE_BUDGET;
    let mut plans = Vec::new();
    for warp in subtree(g, &root) {
        if g.kind(&warp) != "warp" {
            continue;
        }
        let mut seeds = BTreeMap::new();
        let mut next = g.statement(&warp, "DO");
        let mut limit = g.len();
        while let Some(id) = next {
            if limit == 0 {
                return 0;
            }
            limit -= 1;
            next = g.next(id);
            let name = g.field(id, "variable");
            if g.kind(id) == "variables_set"
                && local(name)
                && report["initialValues"].get(name).is_none()
                && let Some(value) = g.input(id, "value")
                && g.kind(value) == "math_number"
                && g.edges(value).is_empty()
                && g.edges(id).iter().all(|e| match e.slot() {
                    Slot::Input(slot) => slot == "value",
                    Slot::Next => true,
                    _ => false,
                })
            {
                seeds.insert(name.to_owned(), value.to_owned());
            } else {
                if let Some(values) = plan(g, id, &seeds, &reads, &mut remaining) {
                    plans.push((id.to_owned(), values));
                }
                seeds.clear();
            }
        }
    }
    let g = &mut workspaces[idx].graph;
    let mut folded = 0;
    for (id, values) in plans {
        if !g.splice_statement(&id, None) {
            continue;
        }
        for (seed, units) in values {
            let num = (units as f64 / SCALE as f64).to_string();
            g.replace_with_literal(&seed, "math_number", json!({"NUM":num}));
        }
        folded += 1;
    }
    if folded > 0 {
        g.remove_unreachable();
        write_back(report, &mut workspaces.iter_mut());
    }
    folded
}
