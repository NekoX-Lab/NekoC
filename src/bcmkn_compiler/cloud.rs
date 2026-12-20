//! Cloud declarations affect the data table, never the startup script.
//! A local block ID is not a server-issued cvId (KN) or cvid (K4).
use super::{allocate_id, dictionary_ids, insert_list, insert_variable, sanitize_id_part};
use crate::cloud::remote_id;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fmt::Write};

#[derive(Debug)]
pub struct BindingError {
    pub message: String,
    pub line: Option<u64>,
    pub column: Option<u64>,
}

impl std::fmt::Display for BindingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NEKOC_CLOUD: {}", self.message)
    }
}
impl std::error::Error for BindingError {}

pub(super) struct Binding {
    id: String,
    name: String,
    variable: Value,
    k4: bool,
}

// Avoid slot renumbering when e.g. two unrelated Chinese names have the same
// length. Local profiles without server bindings are keyed by these IDs.
fn local_id(name: &str, list: bool) -> String {
    let prefix = if list { "kn-list" } else { "kn-var" };
    if sanitize_id_part(name) == name {
        format!("{prefix}-{name}")
    } else {
        let mut id = format!("{prefix}-utf8-");
        for b in name.bytes() {
            write!(id, "{b:02x}").unwrap();
        }
        id
    }
}

/// Public resources without an editor binding only have offline semantics.
pub fn unbound_names(project: &Value) -> Vec<&str> {
    let kn = project
        .pointer("/variables/variablesDict")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(_, v)| {
            if let Some(k4) = v.get("_nekocK4Cloud") {
                return remote_id(&k4["cvid"]).is_none().then_some(k4);
            }
            (v["type"] == "public" && remote_id(&v["cvId"]).is_none()).then_some(v)
        });
    let k4 = project
        .get("cloud_variables")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(_, v)| v)
        .filter(|v| remote_id(&v["cvid"]).is_none());
    kn.chain(k4).filter_map(|v| v["name"].as_str()).collect()
}

