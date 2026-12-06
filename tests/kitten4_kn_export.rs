//! Kitten 4 export of a Kitten N work: Kitten N-only blocks (no native provenance)
//! become their Kitten 4 counterparts, and the result imports and compiles again.
use nekoc::{engine::Program, kitten4};
use serde_json::{Value, json};

const ACTOR: &str = "nekoc-default-actor";
const SCENE: &str = "nekoc-scene-main";

fn num(id: &str, n: &str) -> Value {
    json!({"id": id, "type": "math_number", "fields": {"NUM": n}})
}

/// The bundled Kitten N template with one script on its actor.
fn kn_work(script: Value) -> Value {
    let mut project = nekoc::bcmkn_compiler::default_template().into_value();
    project["stageSize"] = json!({"width": 960, "height": 720});
    project["actors"]["actorsDict"][ACTOR]["nekoBlockJsonList"] = json!([script]);
    project
}

fn chain(blocks: Vec<Value>) -> Value {
    let mut next: Option<Value> = None;
    for mut block in blocks.into_iter().rev() {
        if let Some(n) = next.take() {
            block["next"] = n;
        }
        next = Some(block);
    }
    json!({"id": "hat", "type": "on_running_group_activated", "next": next.unwrap()})
}

fn exported_blocks(project: &Value) -> serde_json::Map<String, Value> {
    let native = kitten4::from_neko(project).unwrap().into_value();
    native["theatre"]["actors"][ACTOR]["block_data_json"]["blocks"]
        .as_object()
        .unwrap()
        .clone()
}

#[test]
fn kn_only_blocks_export_to_their_kitten4_counterparts() {
    let project = kn_work(chain(vec![
        json!({"id": "fx", "type": "self_set_effect", "fields": {"scope": "3"},
            "inputs": {"value": num("fx-v", "40")}}),
        json!({"id": "fx2", "type": "self_change_effect", "fields": {"scope": "1"},
            "inputs": {"value": num("fx2-v", "5")}}),
        json!({"id": "tr", "type": "set_screen_transition",
            "fields": {"direction": "left", "type": "fade_in_out"}}),
        json!({"id": "tr2", "type": "set_screen_transition",
            "fields": {"direction": "up", "type": "distort"}}),
        json!({"id": "sw", "type": "switch_to_screen", "inputs": {"screen_id":
            {"id": "sw-v", "type": "get_screens", "fields": {"screen_id": SCENE}}}}),
        json!({"id": "cl", "type": "mirror", "fields": {"sprite": "--self"}}),
        json!({"id": "dr", "type": "self_set_draggable", "fields": {"draggable": "1"}}),
        json!({"id": "dl", "type": "create_stage_dialog", "fields": {"sprite": "--self"},
            "inputs": {"text": {"id": "dl-v", "type": "text", "fields": {"TEXT": "hi"}}}}),
    ]));
    let blocks = exported_blocks(&project);
    let get = |id: &str| {
        blocks
            .get(id)
            .unwrap_or_else(|| panic!("missing {id}: {blocks:?}"))
    };

    assert_eq!(get("hat")["type"], "on_running_group_activated");
    assert_eq!(get("fx")["type"], "self_set_effect_2");
    assert_eq!(get("fx")["fields"]["scope"], "3");
    assert_eq!(get("fx2")["type"], "self_change_effect_3");
    assert_eq!(get("fx2")["fields"]["increase"], "increase");
    assert_eq!(get("tr")["type"], "set_scene_transition");
    assert_eq!(get("tr")["fields"]["transition"], "fadeInOut");
    assert_eq!(get("tr2")["fields"]["transition"], "distrot");
    assert_eq!(get("sw")["type"], "switch_to_screen");
    assert_eq!(get("sw-v-screen")["fields"]["TEXT"], SCENE);
    assert_eq!(get("cl")["fields"]["sprite"], "__self");
    assert_eq!(get("dl")["fields"]["actor"], "__self");

    // The exported work imports again and compiles under Kitten 4 semantics.
    let native = kitten4::from_neko(&project).unwrap().into_value();
    let canonical = kitten4::to_neko(&native).unwrap();
    Program::compile(&canonical).unwrap();
}

#[test]
fn kn_values_without_a_kitten4_equivalent_still_refuse_to_export() {
    // Kitten 4 reports brightness offset by 100, so a clone brightness read has
    // no same-valued counterpart; export must fail rather than change the value.
    let project = kn_work(chain(vec![
        json!({"id": "set", "type": "self_set_position_x",
        "inputs": {"value": {"id": "p", "type": "get_clone_index_property",
            "fields": {"sprite": "--self", "attribute": "2"},
            "inputs": {"index": num("p-i", "1")}}}}),
    ]));
    let error = kitten4::from_neko(&project).unwrap_err();
    assert!(
        format!("{error:#}").contains("get_clone_index_property"),
        "{error:#}"
    );
}
