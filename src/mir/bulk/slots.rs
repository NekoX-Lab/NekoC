//! Replace fixed, in-bounds array slots with script variables for a counted
//! warp loop. The array itself remains live and is updated at the loop exit.
use super::{Graph, Workspace, block, count_and_index, number, subtree, waits_for_setup};
use crate::mir::{Slot, effects::is_pure_expr_kind};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Position {
    Index(u32),
    Last,
    Length,
}

#[derive(Default)]
struct Accesses {
    reads: Vec<String>,
    writes: Vec<String>,
}

#[derive(Default)]
pub(super) struct Plan {
    array: String,
    // Compound assignment saves the receiver before evaluating the RHS.
    // Only remove this capture when all its uses are rewritten below.
    captures: BTreeMap<String, String>,
    receivers: HashSet<String>,
    slots: BTreeMap<Position, Accesses>,
}

impl Plan {
    pub(super) fn len(&self) -> usize {
        self.slots.len()
    }

    fn bind(&mut self, g: &Graph, receiver: &str) -> Option<()> {
        if g.kind(receiver) != "variables_get" {
            return None;
        }
        let name = g.field(receiver, "variable");
        if name.is_empty() || name.starts_with('{') {
            return None;
        }
        if self.array.is_empty() {
            if name.starts_with("__")
                && !name.strip_prefix("__nekoc_ts_").is_some_and(|suffix| {
                    suffix
                        .split_once('_')
                        .is_some_and(|(scope, _)| scope.parse::<u64>().is_ok())
                })
            {
                return None;
            }
            self.array = name.to_owned();
        }
        (name == self.array || self.captures.contains_key(name)).then_some(())
    }

    fn access(&mut self, g: &Graph, node: &str) -> Option<()> {
        let list = g.input(node, "list")?;
        self.bind(g, list)?;
        self.receivers.insert(list.to_owned());
        let slot = match (g.kind(node), g.field(node, "item")) {
            ("list_length", _) if g.edges(node).len() == 1 => Position::Length,
            ("list_item", "last") if g.edges(node).len() == 1 => Position::Last,
            (_, "any") => {
                let index = number(g, g.input(node, "list_index")?)?;
                if index == 0 {
                    return None;
                }
                Position::Index(index)
            }
            _ => return None,
        };
        let uses = self.slots.entry(slot).or_default();
        if g.kind(node) != "replace_list_item" {
            uses.reads.push(node.to_owned());
        } else {
            if !scalar_item(g, g.input(node, "list_item_value")?) {
                return None;
            }
            uses.writes.push(node.to_owned());
        }
        Some(())
    }

    // One literal initializer, no escaping alias, no shrink, and no other
    // observer even if the player suspends between warp iterations.
    pub(super) fn private(
        &self,
        workspaces: &[Workspace],
        idx: usize,
        root: &str,
        lp: &str,
    ) -> bool {
        let mut init = None;
        let owner: HashSet<_> = subtree(&workspaces[idx].graph, root).into_iter().collect();
        for (wi, ws) in workspaces.iter().enumerate() {
            let g = &ws.graph;
            for id in g.ids() {
                let name = g.field(&id, "variable");
                if let Some(set) = self.captures.get(name) {
                    if wi != idx || (set != &id && !self.receivers.contains(&id)) {
                        return false;
                    }
                } else if name == self.array {
                    if wi != idx {
                        return false;
                    }
                    if g.kind(&id) == "variables_set" {
                        if init.replace(id).is_some() {
                            return false;
                        }
                        continue;
                    }
                    if g.kind(&id) != "variables_get" || !owner.contains(&id) {
                        return false;
                    }
                    let Some(parent) = g
                        .block(&id)
                        .and_then(|b| b.get("parent_id"))
                        .and_then(|p| p.as_str())
                    else {
                        return false;
                    };
                    if self
                        .captures
                        .get(g.field(parent, "variable"))
                        .is_some_and(|set| set == parent)
                        && g.input(parent, "value") == Some(&id)
                    {
                        continue;
                    }
                    if g.input(parent, "list") != Some(&id) {
                        return false;
                    }
                    match g.kind(parent) {
                        "list_item" | "list_length" | "list_index_of" | "list_is_exist" => {}
                        "replace_list_item" | "list_append" | "list_insert_value"
                            if g.input(parent, "list_item_value")
                                .is_some_and(|v| scalar_item(g, v)) => {}
                        _ => return false,
                    }
                }
            }
        }
        let Some(init) = init else { return false };
        let g = &workspaces[idx].graph;
        let Some(value) = g.input(&init, "value") else {
            return false;
        };
        let size = g.edges(value).len();
        if g.kind(value) != "temporary_list"
            || self.slots.keys().any(|slot| match slot {
                Position::Index(index) => *index as usize > size,
                Position::Last => size == 0,
                Position::Length => false,
            })
            || !literal_items(g, value)
        {
            return false;
        }
        if owner.contains(&init) {
            // A local literal must dominate the loop along a statement
            // chain. In particular, reject an initializer in a sibling arm.
            let mut cursor = lp;
            let mut seen = HashSet::new();
            while seen.insert(cursor) {
                let Some(parent) = g
                    .block(cursor)
                    .and_then(|b| b.get("parent_id"))
                    .and_then(|p| p.as_str())
                else {
                    break;
                };
                if parent == init {
                    return g.next(parent) == Some(cursor);
                }
                cursor = parent;
            }
            false
        } else {
            !self.array.starts_with("__")
                && waits_for_setup(g, root)
                && g.roots().into_iter().any(|other| {
                    g.kind(&other) == "on_running_group_activated"
                        && super::fresh_setup(g, &other, &init)
                })
        }
    }
}

