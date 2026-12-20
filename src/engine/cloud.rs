//! K4 cloud domain: independent implementation based on the official TL4g
//! module (R, K.update_list_by_action, ct); evidence: docs/kitten4-cloud.md.
use super::{Cell, Engine, RuntimeSemantics, Target};
use crate::cloud::{CloudBackend, CloudKey};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::sync::Arc;

#[derive(Debug)]
pub(super) struct Binding {
    pub id: String,
    pub remote: String,
    pub private: bool,
    pub list: bool,
}
#[derive(Default)]
pub(super) struct State {
    pub ranking: Option<usize>,
    pub ranking_value: Option<f64>,
    backend: Option<Arc<dyn CloudBackend>>,
    keys: Vec<CloudKey>,
    saved: Vec<Value>,
}

fn limit(value: Cell, max: usize) -> Option<Cell> {
    match value {
        Cell::Number(_) => Some(value),
        Cell::Text(text) => {
            // JS String.slice counts UTF-16 units. Unpaired surrogates use the
            // VM's existing replacement-character representation.
            let units: Vec<_> = text.encode_utf16().take(max).collect();
            Some(Cell::Text(String::from_utf16_lossy(&units).into()))
        }
        _ => None,
    }
}
fn add(a: &Cell, b: &Cell) -> Cell {
    // JS + first converts arrays/objects to primitives. In particular an empty
    // cloud-list reporter is "", not numeric NaN (12 + [] is "12"). Keep this
    // conversion local: ordinary VM arithmetic has a different contract.
    let primitive = |v: &Cell| match v {
        Cell::List(_) | Cell::Costume(_) | Cell::Object(_) | Cell::Midi(_) => {
            Cell::Text(v.text().into())
        }
        _ => v.clone(),
    };
    let a = primitive(a);
    let b = primitive(b);
    if matches!(a, Cell::Text(_)) || matches!(b, Cell::Text(_)) {
        let text = |v: &Cell| {
            if matches!(v, Cell::Null) {
                "null".into()
            } else {
                v.text()
            }
        };
        Cell::Text(format!("{}{}", text(&a), text(&b)).into())
    } else {
        Cell::Number(a.number() + b.number())
    }
}

fn js_number(value: &Cell) -> f64 {
    match value {
        Cell::List(_) => crate::js_number::parse(&value.text()),
        _ => value.number(),
    }
}

