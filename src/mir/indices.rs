//! The KN player runs numeric addition and multiplication through Decimal.
//! Use the counter's own start and step for common integer offsets and
//! strides. Keep the number and order of iterations (and their yield points).
use super::{Graph, storage::subtree};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};

fn number(g: &Graph, id: &str) -> Option<u32> {
    if g.kind(id) != "math_number" || !g.edges(id).is_empty() {
        return None;
    }
    let v = g.block(id)?.get("fields")?.get("NUM")?;
    v.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| v.as_u64()?.try_into().ok())
}

struct Counter {
    inputs: [String; 3],
    bounds: [u32; 3],
    reads: Vec<String>,
    nested: HashSet<String>,
}

// Require a unique, frontend-generated binding with literal, increasing
// bounds. All uses must be inside the body, including those in inner loops.
fn counters(g: &Graph) -> BTreeMap<String, Counter> {
    let mut params = HashMap::new();
    let mut reads: HashMap<&str, Vec<String>> = HashMap::new();
    let mut loops = Vec::new();
    for id in g.ids() {
        match g.kind(&id) {
            "traverse_number_param" => *params.entry(g.field(&id, "TEXT")).or_insert(0) += 1,
            "traverse_number_value" => reads.entry(g.field(&id, "TEXT")).or_default().push(id),
            "traverse_number" => loops.push(id),
            _ => {}
        }
    }
    let mut result = BTreeMap::new();
    for lp in loops {
        let (Some(param), Some(body)) = (g.input(&lp, "value"), g.statement(&lp, "DO")) else {
            continue;
        };
        let name = g.field(param, "TEXT");
        if g.kind(param) != "traverse_number_param"
            || !name.starts_with("__nekoc_ts_")
            || params.get(name) != Some(&1)
        {
            continue;
        }
        let Some(uses) = reads.remove(name) else {
            continue;
        };
        let [Some(a), Some(b), Some(c)] = ["from", "to", "by"].map(|k| g.input(&lp, k)) else {
            continue;
        };
        let [Some(from), Some(to), Some(1)] = [a, b, c].map(|id| number(g, id)) else {
            continue;
        };
        if to.saturating_sub(from) < 3 {
            continue;
        }
        let mut nested = HashSet::new();
        let mut seen = 0;
        for id in subtree(g, body) {
            match g.kind(&id) {
                "traverse_number_value" if g.field(&id, "TEXT") == name => seen += 1,
                "traverse_number_param" => {
                    nested.insert(g.field(&id, "TEXT").to_owned());
                }
                _ => {}
            }
        }
        if seen == uses.len() {
            result.insert(
                name.to_owned(),
                Counter {
                    inputs: [a.to_owned(), b.to_owned(), c.to_owned()],
                    bounds: [from, to, 1],
                    reads: uses,
                    nested,
                },
            );
        }
    }
    result
}

fn binary<'a>(g: &'a Graph, id: &str, op: &str) -> Option<(&'a str, &'a str)> {
    if g.kind(id) != "math_arithmetic" || g.field(id, "type") != op {
        return None;
    }
    Some((g.input(id, "A")?, g.input(id, "B")?))
}

// Only one counter and an optional constant stride per term. Bounding
// intermediate values by u32 makes every operation exact both in KN's
// 16-digit decimal arithmetic and in the VM's binary floating point.
fn term<'a>(
    g: &Graph,
    id: &str,
    ranges: &'a BTreeMap<String, Counter>,
) -> Option<(&'a Counter, u32)> {
    let (read, scale) = if let Some((a, b)) = binary(g, id, "multiply") {
        if let Some(n) = number(g, a) {
            (b, n)
        } else {
            (a, number(g, b)?)
        }
    } else {
        (id, 1)
    };
    if g.kind(read) != "traverse_number_value" {
        return None;
    }
    let range = ranges.get(g.field(read, "TEXT"))?;
    Some((range, range.bounds[1].checked_mul(scale)?))
}

// (row * width + col) + 1 -> (row * width + 1) + col. LICM can now
// hoist the 1-based conversion with the row start, in either matrix layout.
fn group_offset(g: &mut Graph, id: &str, ranges: &BTreeMap<String, Counter>) -> Option<()> {
    let pos = g.input(id, "list_index")?;
    let (sum, one) = binary(g, pos, "add")?;
    if number(g, one) != Some(1) {
        return None;
    }
    let (a, b) = binary(g, sum, "add")?;
    let (ra, max_a) = term(g, a, ranges)?;
    let (rb, max_b) = term(g, b, ranges)?;
    max_a.checked_add(max_b)?.checked_add(1)?;
    let moving = if ra.nested.contains(g.field(&rb.reads[0], "TEXT")) {
        b
    } else if rb.nested.contains(g.field(&ra.reads[0], "TEXT")) {
        a
    } else {
        return None;
    };
    let (pos, sum, one, moving) = (
        pos.to_owned(),
        sum.to_owned(),
        one.to_owned(),
        moving.to_owned(),
    );
    g.redirect(&sum, &moving, &one);
    g.redirect(&pos, &one, &moving);
    Some(())
}

fn parent<'a>(g: &'a Graph, id: &str) -> Option<&'a str> {
    let parent = g.block(id)?.get("parent_id")?.as_str()?;
    g.edges(parent)
        .iter()
        .any(|e| e.child == id)
        .then_some(parent)
}

// Peel one identical operation from every use of this binding. A single
// bare use (for instance logging the zero-based index) blocks the rewrite.
fn peel(g: &mut Graph, counter: &mut Counter) -> Option<()> {
    let mut common = None;
    let mut positions = Vec::new();
    for read in &counter.reads {
        let expr = parent(g, read)?;
        let op = g.field(expr, "type");
        let (a, b) = binary(g, expr, op)?;
        let literal = number(
            g,
            if a == read {
                b
            } else if b == read {
                a
            } else {
                return None;
            },
        )?;
        let transform = match op {
            "add" => (1, literal),
            "multiply" if literal > 0 => (literal, 0),
            _ => return None,
        };
        if *common.get_or_insert(transform) != transform {
            return None;
        }
        positions.push((parent(g, expr)?.to_owned(), expr.to_owned()));
    }
    let (scale, offset) = common?;
    let [a, b, c] = counter.bounds;
    let bounds = [
        a.checked_mul(scale)?.checked_add(offset)?,
        b.checked_mul(scale)?.checked_add(offset)?,
        c.checked_mul(scale)?,
    ];
    // The last increment must also stay in the exact range.
    bounds[1].checked_add(bounds[2])?;
    for (id, n) in counter.inputs.iter().zip(bounds) {
        g.replace_with_literal(id, "math_number", json!({"NUM":n.to_string()}));
    }
    for (read, (parent, expr)) in counter.reads.iter().zip(positions) {
        g.detach(&expr, read);
        g.redirect(&parent, &expr, read);
    }
    counter.bounds = bounds;
    Some(())
}

pub(super) fn reduce(g: &mut Graph) -> usize {
    let mut ranges = counters(g);
    if ranges.is_empty() {
        return 0;
    }
    let mut changes = 0;
    if ranges.len() > 1 {
        for id in g.ids() {
            if matches!(g.kind(&id), "list_item" | "replace_list_item")
                && group_offset(g, &id, &ranges).is_some()
            {
                changes += 1;
            }
        }
    }
    for range in ranges.values_mut() {
        // A stride, a base offset, and the final conversion to one-based.
        for _ in 0..3 {
            if peel(g, range).is_none() {
                break;
            }
            changes += range.reads.len();
        }
    }
    if changes > 0 {
        g.remove_unreachable();
    }
    changes
}