// Avoid changing the identity of a reference or reading a missing element
// earlier than the original program would. All literal slots start as scalars.
fn scalar_item(g: &Graph, value: &str) -> bool {
    matches!(
        g.kind(value),
        "math_number"
            | "math_arithmetic"
            | "math_modulo"
            | "math_round"
            | "math_function"
            | "math_trig"
            | "math_arc_trig"
            | "traverse_number_value"
            | "logic_compare"
            | "logic_boolean"
            | "logic_negate"
            | "text"
            | "text_join"
            | "text_length"
            | "list_length"
    )
}

pub(super) fn literal_items(g: &Graph, list: &str) -> bool {
    // Edges are keyed by block id, so ITEM10 can precede ITEM2.
    let mut seen = vec![false; g.edges(list).len()];
    g.edges(list).iter().all(|e| {
        let Slot::Input(s) = e.slot() else {
            return false;
        };
        let Some(index) = s.strip_prefix("ITEM").and_then(|i| i.parse::<usize>().ok()) else {
            return false;
        };
        index < seen.len()
            && !std::mem::replace(&mut seen[index], true)
            && matches!(g.kind(&e.child), "math_number" | "text" | "logic_boolean")
            && g.edges(&e.child).is_empty()
    })
}

pub(super) fn plan(g: &Graph, lp: &str) -> Option<Plan> {
    if count_and_index(g, lp)?.0 < 8 {
        return None;
    }
    let mut plan = Plan::default();
    let mut seen = HashSet::new();
    let mut next = g.statement(lp, "DO");
    while let Some(stmt) = next {
        if !seen.insert(stmt) {
            return None;
        }
        match g.kind(stmt) {
            "variables_set" => {
                let name = g.field(stmt, "variable");
                if name
                    .strip_prefix("__nekoc_ts_arrayTarget")
                    .is_some_and(|n| n.parse::<u32>().is_ok())
                {
                    let recv = g.input(stmt, "value")?;
                    plan.bind(g, recv)?;
                    if g.field(recv, "variable") != plan.array
                        || plan
                            .captures
                            .insert(name.to_owned(), stmt.to_owned())
                            .is_some()
                    {
                        return None;
                    }
                }
            }
            "change_variables" => {}
            "replace_list_item" => plan.access(g, stmt)?,
            _ => return None,
        }
        let mut inputs = Vec::new();
        for edge in g.edges(stmt) {
            match edge.slot() {
                Slot::Input(_) => inputs.push(edge.child.as_str()),
                Slot::Next => {}
                _ => return None,
            }
        }
        while let Some(node) = inputs.pop() {
            if !seen.insert(node) || !is_pure_expr_kind(g.kind(node)) {
                return None;
            }
            match g.kind(node) {
                "list_item" | "list_length" => plan.access(g, node)?,
                "list_index_of" | "list_is_exist" => return None,
                _ => {}
            }
            inputs.extend(g.edges(node).iter().map(|e| e.child.as_str()));
        }
        next = g.next(stmt);
    }
    // The last item may alias a numbered position. Never cache it separately
    // if this loop writes to the array. A replace cannot change its length.
    if plan.slots.contains_key(&Position::Last) && plan.slots.values().any(|a| !a.writes.is_empty())
    {
        return None;
    }
    (1..=8).contains(&plan.len()).then_some(plan)
}

fn local(g: &mut Graph, name: &str) -> String {
    block(
        g,
        json!({"type":"variables_get","is_output":true,"fields":{"variable":name}}),
    )
}

fn store(g: &mut Graph, name: &str, value: &str) -> String {
    let set = block(
        g,
        json!({"type":"variables_set","fields":{"variable":name}}),
    );
    g.connect_input(&set, value, "value");
    set
}

fn element(g: &mut Graph, array: &str, slot: Position, kind: &str) -> String {
    let spec = match slot {
        Position::Length => json!({"type":"list_length","is_output":true}),
        Position::Last => json!({"type":"list_item","fields":{"item":"last"},"is_output":true}),
        Position::Index(_) => {
            json!({"type":kind,"fields":{"item":"any"},"is_output":kind == "list_item"})
        }
    };
    let parent = block(g, spec);
    let list = local(g, array);
    g.connect_input(&parent, &list, "list");
    if let Position::Index(index) = slot {
        let pos = block(
            g,
            json!({"type":"math_number","is_output":true,"fields":{"NUM":index.to_string()}}),
        );
        g.connect_input(&parent, &pos, "list_index");
    }
    parent
}

pub(super) fn install(g: &mut Graph, lp: &str, plan: &Plan, names: &[String]) {
    for set in plan.captures.values() {
        g.splice_statement(set, None);
    }
    let mut last = lp.to_owned();
    for ((&slot, uses), var) in plan.slots.iter().zip(names) {
        let read = if uses.reads.is_empty() {
            // The loop always executes. No need to fetch a value that the
            // first iteration unconditionally overwrites.
            block(
                g,
                json!({"type":"math_number","is_output":true,"fields":{"NUM":"0"}}),
            )
        } else {
            element(g, &plan.array, slot, "list_item")
        };
        let init = store(g, var, &read);
        g.insert_before(lp, &init);
        for id in &uses.reads {
            g.replace_with_literal(id, "variables_get", json!({"variable":var}));
        }
        if uses.writes.is_empty() {
            continue;
        }
        for id in &uses.writes {
            let value = g.input(id, "list_item_value").unwrap().to_owned();
            g.detach(id, &value);
            let set = store(g, var, &value);
            g.splice_statement(id, Some(&set));
        }
        let write = element(g, &plan.array, slot, "replace_list_item");
        let value = local(g, var);
        g.connect_input(&write, &value, "list_item_value");
        g.insert_after(&last, &write);
        last = write;
    }
    g.remove_unreachable();
}