pub(super) fn resolve(report: &Value, template: &Value) -> Result<Vec<Binding>> {
    let Some(data) = report.get("cloudData") else {
        return Ok(vec![]);
    };
    let data = data.as_array().context("cloudData must be an array")?;
    let vars = template
        .pointer("/variables/variablesDict")
        .and_then(Value::as_object);
    let native = template
        .pointer("/_nekocKitten4/source/cloud_variables")
        .and_then(Value::as_object);
    let mut used = dictionary_ids(template, "/variables/variablesDict");
    used.extend(native.into_iter().flat_map(|m| m.keys().cloned()));
    let mut resolved = Vec::new();
    let mut names = BTreeSet::new();
    let mut remotes = BTreeSet::new();
    for spec in data {
        let name = spec["name"]
            .as_str()
            .context("missing cloud resource name")?;
        let k4 = spec["target"] == "kitten4";
        let kind = spec["type"]
            .as_str()
            .context("missing cloud resource type")?;
        let error = |reason: &str| BindingError {
            message: format!("{name:?}: {reason}"),
            line: spec["line"].as_u64(),
            column: spec["column"].as_u64(),
        };
        ensure!(k4 || spec["target"] == "kitten-n", error("invalid target"));
        ensure!(
            k4 || !template["_nekocKitten4"].is_object(),
            error("use a Kitten N template for KN declarations")
        );
        ensure!(
            matches!(kind, "public" | "private")
                || kind == if k4 { "public_list" } else { "private_list" },
            error("unsupported cloud data type for this target")
        );
        ensure!(
            !name.trim().is_empty()
                && !name.starts_with("__")
                && !name.chars().any(|c| c < ' ')
                && !crate::mir::storage::is_descriptor(name)
                && names.insert(name)
                && report["initialValues"].get(name).is_none(),
            error("reserved or duplicate name")
        );
        let list = kind.ends_with("_list");
        let scalar = |v: &Value| v.is_number() || v.is_string();
        ensure!(
            if list {
                spec["value"]
                    .as_array()
                    .is_some_and(|a| a.iter().all(scalar))
            } else {
                scalar(&spec["value"])
            },
            error("invalid initial value")
        );
        ensure!(
            k4 || kind != "public"
                || spec["value"]
                    .as_str()
                    .is_none_or(|s| s.encode_utf16().count() <= 128),
            error("KN public strings must fit in 128 UTF-16 code units")
        );

        // Match by visible name only. An unrelated resource whose ID happens
        // to equal the name would otherwise win during field rewriting.
        let matches = vars
            .into_iter()
            .flatten()
            .chain(native.into_iter().flatten())
            .filter(|(_, v)| v["name"] == name)
            .collect::<Vec<_>>();
        ensure!(matches.len() <= 1, error("ambiguous template name"));
        let (id, mut variable) = if let Some(&(id, value)) = matches.first() {
            let local = value["isGlobal"] == false
                || value["is_global"] == false
                || (value["isGlobal"].is_null()
                    && value["currentEntityId"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty()));
            ensure!(
                value["type"] == kind
                    && !local
                    && (value["id"].is_null() || value["id"] == *id)
                    && (if k4 { native } else { vars }).is_some_and(|m| m.contains_key(id)),
                error("template name belongs to a different type or scope")
            );
            ensure!(
                !k4 || !vars.is_some_and(|m| m.contains_key(id)),
                error("template ID collision")
            );
            (id.clone(), value.clone())
        } else {
            let id = allocate_id(&local_id(name, list), &mut used);
            (id, json!({}))
        };
        ensure!(
            !id.trim().is_empty()
                && !crate::mir::storage::is_descriptor(&id)
                && report["initialValues"].get(&id).is_none()
                && (name == id || !used.contains(name)),
            error("template ID shadows a resource or global variable")
        );
        let remote = if k4 { "cvid" } else { "cvId" };
        if let Some(key) = remote_id(&variable[remote]) {
            if k4 || kind == "public" {
                ensure!(
                    remotes.insert(key),
                    error(&format!("duplicate {remote} in template bindings"))
                );
            }
        } else if spec["requireBinding"] == true {
            return Err(error(&format!("missing {remote}. Supply a saved editor template with a bound resource of the same name and type")).into());
        }
        variable["id"] = json!(id);
        variable["name"] = json!(name);
        variable["type"] = json!(kind);
        variable["value"] = spec["value"].clone();
        resolved.push(Binding {
            id,
            name: name.to_owned(),
            variable,
            k4,
        });
    }
    for b in &resolved {
        ensure!(
            b.name == b.id || !names.contains(b.id.as_str()),
            "cloud resource ID {} shadows another declaration",
            b.id
        );
    }
    Ok(resolved)
}

pub(super) fn install(project: &mut Value, bindings: Vec<Binding>) -> Result<()> {
    if bindings.is_empty() {
        return Ok(());
    }
    for Binding {
        id,
        name,
        mut variable,
        k4,
    } in bindings
    {
        if variable["type"]
            .as_str()
            .is_some_and(|kind| kind.ends_with("_list"))
        {
            insert_list(project, &id, &name);
        } else {
            insert_variable(project, &id, &name);
        }
        let value = &mut project["variables"]["variablesDict"][&id];
        if k4 {
            // The K4 exporter consumes the native record and rewrites sockets.
            // The offline player discovers scalar specs by the presence of
            // cvid. Omitting the property silently loses writes. An empty
            // value registers the spec without inventing a server identity.
            variable
                .as_object_mut()
                .unwrap()
                .entry("cvid")
                .or_insert_with(|| json!(""));
            for key in ["position", "scale", "visible"] {
                variable
                    .as_object_mut()
                    .unwrap()
                    .entry(key)
                    .or_insert_with(|| value[key].clone());
            }
            variable
                .as_object_mut()
                .unwrap()
                .entry("offset")
                .or_insert_with(|| json!({"x":0,"y":0}));
            value["value"] = variable["value"].clone();
            value["_nekocK4Cloud"] = variable;
        } else {
            value
                .as_object_mut()
                .unwrap()
                .append(variable.as_object_mut().unwrap());
        }
    }
    let count = project["variables"]["variablesDict"]
        .as_object()
        .unwrap()
        .values()
        .filter(|v| v["type"] == "public")
        .count();
    ensure!(
        count <= 10,
        BindingError {
            message: "KN supports at most 10 public variables including the template".into(),
            line: None,
            column: None
        }
    );
    Ok(())
}
