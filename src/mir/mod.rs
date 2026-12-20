//! 编译器中端（MIR）。
//!
//! 前端（ts/compile-ts.mjs）产出的工作区是积木图：`blocks` 按 id 存积木，
//! `connections` 按父 id 存到子积木的边（next、输入、语句槽）。这里把它抬升成
//! [`Graph`]，在上面跑优化 pass，再原样降回同一格式。没有被 pass 改动的部分
//! 降回后逐字节不变，这一点由测试保证。
//!
//! pass 的取舍按官方 Kitten N 运行时的实测代价来定，见 docs/compiler-ir-design.md。
pub mod bulk;
pub mod constprop;
pub mod cse;
mod effects;
pub mod fold;
pub mod forward;
pub mod hoist;
mod indices;
pub mod pessimize;
pub mod sink;
pub mod storage;

use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};

/// 边在父积木上占的位置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    Next,
    Input(String),
    Statement(String),
    Unknown,
}

#[derive(Clone, Debug)]
pub struct Edge {
    pub child: String,
    /// 原始边对象，降回时原样写出。
    pub raw: Value,
}

impl Edge {
    pub fn slot(&self) -> Slot {
        let name = || {
            self.raw["input_name"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        };
        match self.raw["type"].as_str() {
            Some("next") => Slot::Next,
            Some("input") if self.raw["input_type"] == "statement" => Slot::Statement(name()),
            Some("input") => Slot::Input(name()),
            _ => Slot::Unknown,
        }
    }
}

/// 积木图的无损视图：保留积木和边的原始顺序与全部字段。
#[derive(Clone, Debug)]
pub struct Graph {
    order: Vec<String>,
    blocks: HashMap<String, Map<String, Value>>,
    edge_order: Vec<String>,
    edges: HashMap<String, Vec<Edge>>,
    external_accesses: BTreeSet<String>,
}

/// An opaque effect for optimization only. The original opcode and fields
/// are kept intact in `blocks` and always serialized by `lower`.
const EXTERNAL_ACCESS: &str = "nekoc_external_access";

impl Graph {
    /// 从工作区（含 `blocks` 和 `connections`）抬升；格式不对时返回 None。
    pub fn lift(workspace: &Value) -> Option<Self> {
        let blocks = workspace.get("blocks")?.as_object()?;
        let connections = workspace.get("connections")?.as_object()?;
        let mut graph = Graph {
            order: Vec::with_capacity(blocks.len()),
            blocks: HashMap::with_capacity(blocks.len()),
            edge_order: Vec::with_capacity(connections.len()),
            edges: HashMap::with_capacity(connections.len()),
            external_accesses: BTreeSet::new(),
        };
        for (id, block) in blocks {
            graph.order.push(id.clone());
            graph.blocks.insert(id.clone(), block.as_object()?.clone());
        }
        for (parent, children) in connections {
            graph.edge_order.push(parent.clone());
            let edges = children
                .as_object()?
                .iter()
                .map(|(child, raw)| Edge {
                    child: child.clone(),
                    raw: raw.clone(),
                })
                .collect();
            graph.edges.insert(parent.clone(), edges);
        }
        Some(graph)
    }

