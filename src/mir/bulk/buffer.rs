//! Keep per-iteration mutations off the stage. A KN list copy preserves the
//! destination list's identity, but clones its elements. Only copy scalars.
use super::{Graph, MAX_ITEMS, block, count_and_index, empty, static_list_name, target_read};
use crate::mir::{Slot, effects::is_pure_expr_kind};
use serde_json::json;
use std::collections::HashSet;

pub(super) struct Buffer {
    pub(super) name: String,
    accesses: Vec<String>,
    cleared: bool,
}

// Track scalars assigned earlier in this iteration, e.g. a dot product
// accumulated with change_variables and appended at the end of each row.
fn scalar(g: &Graph, id: &str, assigned: &HashSet<&str>) -> bool {
    match g.kind(id) {
        "variables_get" => assigned.contains(g.field(id, "variable")),
        "math_number"
        | "math_arithmetic"
        | "math_modulo"
        | "math_round"
        | "math_function"
        | "math_trig"
        | "math_arc_trig"
        | "math_number_property"
        | "divisible_by"
        | "logic_compare"
        | "logic_negate"
        | "logic_boolean"
        | "text"
        | "text_join"
        | "text_length"
        | "text_select"
        | "text_contain"
        | "traverse_number_value"
        | "list_length"
        | "list_index_of"
        | "list_is_exist" => true,
        _ => false,
    }
}

#[derive(Default)]
struct Scan<'a> {
    target: Option<&'a str>,
    seen: HashSet<&'a str>,
    inputs: Vec<&'a str>,
}

impl<'a> Scan<'a> {
    // Scan both arms even when one has no write: an observer or a wait in
    // the other arm also disqualifies the loop. Return whether every path
    // mutates the list, so a never-taken append cannot cause a new copy.
    fn chain(
        &mut self,
        g: &'a Graph,
        mut cursor: Option<&'a str>,
        assigned: &mut HashSet<&'a str>,
        depth: usize,
    ) -> Option<bool> {
        if depth > 8 {
            return None;
        }
        let mut writes = false;
        while let Some(stmt) = cursor {
            if !self.seen.insert(stmt) {
                return None;
            }
            let kind = g.kind(stmt);
            match kind {
                "variables_set" | "change_variables" => {
                    let name = g.field(stmt, "variable");
                    if name.is_empty() {
                        return None;
                    }
                    if scalar(g, g.input(stmt, "value")?, assigned)
                        && (kind == "variables_set" || assigned.contains(name))
                    {
                        assigned.insert(name);
                    } else {
                        assigned.remove(name);
                    }
                }
                "list_append" | "replace_list_item" => {
                    let name = static_list_name(g, g.input(stmt, "list")?)?;
                    if self.target.is_some_and(|prev| prev != name)
                        || !scalar(g, g.input(stmt, "list_item_value")?, assigned)
                    {
                        return None;
                    }
                    self.target = Some(name);
                    writes = true;
                }
                "controls_if" => {
                    g.input(stmt, "IF0")?;
                    let mut other = assigned.clone();
                    let yes = self.chain(g, g.statement(stmt, "DO0"), assigned, depth + 1)?;
                    let no = self.chain(g, g.statement(stmt, "ELSE"), &mut other, depth + 1)?;
                    // A missing ELSE leaves the incoming facts unchanged.
                    assigned.retain(|var| other.contains(var));
                    writes |= yes && no;
                }
                _ => return None,
            }
            for edge in g.edges(stmt) {
                match edge.slot() {
                    Slot::Input(slot) if kind != "controls_if" || slot == "IF0" => {
                        self.inputs.push(edge.child.as_str());
                    }
                    Slot::Statement(slot)
                        if kind == "controls_if" && matches!(slot.as_str(), "DO0" | "ELSE") => {}
                    Slot::Next => {}
                    _ => return None,
                }
            }
            cursor = g.next(stmt);
        }
        Some(writes)
    }
}

/// Only counted loops with one named destination and no calls, yields or
/// early exits. Redirect reads in conditions as well as in the loop body.
pub(super) fn plan(g: &Graph, id: &str) -> Option<Buffer> {
    let (count, _) = count_and_index(g, id)?;
    if !(16..=MAX_ITEMS).contains(&count) {
        return None;
    }
    let mut scan = Scan::default();
    if !scan.chain(g, g.statement(id, "DO"), &mut HashSet::new(), 0)? {
        return None;
    }
    let name = scan.target?;
    let mut accesses = Vec::new();
    while let Some(node) = scan.inputs.pop() {
        if !scan.seen.insert(node) || !is_pure_expr_kind(g.kind(node)) {
            return None;
        }
        if static_list_name(g, node) == Some(name) {
            accesses.push(node.to_owned());
        }
        scan.inputs
            .extend(g.edges(node).iter().map(|e| e.child.as_str()));
    }
    let (prev, _) = g.incoming(id)?;
    let cleared = g.next(&prev) == Some(id)
        && g.kind(&prev) == "delete_list_item"
        && g.field(&prev, "item") == "all"
        && g.input(&prev, "list").and_then(|n| static_list_name(g, n)) == Some(name);
    (!accesses.is_empty()).then(|| Buffer {
        name: name.to_owned(),
        accesses,
        cleared,
    })
}

fn assign(g: &mut Graph, var: &str, value: &str) -> String {
    let set = block(g, json!({"type":"variables_set","fields":{"variable":var}}));
    g.connect_input(&set, value, "value");
    set
}

fn when(g: &mut Graph, condition: &str, body: &str) -> String {
    let guard = block(g, json!({"type":"controls_if"}));
    g.connect_input(&guard, condition, "IF0");
    g.insert_first(&guard, "DO0", body);
    guard
}

pub(super) fn install(g: &mut Graph, id: &str, plan: &Buffer, var: &str) {
    let source = &plan.accesses[0];
    let fresh = block(
        g,
        json!({"type":"temporary_list","is_output":true,
        "mutation":"<mutation xmlns=\"http://www.w3.org/1999/xhtml\" items=\"0\"></mutation>"}),
    );
    let init = assign(g, var, &fresh);
    g.insert_before(id, &init);
    let copy = block(g, json!({"type":"list_copy"}));
    let read = block(
        g,
        json!({"type":"variables_get","fields":{"variable":var},"is_output":true}),
    );
    let dest = target_read(g, source);
    g.connect_input(&copy, &read, "list");
    g.connect_input(&copy, &dest, "target_list");
    let finish = if plan.cleared {
        copy
    } else {
        // A persisted list may contain references. Keep the original object
        // on that path and never deep-copy it, even for a single write.
        let is_empty = empty(g, source);
        let nonempty = block(g, json!({"type":"logic_negate","is_output":true}));
        g.connect_input(&nonempty, &is_empty, "logic");
        let original = block(
            g,
            json!({"type":"list_get","is_output":true,"fields":{"list":plan.name}}),
        );
        let alias = assign(g, var, &original);
        let fallback = when(g, &nonempty, &alias);
        g.insert_before(id, &fallback);
        // Append and replace never shrink a list. An empty destination here
        // means we used the fresh buffer throughout the loop.
        let is_empty = empty(g, source);
        when(g, &is_empty, &copy)
    };
    g.insert_after(id, &finish);
    let zero = block(
        g,
        json!({"type":"math_number","fields":{"NUM":"0"},"is_output":true}),
    );
    let release = assign(g, var, &zero);
    g.insert_after(&finish, &release);
    for node in &plan.accesses {
        g.replace_with_literal(node, "variables_get", json!({"variable":var}));
        g.blocks.get_mut(node).unwrap().remove("is_shadow");
    }
}
