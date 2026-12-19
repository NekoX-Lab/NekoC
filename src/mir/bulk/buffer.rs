//! Keep per-iteration mutations off the stage. A KN list copy preserves the
//! destination list's identity, but clones its elements. Only copy scalars.
use super::{Graph, MAX_ITEMS, block, count_and_index, empty, static_list_name, target_read};
use crate::mir::{Slot, effects::is_pure_expr_kind};
use serde_json::json;
use std::collections::HashSet;

const MAX_TARGETS: usize = 4;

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

// Both branches use the same destination numbers, even when they discover
// the lists in different orders. A missing ELSE keeps the incoming facts.
#[derive(Clone, Default)]
struct Facts<'a> {
    assigned: HashSet<&'a str>,
    written: [bool; MAX_TARGETS],
    growth: [u32; MAX_TARGETS],
}

impl Facts<'_> {
    fn join(&mut self, other: Self) {
        self.assigned.retain(|var| other.assigned.contains(var));
        for i in 0..MAX_TARGETS {
            self.written[i] &= other.written[i];
            self.growth[i] = self.growth[i].max(other.growth[i]);
        }
    }
}

#[derive(Default)]
struct Scan<'a> {
    targets: Vec<Buffer>,
    seen: HashSet<&'a str>,
    inputs: Vec<&'a str>,
}

impl<'a> Scan<'a> {
    fn target(&mut self, name: &str) -> Option<usize> {
        if let Some(i) = self.targets.iter().position(|b| b.name == name) {
            return Some(i);
        }
        let i = self.targets.len();
        if i == MAX_TARGETS {
            return None;
        }
        self.targets.push(Buffer {
            name: name.to_owned(),
            accesses: Vec::new(),
            cleared: false,
        });
        Some(i)
    }

    // Visit both arms even when one has no writes. A wait, unknown write
    // receiver or non-scalar value in either arm rules out the whole loop.
    fn chain(
        &mut self,
        g: &'a Graph,
        mut cursor: Option<&'a str>,
        facts: &mut Facts<'a>,
        depth: usize,
    ) -> Option<()> {
        if depth > 8 {
            return None;
        }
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
                    let assigned = &mut facts.assigned;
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
                    if !scalar(g, g.input(stmt, "list_item_value")?, &facts.assigned) {
                        return None;
                    }
                    let i = self.target(name)?;
                    facts.written[i] = true;
                    // A past-end KN replace can append one element too.
                    facts.growth[i] = facts.growth[i].checked_add(1)?;
                }
                "controls_if" => {
                    g.input(stmt, "IF0")?;
                    let mut other = facts.clone();
                    self.chain(g, g.statement(stmt, "DO0"), facts, depth + 1)?;
                    self.chain(g, g.statement(stmt, "ELSE"), &mut other, depth + 1)?;
                    facts.join(other);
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
        Some(())
    }
}

/// Discover every destination before collecting its reads. A condition or
/// an earlier statement can read a list first written later in the loop.
pub(super) fn plan(g: &Graph, id: &str) -> Option<Vec<Buffer>> {
    let (count, _) = count_and_index(g, id)?;
    if !(16..=MAX_ITEMS).contains(&count) {
        return None;
    }
    let mut scan = Scan::default();
    let mut facts = Facts::default();
    scan.chain(g, g.statement(id, "DO"), &mut facts, 0)?;
    if scan.targets.is_empty()
        || (0..scan.targets.len()).any(|i| !facts.written[i] || facts.growth[i] > MAX_ITEMS / count)
    {
        return None;
    }
    while let Some(node) = scan.inputs.pop() {
        if !scan.seen.insert(node) || !is_pure_expr_kind(g.kind(node)) {
            return None;
        }
        if let Some(name) = static_list_name(g, node)
            && let Some(target) = scan.targets.iter_mut().find(|b| b.name == name)
        {
            target.accesses.push(node.to_owned());
        }
        for edge in g.edges(node) {
            if !matches!(edge.slot(), Slot::Input(_)) {
                return None;
            }
            scan.inputs.push(&edge.child);
        }
    }
    // Only walk back over consecutive, unconditional clears of named lists.
    // Any intervening user code requires the normal runtime length check.
    let mut next = id.to_owned();
    for _ in 0..scan.targets.len() {
        let (prev, _) = g.incoming(&next)?;
        if g.next(&prev) != Some(&next)
            || g.kind(&prev) != "delete_list_item"
            || g.field(&prev, "item") != "all"
            || g.edges(&prev).len() != 2
        {
            break;
        }
        let source = g.input(&prev, "list")?;
        let Some(name) = static_list_name(g, source) else {
            break;
        };
        if let Some(target) = scan.targets.iter_mut().find(|b| b.name == name) {
            target.cleared = true;
        }
        next = prev;
    }
    scan.targets
        .iter()
        .all(|b| !b.accesses.is_empty())
        .then_some(scan.targets)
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

pub(super) fn install(g: &mut Graph, id: &str, group: &[Buffer], vars: &[String]) {
    // Keep the one original loop and its evaluation order. All receivers are
    // disjoint, so each buffer can be published and released independently.
    let mut tail = id.to_owned();
    for (plan, var) in group.iter().zip(vars) {
        tail = install_one(g, id, &tail, plan, var);
    }
}

fn install_one(g: &mut Graph, id: &str, tail: &str, plan: &Buffer, var: &str) -> String {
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
    g.insert_after(tail, &finish);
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
    release
}