    /// 降回工作区：`workspace` 里其他字段（注释、扩展元数据等）原样保留。
    pub fn lower(&self, workspace: &Value) -> Value {
        let blocks: Map<String, Value> = self
            .order
            .iter()
            .filter_map(|id| Some((id.clone(), Value::Object(self.blocks.get(id)?.clone()))))
            .collect();
        let connections: Map<String, Value> = self
            .edge_order
            .iter()
            .filter_map(|parent| {
                let edges = self.edges.get(parent)?;
                Some((
                    parent.clone(),
                    Value::Object(
                        edges
                            .iter()
                            .map(|e| (e.child.clone(), e.raw.clone()))
                            .collect(),
                    ),
                ))
            })
            .collect();
        let mut result = workspace.clone();
        result["blocks"] = Value::Object(blocks);
        result["connections"] = Value::Object(connections);
        result
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn ids(&self) -> Vec<String> {
        self.order
            .iter()
            .filter(|id| self.blocks.contains_key(*id))
            .cloned()
            .collect()
    }

    pub fn block(&self, id: &str) -> Option<&Map<String, Value>> {
        self.blocks.get(id)
    }

    pub fn kind(&self, id: &str) -> &str {
        if self.external_accesses.contains(id) {
            return EXTERNAL_ACCESS;
        }
        self.blocks
            .get(id)
            .and_then(|b| b.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    pub fn field(&self, id: &str, name: &str) -> &str {
        self.blocks
            .get(id)
            .and_then(|b| b.get("fields"))
            .and_then(|f| f.get(name))
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    pub fn edges(&self, id: &str) -> &[Edge] {
        self.edges.get(id).map(Vec::as_slice).unwrap_or_default()
    }

    pub fn child(&self, id: &str, slot: &Slot) -> Option<&str> {
        self.edges(id)
            .iter()
            .find(|e| &e.slot() == slot)
            .map(|e| e.child.as_str())
    }

    pub fn input(&self, id: &str, name: &str) -> Option<&str> {
        self.child(id, &Slot::Input(name.to_owned()))
    }

    pub fn statement(&self, id: &str, name: &str) -> Option<&str> {
        self.child(id, &Slot::Statement(name.to_owned()))
    }

    pub fn next(&self, id: &str) -> Option<&str> {
        self.child(id, &Slot::Next)
    }

    /// 指向 `id` 的边：(父 id, 边序号)。
    pub fn incoming(&self, id: &str) -> Option<(String, usize)> {
        self.edge_order.iter().find_map(|parent| {
            let index = self.edges.get(parent)?.iter().position(|e| e.child == id)?;
            Some((parent.clone(), index))
        })
    }

    /// 语句根：非表达式且没有父积木（事件帽子、自制积木定义等，不维护白名单）。
    pub fn roots(&self) -> Vec<String> {
        self.ids()
            .into_iter()
            .filter(|id| {
                let block = &self.blocks[id];
                block.get("is_output") != Some(&Value::Bool(true))
                    && block
                        .get("parent_id")
                        .is_none_or(|p| p.is_null() || p == "")
            })
            .collect()
    }

    /// 把积木原地改成字面量（保留 id、父链接和位置），并断开它原来的子积木。
    pub fn replace_with_literal(&mut self, id: &str, kind: &str, fields: Value) {
        if let Some(block) = self.blocks.get_mut(id) {
            block.insert("type".into(), json!(kind));
            block.insert("fields".into(), fields);
            block.insert("is_output".into(), json!(true));
            for key in ["inputs", "statements", "shadows", "mutation"] {
                block.remove(key);
            }
        }
        self.edges.remove(id);
    }

    fn set_parent(&mut self, child: &str, parent: &str) {
        if let Some(block) = self.blocks.get_mut(child) {
            block.insert("parent_id".into(), json!(parent));
        }
    }

    fn push_edge(&mut self, parent: &str, child: &str, raw: Value) {
        if !self.edges.contains_key(parent) {
            self.edge_order.push(parent.to_owned());
        }
        self.edges.entry(parent.to_owned()).or_default().push(Edge {
            child: child.to_owned(),
            raw,
        });
        self.set_parent(child, parent);
    }

    fn chain_last(&self, first: &str) -> String {
        let mut last = first.to_owned();
        while let Some(next) = self.next(&last) {
            last = next.to_owned();
        }
        last
    }

    /// 用语句链 `body`（可为空）替换语句 `id` 本身，`id` 原来的后继接到链尾。
    /// `id` 必须是被某条边指向的语句；替换后 `id` 及其余子树不再可达。
    pub fn splice_statement(&mut self, id: &str, body: Option<&str>) -> bool {
        let Some((parent, index)) = self.incoming(id) else {
            return false;
        };
        let after = self.next(id).map(str::to_owned);
        let body = body.map(str::to_owned);
        // 先把 id 和后继、id 和 body 断开，避免可达性分析还看得到它们。
        if let Some(edges) = self.edges.get_mut(id) {
            edges.retain(|e| Some(&e.child) != after.as_ref() && Some(&e.child) != body.as_ref());
        }
        match (&body, &after) {
            (Some(first), _) => {
                self.edges.get_mut(&parent).unwrap()[index].child = first.clone();
                self.set_parent(first, &parent);
                if let Some(after) = &after {
                    let last = self.chain_last(first);
                    self.push_edge(&last, after, json!({"type": "next"}));
                }
            }
            (None, Some(after)) => {
                self.edges.get_mut(&parent).unwrap()[index].child = after.clone();
                self.set_parent(after, &parent);
            }
            (None, None) => {
                self.edges.get_mut(&parent).unwrap().remove(index);
            }
        }
        true
    }

    /// 新增积木（追加在末尾）。`block` 不需要带 id 字段，这里会补上。
    pub fn add_block(&mut self, id: &str, mut block: Map<String, Value>) {
        block.insert("id".into(), json!(id));
        if !self.blocks.contains_key(id) {
            self.order.push(id.to_owned());
        }
        self.blocks.insert(id.to_owned(), block);
    }

    /// 把表达式 `child` 接到 `parent` 的值输入 `name` 上。
    pub fn connect_input(&mut self, parent: &str, child: &str, name: &str) {
        self.push_edge(
            parent,
            child,
            json!({"type": "input", "input_name": name, "input_type": "value"}),
        );
    }

    /// 把语句 `stmt` 插在语句 `before` 前面（接管 `before` 原来的入边）。
    pub fn insert_before(&mut self, before: &str, stmt: &str) -> bool {
        let Some((parent, _)) = self.incoming(before) else {
            return false;
        };
        if !self.redirect(&parent, before, stmt) {
            return false;
        }
        let last = self.chain_last(stmt);
        self.insert_after(&last, before);
        true
    }

    /// 把语句 `stmt` 插在语句 `after` 和它原来的后继之间。
    pub fn insert_after(&mut self, after: &str, stmt: &str) {
        let next = self.next(after).map(str::to_owned);
        if let Some(next) = &next {
            if let Some(edges) = self.edges.get_mut(after) {
                edges.retain(|e| !(e.slot() == Slot::Next && &e.child == next));
            }
            self.push_edge(stmt, next, json!({"type": "next"}));
        }
        self.push_edge(after, stmt, json!({"type": "next"}));
    }

    /// 把语句 `stmt` 放到 `parent` 的语句槽 `slot` 开头，原来的第一句接在它后面。
    pub fn insert_first(&mut self, parent: &str, slot: &str, stmt: &str) {
        let wanted = Slot::Statement(slot.to_owned());
        let index = self.edges(parent).iter().position(|e| e.slot() == wanted);
        match index {
            Some(index) => {
                let old = std::mem::replace(
                    &mut self.edges.get_mut(parent).unwrap()[index].child,
                    stmt.to_owned(),
                );
                self.set_parent(stmt, parent);
                self.push_edge(stmt, &old, json!({"type": "next"}));
            }
            None => self.push_edge(
                parent,
                stmt,
                json!({"type": "input", "input_name": slot, "input_type": "statement"}),
            ),
        }
    }

    /// 把 `parent` 指向 `old` 的边改指 `new`（边的位置和原始字段不变）。
    pub fn redirect(&mut self, parent: &str, old: &str, new: &str) -> bool {
        let Some(edge) = self
            .edges
            .get_mut(parent)
            .and_then(|edges| edges.iter_mut().find(|e| e.child == old))
        else {
            return false;
        };
        edge.child = new.to_owned();
        self.set_parent(new, parent);
        true
    }

    /// 删掉 `parent` 到 `child` 的边。
    pub fn detach(&mut self, parent: &str, child: &str) {
        if let Some(edges) = self.edges.get_mut(parent) {
            edges.retain(|e| e.child != child);
        }
    }

    /// 一个未被占用的新 id。
    pub fn fresh_id(&self, prefix: &str) -> String {
        (0..)
            .map(|n| format!("{prefix}{n}"))
            .find(|id| !self.blocks.contains_key(id))
            .unwrap()
    }

    /// 删除从语句根不可达的积木，返回删除数。
    pub fn remove_unreachable(&mut self) -> usize {
        let mut reachable = BTreeSet::new();
        let mut pending = self.roots();
        while let Some(id) = pending.pop() {
            if !self.blocks.contains_key(&id) || !reachable.insert(id.clone()) {
                continue;
            }
            pending.extend(self.edges(&id).iter().map(|e| e.child.clone()));
        }
        let before = self.blocks.len();
        self.blocks.retain(|id, _| reachable.contains(id));
        self.edges.retain(|id, _| reachable.contains(id));
        before - self.blocks.len()
    }
}

/// 各 pass 的统计，沿用旧优化器报告里的三个字段。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Stats {
    pub constant_folded: usize,
    pub dead_removed: usize,
    pub simplified: usize,
}

impl Stats {
    pub fn add(&mut self, other: &Stats) {
        self.constant_folded += other.constant_folded;
        self.dead_removed += other.dead_removed;
        self.simplified += other.simplified;
    }
}

/// 对一个工作区跑全部 pass。
pub fn optimize_workspace(workspace: &Value) -> (Value, Stats) {
    let Some(mut graph) = Graph::lift(workspace) else {
        return (workspace.clone(), Stats::default());
    };
    let mut stats = fold::run(&mut graph);
    stats.dead_removed += graph.remove_unreachable();
    (graph.lower(workspace), stats)
}