impl Engine {
    /// Acquire the shared profile before refreshing. Keep the returned view alive
    /// until the successful frame commit; a failed frame releases it without writes.
    pub(super) fn begin_cloud_frame(&mut self) -> Result<Option<Arc<dyn CloudBackend>>> {
        let Some(backend) = self.cloud.backend.clone() else {
            return Ok(None);
        };
        let view = backend.lock_frame()?.unwrap_or(backend);
        self.load_cloud_values(&view, false)?;
        Ok(Some(view))
    }
    pub(super) fn cloud_restart_values(&self) -> Vec<Cell> {
        if self.cloud.backend.is_some() {
            self.capture_cloud()
        } else {
            vec![]
        }
    }
    /// Compatibility entry point for K4 data only. A legacy K4 profile must
    /// never silently start persisting data from an anonymous KN project.
    pub fn set_cloud_backend(
        &mut self,
        backend: Arc<dyn CloudBackend>,
        namespace: String,
        user: String,
    ) -> Result<()> {
        if self.program.semantics == RuntimeSemantics::KnCurrent {
            return Ok(());
        }
        self.set_local_data_backend(backend, namespace, user)
    }
    /// Explicit KN/K4 profile, selected by the host before start(). This
    /// never authenticates a user or contacts the official cloud service.
    pub fn set_local_data_backend(
        &mut self,
        backend: Arc<dyn CloudBackend>,
        namespace: String,
        user: String,
    ) -> Result<()> {
        ensure!(
            !namespace.is_empty(),
            "local cloud namespace must not be empty"
        );
        if self.program.cloud.is_empty() {
            return Ok(());
        }
        let view = backend.lock_frame()?.unwrap_or_else(|| backend.clone());
        let keys = self
            .program
            .cloud
            .iter()
            .map(|binding| CloudKey {
                project: namespace.clone(),
                variable: binding.remote.clone(),
                user: binding.private.then(|| user.clone()),
            })
            .collect();
        let old_keys = std::mem::replace(&mut self.cloud.keys, keys);
        if let Err(error) = self.load_cloud_values(&view, true) {
            self.cloud.keys = old_keys;
            return Err(error);
        }
        self.cloud.backend = Some(backend);
        Ok(())
    }
    fn load_cloud_values(&mut self, backend: &Arc<dyn CloudBackend>, reset: bool) -> Result<()> {
        let current = self.capture_cloud();
        let loaded = backend.load_many(&self.cloud.keys)?;
        ensure!(
            loaded.len() == self.program.cloud.len(),
            "incomplete cloud snapshot"
        );
        for (binding, value) in self.program.cloud.iter().zip(&loaded) {
            if let Some(value) = value {
                ensure!(
                    self.valid_profile_value(binding, value),
                    "invalid local cloud value for {}",
                    binding.id
                );
            }
        }
        for (index, value) in loaded.into_iter().enumerate() {
            // Avoid replacing live list references when another frame has not
            // changed the value. New remote lists are restored in-place below.
            if !reset
                && value.as_ref() == self.cloud.saved.get(index)
                && Some(&serde_json::to_value(&current[index])?) == self.cloud.saved.get(index)
            {
                continue;
            }
            if let Some(value) = value {
                let binding = &self.program.cloud[index];
                let cell = if value.is_null() {
                    Cell::Number(f64::NAN)
                } else if binding.list {
                    let cells = value
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| {
                            if v.is_null() {
                                Ok(Cell::Number(f64::NAN))
                            } else {
                                Cell::from_json(v)
                            }
                        })
                        .collect::<Result<Vec<_>>>()?;
                    Cell::List(std::rc::Rc::new(std::cell::RefCell::new(cells)))
                } else {
                    Cell::from_json(&value)?
                };
                self.restore_cloud_entry(index, cell);
            } else {
                self.restore_cloud_entry(index, self.profile_default(&self.program.cloud[index]));
            }
        }
        self.cloud.saved = self
            .capture_cloud()
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?;
        Ok(())
    }
    fn valid_profile_value(&self, binding: &Binding, value: &Value) -> bool {
        let scalar = |v: &Value| {
            v.is_number()
                || v.is_string()
                || v.is_null()
                || (self.program.semantics == RuntimeSemantics::KnCurrent && v.is_boolean())
        };
        if binding.list {
            value.as_array().is_some_and(|a| a.iter().all(scalar))
        } else {
            scalar(value)
        }
    }
    fn profile_default(&self, binding: &Binding) -> Cell {
        // Always read the original project when switching profiles. K4's
        // anonymous 0/[] is already supplied by the K4 importer.
        if binding.list {
            let items = self
                .program
                .list_names
                .iter()
                .position(|id| *id == binding.id)
                .map(|i| {
                    self.program.initial_lists[i]
                        .iter()
                        .map(Cell::deep_clone)
                        .collect()
                })
                .unwrap_or_default();
            Cell::List(std::rc::Rc::new(std::cell::RefCell::new(items)))
        } else {
            self.program
                .variable_names
                .iter()
                .position(|id| *id == binding.id)
                .map(|i| {
                    self.program.initial_values[i]
                        .as_ref()
                        .map_or_else(|| Cell::Number(self.program.initial[i]), Cell::deep_clone)
                })
                .unwrap_or(Cell::Number(0.0))
        }
    }
    pub(super) fn capture_cloud(&self) -> Vec<Cell> {
        self.program
            .cloud
            .iter()
            .map(|b| {
                if b.list {
                    self.program
                        .list_names
                        .iter()
                        .position(|id| id == &b.id)
                        .map(|i| Cell::List(self.lists[i].clone()).deep_clone())
                        .unwrap_or(Cell::Null)
                } else {
                    self.program
                        .variable_names
                        .iter()
                        .position(|id| id == &b.id)
                        .map(|i| self.global_value(i).deep_clone())
                        .unwrap_or(Cell::Null)
                }
            })
            .collect()
    }
    fn restore_cloud_entry(&mut self, index: usize, cell: Cell) {
        let binding = &self.program.cloud[index];
        if binding.list {
            if let Some(i) = self
                .program
                .list_names
                .iter()
                .position(|id| id == &binding.id)
                && let Cell::List(list) = cell
            {
                *self.lists[i].borrow_mut() = list.borrow().clone();
            }
        } else if let Some(i) = self
            .program
            .variable_names
            .iter()
            .position(|id| id == &binding.id)
        {
            self.assign(Target::Global(i), cell);
        }
    }
    pub(super) fn restore_cloud(&mut self, cells: Vec<Cell>) {
        for (i, cell) in cells.into_iter().enumerate() {
            self.restore_cloud_entry(i, cell);
        }
    }
    pub(super) fn flush_cloud(&mut self, backend: Option<&Arc<dyn CloudBackend>>) -> Result<()> {
        let Some(backend) = backend else {
            return Ok(());
        };
        let mut changes = Vec::new();
        let mut changed_indices = Vec::new();
        for (i, cell) in self.capture_cloud().iter().enumerate() {
            let value = serde_json::to_value(cell)?;
            if self.cloud.saved.get(i) == Some(&value) {
                continue;
            }
            let b = &self.program.cloud[i];
            ensure!(
                self.valid_profile_value(b, &value),
                "unsupported local cloud value for {}",
                b.id
            );
            changes.push((self.cloud.keys[i].clone(), value));
            changed_indices.push(i);
        }
        // A validation error must never publish the first half of a list.
        if !changes.is_empty() {
            backend.store_many(&changes)?;
        }
        for (i, (_, value)) in changed_indices.into_iter().zip(changes) {
            self.cloud.saved[i] = value;
        }
        Ok(())
    }
    pub(super) fn cloud_set(&mut self, binding: usize, value: Cell, change: bool, decrease: bool) {
        let Some(b) = self.program.cloud.get(binding) else {
            return;
        };
        let Some(slot) = self
            .program
            .variable_names
            .iter()
            .position(|id| id == &b.id)
        else {
            return;
        };
        let value = if change {
            let previous = self.global_value(slot);
            if matches!(
                previous,
                Cell::List(_) | Cell::Costume(_) | Cell::Object(_) | Cell::Midi(_)
            ) {
                return;
            }
            if decrease {
                Cell::Number(js_number(&previous) - js_number(&value))
            } else {
                add(&previous, &value)
            }
        } else {
            value
        };
        if let Some(value) = limit(value, 1024) {
            self.assign(Target::Global(slot), value);
        }
    }
    pub(super) fn cloud_list(
        &mut self,
        binding: usize,
        action: u8,
        at: Option<Cell>,
        value: Option<Cell>,
    ) {
        let Some(b) = self.program.cloud.get(binding) else {
            return;
        };
        let Some(index) = self.program.list_names.iter().position(|id| id == &b.id) else {
            return;
        };
        let at = match at {
            Some(Cell::Number(n)) if n.is_finite() && n > 0.0 => Some(n),
            None => None,
            _ => return,
        };
        let value = value.and_then(|v| limit(v, 128)).unwrap_or(Cell::Undefined);
        let mut list = self.lists[index].borrow_mut();
        let at = at
            .map(|n| n.max(1.0).trunc() as usize - 1)
            .unwrap_or_else(|| list.len().saturating_sub(1));
        // JS splice clamps positive indices to length. Unlike ordinary K4 lists,
        // out-of-range replace inserts, delete does nothing, read returns "".
        match action {
            0 => list.push(value),
            1 => list.insert(0, value),
            2 => {
                let at = at.min(list.len());
                list.insert(at, value);
            }
            3 => {
                if at < list.len() {
                    list.remove(at);
                }
            }
            4 => {
                let at = at.min(list.len());
                if at < list.len() {
                    list.remove(at);
                }
                list.insert(at, value);
            }
            5 => list.clear(),
            _ => unreachable!(),
        }
    }
}
