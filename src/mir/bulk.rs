//! Batch list writes in KN. The player notifies the stage on every mutation
//! of a named list. Build a temporary list with `text_split` or a private
//! loop, then `list_copy` the result into the original list once. For small
//! sets of in-bounds array positions, keep the values in script variables.
mod buffer;
mod slots;

use super::Graph;
use super::cse::collect_used_names;
use super::effects::{is_direct_list_input, static_list_name};
use super::storage::{
    ExclusiveProcMap, Workspace, collect, collect_exclusive_procs, has_mirror_block,
    is_non_concurrent_hat, promotable_variables, subtree, write_back,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write;

// Bound both the work at compile time and the text added to the editor.
const MIN_ITEMS: u32 = 64;
const MAX_ITEMS: u32 = 16_384;
const TEXT_BUDGET: usize = 96 * 1024;

fn number(g: &Graph, id: &str) -> Option<u32> {
    if g.kind(id) != "math_number" {
        return None;
    }
    let field = g.block(id)?.get("fields")?.get("NUM")?;
    field
        .as_str()
        .and_then(|n| n.parse().ok())
        .or_else(|| field.as_u64()?.try_into().ok())
}

// Nonnegative integers keep every intermediate exact in JS, the KN decimal
// arithmetic helpers and the local VM. Never fold arbitrary user expressions.
enum Expr {
    Literal(u32),
    Index,
    Binary(fn(u32, u32) -> Option<u32>, Box<Expr>, Box<Expr>),
}

impl Expr {
    fn parse(g: &Graph, id: &str, index: &str, depth: usize) -> Option<Self> {
        if depth > 5 {
            return None;
        }
        match g.kind(id) {
            "math_number" => Some(Self::Literal(number(g, id)?)),
            "traverse_number_value" if !index.is_empty() && g.field(id, "TEXT") == index => {
                Some(Self::Index)
            }
            kind @ ("math_arithmetic" | "math_modulo") => {
                let op = match (kind, g.field(id, "type")) {
                    ("math_modulo", _) => u32::checked_rem,
                    (_, "add") => u32::checked_add,
                    (_, "multiply") => u32::checked_mul,
                    (_, "minus") => u32::checked_sub,
                    _ => return None,
                };
                let input =
                    |slot| Self::parse(g, g.input(id, slot)?, index, depth + 1).map(Box::new);
                Some(Self::Binary(op, input("A")?, input("B")?))
            }
            _ => None,
        }
    }

    fn at(&self, i: u32) -> Option<u32> {
        match self {
            Self::Literal(n) => Some(*n),
            Self::Index => Some(i),
            Self::Binary(op, a, b) => op(a.at(i)?, b.at(i)?),
        }
    }

    fn encode(&self, count: u32, budget: usize) -> Option<(String, &'static str)> {
        if let Self::Literal(digit @ 0..=9) = self {
            return Some((digit.to_string().repeat(count as usize), ""));
        }
        let mut text = String::new();
        let mut digits = true;
        for i in 0..count {
            let value = self.at(i)?;
            digits &= value < 10;
            if i > 0 {
                text.push(',');
            }
            write!(text, "{value}").ok()?;
            if !digits && text.len() > budget {
                return None;
            }
        }
        if digits {
            text.retain(|c| c != ',');
            return Some((text, ""));
        }
        Some((text, ","))
    }
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum Target {
    List(String),
    Variable(String),
}

struct Fill {
    target: Target,
    source: String,
    text: String,
    separator: &'static str,
}

fn count_and_index<'a>(g: &'a Graph, id: &str) -> Option<(u32, &'a str)> {
    match g.kind(id) {
        "repeat_n_times" => Some((number(g, g.input(id, "times")?)?, "")),
        "traverse_number" => {
            let param = g.input(id, "value")?;
            let name = g.field(param, "TEXT");
            if g.kind(param) != "traverse_number_param"
                || name.is_empty()
                || number(g, g.input(id, "from")?)? != 0
                || number(g, g.input(id, "by")?)? != 1
            {
                return None;
            }
            let count = number(g, g.input(id, "to")?)?.checked_add(1)?;
            Some((count, name))
        }
        _ => None,
    }
}

fn plan(g: &Graph, id: &str, mut budget: usize) -> Option<Vec<Fill>> {
    let (count, index) = count_and_index(g, id)?;
    if !(MIN_ITEMS..=MAX_ITEMS).contains(&count) {
        return None;
    }
    let mut targets = BTreeSet::new();
    let mut fills = Vec::new();
    let mut next = g.statement(id, "DO");
    while let Some(stmt) = next {
        if fills.len() >= 4 || (count as usize) > budget {
            return None;
        }
        let source = g.input(stmt, "list")?;
        let target = if let Some(list) = static_list_name(g, source) {
            Target::List(list.to_owned())
        } else if g.kind(source) == "variables_get" {
            Target::Variable(g.field(source, "variable").to_owned())
        } else {
            return None;
        };
        if !targets.insert(target.clone()) {
            return None;
        }
        match g.kind(stmt) {
            "list_append" => {}
            "replace_list_item" if g.field(stmt, "item") == "any" => {
                let pos = Expr::parse(g, g.input(stmt, "list_index")?, index, 0)?;
                if !(0..count).all(|i| pos.at(i) == Some(i + 1)) {
                    return None;
                }
            }
            _ => return None,
        }
        let value = Expr::parse(g, g.input(stmt, "list_item_value")?, index, 0)?;
        let (text, separator) = value.encode(count, budget)?;
        budget -= text.len();
        fills.push(Fill {
            target,
            source: source.to_owned(),
            text,
            separator,
        });
        next = g.next(stmt);
    }
    (!fills.is_empty()).then_some(fills)
}

// A top-level array literal may be in the frontend's separate startup
// script. Only admit the straight-line initializer, before the ready flag.
fn fresh_setup(g: &Graph, root: &str, target: &str) -> bool {
    let mut cursor = g.next(root);
    let mut found = false;
    let mut seen = HashSet::new();
    while let Some(stmt) = cursor {
        if !seen.insert(stmt) || g.kind(stmt) != "variables_set" {
            return false;
        }
        let Some(value) = g.input(stmt, "value") else {
            return false;
        };
        if g.field(stmt, "variable") == "__nekoc_ready" {
            if g.next(stmt).is_none() {
                return found && number(g, value) == Some(1);
            }
            if number(g, value) != Some(0) {
                return false;
            }
        } else if g.kind(value) != "temporary_list" || !slots::literal_items(g, value) {
            return false;
        }
        found |= stmt == target;
        cursor = g.next(stmt);
    }
    false
}

fn waits_for_setup(g: &Graph, root: &str) -> bool {
    let mut next = g.next(root);
    let mut seen = HashSet::new();
    while let Some(id) = next {
        if !seen.insert(id) {
            return false;
        }
        if g.kind(id) == "wait_until" {
            let Some(cond) = g.input(id, "condition") else {
                return false;
            };
            return g.kind(cond) == "logic_compare"
                && g.field(cond, "OP") == "EQ"
                && g.input(cond, "A").is_some_and(|a| {
                    g.kind(a) == "variables_get" && g.field(a, "variable") == "__nekoc_ready"
                })
                && g.input(cond, "B").and_then(|b| number(g, b)) == Some(1);
        }
        // The preceding sink pass can load private accumulators before the
        // startup barrier. A plain copy into a fresh shadow cannot skip it or
        // change the ready flag. Don't step over arbitrary user statements.
        let shadow_load = g.kind(id) == "variables_set"
            && id.starts_with("kn-sink-set-")
            && g.field(id, "variable").starts_with("__nekoc_ts_sink_")
            && g.input(id, "value")
                .is_some_and(|v| g.kind(v) == "variables_get" && g.edges(v).is_empty());
        if g.kind(id) != "script_variables" && !shadow_load {
            return false;
        }
        next = g.next(id);
    }
    false
}

// Even in warp a long loop can yield. Neither the partially built list
// nor its aliases may be observable from a different script.
fn private_to(
    workspaces: &[Workspace],
    owners: &ExclusiveProcMap,
    script: &(usize, String),
    target: &Target,
) -> bool {
    let (field, name) = match target {
        Target::List(name) => ("list", name),
        Target::Variable(name) => ("variable", name),
    };
    if name.is_empty() || name.starts_with("__") {
        return false;
    }
    let mut initialized = false;
    for (idx, ws) in workspaces.iter().enumerate() {
        let g = &ws.graph;
        let mut remaining: HashSet<_> = g
            .ids()
            .into_iter()
            .filter(|id| g.field(id, field) == name)
            .collect();
        if remaining.is_empty() {
            continue;
        }
        for root in g.roots() {
            let key = (idx, root.clone());
            let same_script = key == *script || owners.proc_to_owner.get(&key) == Some(script);
            for id in subtree(g, &root) {
                if !remaining.remove(&id) {
                    continue;
                }
                match target {
                    Target::Variable(_) if g.kind(&id) == "variables_set" => {
                        if initialized
                            || idx != script.0
                            || !is_non_concurrent_hat(g.kind(&root))
                            || !fresh_setup(g, &root, &id)
                            || !waits_for_setup(g, &script.1)
                        {
                            return false;
                        }
                        initialized = true;
                        continue;
                    }
                    Target::Variable(_) if g.kind(&id) != "variables_get" => return false,
                    Target::List(_) if static_list_name(g, &id).is_none() => return false,
                    _ => {}
                }
                if !same_script || !is_direct_list_input(g, &id) {
                    return false;
                }
            }
        }
        if !remaining.is_empty() {
            return false;
        }
    }
    matches!(target, Target::List(_)) || initialized
}

fn block(g: &mut Graph, value: Value) -> String {
    let id = g.fresh_id("kn-fill-");
    g.add_block(&id, value.as_object().unwrap().clone());
    id
}

fn target_read(g: &mut Graph, source: &str) -> String {
    let id = g.fresh_id("kn-fill-list-");
    g.add_block(&id, g.block(source).unwrap().clone());
    id
}

fn empty(g: &mut Graph, source: &str) -> String {
    let cmp = block(
        g,
        json!({"type":"logic_compare","fields":{"OP":"EQ"},"is_output":true}),
    );
    let len = block(g, json!({"type":"list_length","is_output":true}));
    let list = target_read(g, source);
    g.connect_input(&len, &list, "list");
    g.connect_input(&cmp, &len, "A");
    let zero = block(
        g,
        json!({"type":"math_number","fields":{"NUM":"0"},"is_output":true}),
    );
    g.connect_input(&cmp, &zero, "B");
    cmp
}

fn batch(g: &mut Graph, fill: &Fill) -> String {
    let copy = block(g, json!({"type":"list_copy"}));
    let split = block(g, json!({"type":"text_split","is_output":true}));
    for (name, value) in [
        ("TEXT_TO_SPLIT", fill.text.as_str()),
        ("SPLIT_TEXT", fill.separator),
    ] {
        let literal = block(
            g,
            json!({"type":"text","fields":{"TEXT":value},"is_output":true}),
        );
        g.connect_input(&split, &literal, name);
    }
    let list = target_read(g, &fill.source);
    g.connect_input(&copy, &split, "list");
    g.connect_input(&copy, &list, "target_list");
    copy
}

fn install(g: &mut Graph, id: &str, fills: &[Fill]) {
    let (parent, _) = g.incoming(id).unwrap();
    let guard = block(
        g,
        json!({"type":"controls_if","mutation":
        "<mutation xmlns=\"http://www.w3.org/1999/xhtml\" else=\"1\"></mutation>"}),
    );
    g.redirect(&parent, id, &guard);
    if let Some(next) = g.next(id).map(str::to_owned) {
        g.detach(id, &next);
        g.insert_after(&guard, &next);
    }
    g.insert_first(&guard, "ELSE", id);
    let mut condition = empty(g, &fills[0].source);
    for fill in &fills[1..] {
        let and = block(
            g,
            json!({"type":"logic_operation","fields":{"type":"and"},"is_output":true}),
        );
        let other = empty(g, &fill.source);
        g.connect_input(&and, &condition, "A");
        g.connect_input(&and, &other, "B");
        condition = and;
    }
    g.connect_input(&guard, &condition, "IF0");
    for fill in fills.iter().rev() {
        let copy = batch(g, fill);
        g.insert_first(&guard, "DO0", &copy);
    }
}

/// Count precomputed loops, dynamic buffers and scalarized array positions.
pub fn batch_list_writes(report: &mut Value) -> (usize, usize, usize) {
    let mut workspaces = Vec::new();
    collect(report, false, &mut workspaces);
    if has_mirror_block(&workspaces)
        || workspaces.iter().any(|ws| {
            ws.graph
                .ids()
                .iter()
                .any(|id| matches!(ws.graph.kind(id), "tell" | "sync_tell"))
        })
    {
        return (0, 0, 0);
    }
    let mut owners = None;
    let mut plans = Vec::new();
    let mut buffers = Vec::new();
    let mut buffer_count = 0;
    let mut fixed = Vec::new();
    let mut slot_count = 0;
    let mut budget = TEXT_BUDGET;
    // Check each destination once even if several loops fill the same list.
    let mut private = std::collections::BTreeMap::new();
    for (idx, ws) in workspaces.iter().enumerate() {
        let g = &ws.graph;
        for root in g.roots() {
            if !ws.procedure && !is_non_concurrent_hat(g.kind(&root)) {
                continue;
            }
            let key = (idx, root.clone());
            for warp in subtree(g, &root) {
                if g.kind(&warp) != "warp" {
                    continue;
                }
                let mut next = g.statement(&warp, "DO");
                let mut seen = HashSet::new();
                while let Some(id) = next {
                    if !seen.insert(id) {
                        break;
                    }
                    next = g.next(id);
                    if !matches!(g.kind(id), "repeat_n_times" | "traverse_number") {
                        continue;
                    }
                    let fills = if ws.procedure {
                        None
                    } else {
                        plan(g, id, budget)
                    };
                    let buffer = if fills.is_none() && buffer_count < 32 {
                        buffer::plan(g, id)
                    } else {
                        None
                    };
                    if fills.is_none() && buffer.is_none() {
                        if !ws.procedure
                            && slot_count < 32
                            && let Some(p) = slots::plan(g, id)
                            && slot_count + p.len() <= 32
                            && p.private(&workspaces, idx, &root, id)
                        {
                            slot_count += p.len();
                            fixed.push((idx, id.to_owned(), p));
                        }
                        continue;
                    }
                    let owners = owners.get_or_insert_with(|| collect_exclusive_procs(&workspaces));
                    let script = if ws.procedure {
                        let Some(owner) = owners.proc_to_owner.get(&key) else {
                            continue;
                        };
                        owner
                    } else {
                        &key
                    };
                    let mut allowed = |target: &Target| {
                        *private
                            .entry((script.clone(), target.clone()))
                            .or_insert_with(|| private_to(&workspaces, owners, script, target))
                    };
                    if let Some(fills) = fills
                        && fills.iter().all(|f| allowed(&f.target))
                    {
                        budget -= fills.iter().map(|f| f.text.len()).sum::<usize>();
                        plans.push((idx, id.to_owned(), fills));
                    } else if let Some(group) = buffer
                        && buffer_count + group.len() <= 32
                        && group.iter().all(|b| allowed(&Target::List(b.name.clone())))
                    {
                        buffer_count += group.len();
                        buffers.push((idx, id.to_owned(), group));
                    }
                }
            }
        }
    }
    for (idx, id, fills) in &plans {
        install(&mut workspaces[*idx].graph, id, fills);
    }
    if !buffers.is_empty() || !fixed.is_empty() {
        let initial: BTreeSet<_> = report
            .get("initialValues")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|m| m.keys().cloned())
            .collect();
        let mut names = collect_used_names(&initial, &workspaces);
        let mut fresh = (0..)
            .map(|n| format!("__nekoc_ts_buffer_{n}"))
            .filter(|n| names.insert(n.clone()));
        let mut temps = Vec::new();
        for (idx, id, group) in &buffers {
            let vars: Vec<_> = fresh.by_ref().take(group.len()).collect();
            buffer::install(&mut workspaces[*idx].graph, id, group, &vars);
            temps.extend(vars);
        }
        let mut fresh = (0..)
            .map(|n| format!("__nekoc_ts_slot_{n}"))
            .filter(|n| names.insert(n.clone()));
        for (idx, id, plan) in &fixed {
            let vars: Vec<_> = fresh.by_ref().take(plan.len()).collect();
            slots::install(&mut workspaces[*idx].graph, id, plan, &vars);
            temps.extend(vars);
        }
        // A global variable assignment can copy a list. The fallback must
        // keep the original by reference, so require script storage.
        let promoted = promotable_variables(&initial, &workspaces);
        if !temps.iter().all(|name| promoted.contains(name)) {
            // Static fills need no temporaries. Retain their benefit even
            // when another loop cannot use script storage.
            if !plans.is_empty() {
                workspaces.clear();
                collect(report, false, &mut workspaces);
                for (idx, id, fills) in &plans {
                    install(&mut workspaces[*idx].graph, id, fills);
                }
                write_back(report, &mut workspaces.iter_mut());
            }
            return (plans.len(), 0, 0);
        }
    }
    if !plans.is_empty() || !buffers.is_empty() || !fixed.is_empty() {
        write_back(report, &mut workspaces.iter_mut());
    }
    (plans.len(), buffer_count, slot_count)
}
