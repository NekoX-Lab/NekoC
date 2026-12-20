//! Only TS-declared K4 resources opt into these translations. Existing native
//! blocks and their proprietary metadata keep the ordinary round-trip path.
use super::{field, fields, inputs, put_field, remove, translate};
use anyhow::{Result, bail, ensure};
use serde_json::{Map, Value, json};

pub(super) fn take_declarations(vars: &mut Map<String, Value>) -> Result<Map<String, Value>> {
    let mut cloud = Map::new();
    for (id, variable) in vars.iter_mut() {
        if let Some(info) = variable.get_mut("_nekocK4Cloud") {
            ensure!(
                info["id"] == *id
                    && matches!(
                        info["type"].as_str(),
                        Some("public" | "private" | "public_list")
                    ),
                "invalid cloud declaration {id}"
            );
            cloud.insert(id.clone(), info.take());
        }
    }
    vars.retain(|id, _| !cloud.contains_key(id));
    Ok(cloud)
}

pub(super) fn translate_access(block: &mut Value, cloud: &Map<String, Value>) -> Result<bool> {
    if cloud.is_empty() {
        return Ok(false);
    }
    let kind = block["type"].as_str().unwrap_or_default();
    let scalar = field(block, "variable");
    if cloud.contains_key(scalar) {
        let native = match kind {
            "variables_get" => "cloud_variables_get",
            "variables_set" => "cloud_variables_set",
            "change_variables" => "change_cloud_variable",
            "show_hide_variables" => {
                fields(block, &[("VAR", "variable"), ("FUNC", "show_hide")], true);
                block["type"] = json!("show_hide_cloud_variable");
                return Ok(true);
            }
            _ => bail!("unsupported scalar cloud operation {kind}"),
        };
        // Identical VAR/VALUE or valname/method/n sockets to ordinary K4.
        ensure!(translate(block, true)?, "unsupported cloud operation");
        block["type"] = json!(native);
        return Ok(true);
    }
    if cloud.contains_key(field(block, "list")) {
        let native = match kind {
            "pure_list_get" | "list_get" => "cloud_lists_get",
            "show_hide_list" => "show_hide_cloud_list",
            _ => bail!("unsupported cloud list operation {kind}"),
        };
        fields(block, &[("VAR", "list"), ("FUNC", "show_hide")], true);
        block["type"] = json!(native);
        return Ok(true);
    }
    let Some(list) = block.pointer("/inputs/list") else {
        return Ok(false);
    };
    let id = field(list, "list");
    if !cloud.contains_key(id) {
        return Ok(false);
    }
    ensure!(
        matches!(list["type"].as_str(), Some("pure_list_get" | "list_get")),
        "Kitten 4 cloud lists need a named list target"
    );
    let id = id.to_owned();
    let native = match kind {
        "list_append" => "cloud_lists_append",
        "list_insert_value" => "cloud_lists_insert_value",
        "replace_list_item" => "cloud_lists_replace",
        "delete_list_item" => "cloud_lists_delete",
        "list_item" => "cloud_lists_get_value",
        "list_length" => "cloud_lists_length",
        "list_is_exist" => "cloud_lists_is_exist",
        "list_index_of" => "cloud_lists_index_of",
        _ => bail!("unsupported Kitten 4 cloud list operation {kind}"),
    };
    // On a cloud block VAR is a field, never a connected lists_get shadow.
    remove(&mut block["inputs"], "list");
    if let Some(shadows) = block.get_mut("shadows") {
        remove(shadows, "list");
    }
    put_field(block, "VAR", &id);
    if native == "cloud_lists_append" {
        put_field(block, "POS", "last");
    }
    if matches!(
        native,
        "cloud_lists_get_value" | "cloud_lists_replace" | "cloud_lists_delete"
    ) {
        let mode = match field(block, "item") {
            "any" => "nth",
            "last" => "last",
            "all" if native == "cloud_lists_delete" => "all",
            mode => bail!("unsupported cloud list position {mode:?}"),
        };
        remove(&mut block["fields"], "item");
        put_field(block, "TYPE", mode);
    }
    inputs(
        block,
        &[("INDEX", "list_index"), ("VALUE", "list_item_value")],
        true,
    );
    block["type"] = json!(native);
    Ok(true)
}
