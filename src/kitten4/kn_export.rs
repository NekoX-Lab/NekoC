//! Kitten 4 export of Kitten N-only blocks: blocks a Kitten N work (not an imported
//! Kitten 4 one) can contain, whose Kitten 4 counterpart the importer keeps opaque
//! and therefore `translate` does not know in the export direction.
//!
//! Field, input and option names come from docs/kitten4-block-schema.json and the
//! Kitten N shapes from ts/compile-ts.mjs. Only values that mean the same thing on
//! both sides are converted; anything else stays unsupported so export fails loudly.
use super::*;

/// Kitten N `--self` style selectors are `__self` in Kitten 4.
fn native_target(id: &str) -> String {
    match id.strip_prefix("--") {
        Some(rest) => format!("__{rest}"),
        None => id.to_owned(),
    }
}

fn effect_scope(scope: &str) -> bool {
    // K4 adds 7 (符号码); KN only has 0..6 with the same meanings.
    matches!(scope, "0" | "1" | "2" | "3" | "4" | "5" | "6")
}

/// Kitten N clone property names → Kitten 4 attribute codes with the same value.
/// Brightness (KN "2") is absent: Kitten 4 reports it offset by 100. Direction
/// is absent: Kitten 4 normalizes it to ±180°.
fn clone_attribute(name: &str) -> Option<&'static str> {
    Some(match name {
        "x" => "0",
        "y" => "1",
        "style_index" => "2",
        "width" | "scale" => "5",
        "height" => "17",
        "0" => "7",
        "1" => "8",
        "3" => "10",
        "4" => "11",
        "5" => "12",
        "6" => "13",
        _ => return None,
    })
}

/// Rewrites `block` in place to its Kitten 4 form. Returns false (block untouched)
/// when it is not a Kitten N-only block this exporter knows.
pub(super) fn export_kn_only(block: &mut Value) -> bool {
    let kind = block["type"].as_str().unwrap_or_default().to_owned();
    match kind.as_str() {
        "self_set_effect" if effect_scope(field(block, "scope")) => {
            inputs(block, &[("val", "value")], true);
            block["type"] = json!("self_set_effect_2");
        }
        "self_change_effect" if effect_scope(field(block, "scope")) => {
            inputs(block, &[("steps", "value")], true);
            put_field(block, "increase", "increase");
            block["type"] = json!("self_change_effect_3");
        }
        "set_screen_transition"
            if matches!(field(block, "direction"), "up" | "down" | "left" | "right") =>
        {
            // The Kitten N editor's options are slide/bounce/none/fade_in_out/distort
            // (fadeInOut, distrot and twist load as "?"); Kitten 4 spells two of them
            // fadeInOut and distrot. k4_drawing treats each pair as one effect.
            let transition = match block["fields"]
                .get("type")
                .or_else(|| block["fields"].get("transition"))
                .and_then(Value::as_str)
            {
                Some("fade_in_out" | "fadeInOut") => "fadeInOut",
                Some("distort" | "distrot") => "distrot",
                Some(t @ ("slide" | "bounce" | "none")) => t,
                _ => return false,
            }
            .to_owned();
            remove(&mut block["fields"], "type");
            put_field(block, "transition", &transition);
            block["type"] = json!("set_scene_transition");
        }
        "switch_to_screen" => {
            // KN feeds a get_screens dropdown; K4 takes a scene ID or name value.
            let Some(input) = block
                .pointer("/inputs/screen_id")
                .or_else(|| block.pointer("/inputs/screen"))
            else {
                return false;
            };
            let value = if input["type"] == "get_screens" {
                let id = field(input, "screen_id");
                if id.is_empty() {
                    return false;
                }
                json!({"type": "text", "id": format!("{}-screen", input["id"].as_str().unwrap_or("b")),
                    "fields": {"TEXT": id}})
            } else {
                input.clone()
            };
            remove(&mut block["inputs"], "screen_id");
            block["inputs"]["screen"] = value;
        }
        "mirror" => {
            let sprite = native_target(field(block, "sprite"));
            put_field(block, "sprite", &sprite);
        }
        "self_set_draggable" if matches!(field(block, "draggable"), "0" | "1") => {}
        "self_set_role_camp"
            if matches!(
                field(block, "role_camp"),
                "camp_red" | "camp_yellow" | "camp_blue" | "no_camp"
            ) => {}
        "stamp" if matches!(field(block, "align"), "center" | "left" | "right") => {}
        "create_stage_dialog" => {
            let actor = native_target(field(block, "sprite"));
            remove(&mut block["fields"], "sprite");
            put_field(block, "actor", &actor);
        }
        "get_clone_index_property" => {
            let Some(code) = clone_attribute(field(block, "attribute")) else {
                return false;
            };
            put_field(block, "attribute", code);
            let sprite = native_target(field(block, "sprite"));
            put_field(block, "sprite", &sprite);
        }
        _ => return false,
    }
    true
}
