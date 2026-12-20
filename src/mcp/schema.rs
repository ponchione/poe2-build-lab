use serde_json::{Map as JsonMap, Value as JsonValue, json};

use super::protocol::ToolDefinition;
use super::tools::{JEWELS, PROFILES};

pub(super) type Prop = (&'static str, JsonValue);

pub(super) fn tool_def(
    name: &str,
    description: &str,
    props: impl IntoIterator<Item = Prop>,
    required: &[&str],
) -> ToolDefinition {
    let map: JsonMap<String, JsonValue> =
        props.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let mut schema = JsonMap::from_iter([
        ("type".into(), json!("object")),
        ("properties".into(), JsonValue::Object(map)),
        ("additionalProperties".into(), json!(false)),
    ]);
    if !required.is_empty() {
        schema.insert("required".into(), json!(required));
    }
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        input_schema: JsonValue::Object(schema),
    }
}

pub(super) fn p_str(k: &'static str, d: &str) -> Prop {
    (k, json!({ "type": "string", "description": d }))
}
pub(super) fn p_str1(k: &'static str, d: &str) -> Prop {
    (
        k,
        json!({ "type": "string", "minLength": 1, "description": d }),
    )
}
pub(super) fn p_bool(k: &'static str, def: bool, d: &str) -> Prop {
    (
        k,
        json!({ "type": "boolean", "default": def, "description": d }),
    )
}
pub(super) fn p_strs(k: &'static str, d: &str) -> Prop {
    (
        k,
        json!({ "type": "array", "items": { "type": "string" }, "description": d }),
    )
}
pub(super) fn p_u32s(k: &'static str, d: &str) -> Prop {
    (
        k,
        json!({ "type": "array", "items": { "type": "integer", "minimum": 0 }, "description": d }),
    )
}
pub(super) fn p_enum(k: &'static str, vals: &[&str], def: Option<&str>, d: &str) -> Prop {
    let mut m = JsonMap::from_iter([
        ("type".into(), json!("string")),
        ("enum".into(), json!(vals)),
        ("description".into(), json!(d)),
    ]);
    if let Some(v) = def {
        m.insert("default".into(), json!(v));
    }
    (k, JsonValue::Object(m))
}
pub(super) fn p_int(k: &'static str, min: u64, def: Option<u64>, d: &str) -> Prop {
    let mut m = JsonMap::from_iter([
        ("type".into(), json!("integer")),
        ("minimum".into(), json!(min)),
        ("description".into(), json!(d)),
    ]);
    if let Some(v) = def {
        m.insert("default".into(), json!(v));
    }
    (k, JsonValue::Object(m))
}
pub(super) fn p_ws() -> Prop {
    (
        "weapon_set",
        json!({ "type": "integer", "minimum": 1, "maximum": 3, "description": "Optional weapon set override (1, 2, or 3)." }),
    )
}
pub(super) fn p_build(k: &'static str) -> Prop {
    p_str1(
        k,
        "Path to spec/XML, inline PoB2 XML, or share code (omit to use char/active).",
    )
}
pub(super) fn p_char() -> Prop {
    p_str1("char", "Optional character slug under builds/<slug>/.")
}
pub(super) fn p_ms() -> Prop {
    p_str(
        "milestone",
        "Optional milestone checkpoint (act1..act6, early-maps, endgame).",
    )
}
pub(super) fn p_prof() -> Prop {
    p_enum(
        "profile",
        PROFILES,
        None,
        "Optional guardrail profile override.",
    )
}
pub(super) fn p_to() -> Prop {
    p_int(
        "request_timeout_secs",
        1,
        None,
        "Optional worker RPC timeout override (seconds).",
    )
}
pub(super) fn p_db() -> Prop {
    p_str(
        "db",
        "Optional SQLite index path override (defaults to data/poe2.db).",
    )
}
pub(super) fn p_sws() -> Prop {
    p_bool(
        "strict_ws_pool",
        false,
        "Opt in to Rule 3 strict_ws_pool check.",
    )
}
pub(super) fn p_detail() -> Prop {
    p_enum(
        "detail",
        &["headline", "full"],
        Some("headline"),
        "headline (default): the key numbers and top entries only. full: the complete report.",
    )
}

pub(super) fn common_solver_props(extra: impl IntoIterator<Item = Prop>) -> Vec<Prop> {
    let mut v = vec![
        p_build("spec"),
        p_char(),
        p_prof(),
        p_ms(),
        p_int("seed", 0, Some(0), "Deterministic RNG seed."),
        (
            "exploration_noise",
            json!({ "type": "number", "minimum": 0.0, "maximum": 0.25, "default": 0.0, "description": "Seeded exploration perturbation in [0.0, 0.25]." }),
        ),
        p_u32s("extra_required", "Additional required passive node IDs."),
        p_u32s(
            "blocked_nodes",
            "Passive node IDs excluded from allocation.",
        ),
        p_bool(
            "enumerate_ascendancy",
            false,
            "Enumerate legal ascendancy allocations.",
        ),
        p_bool(
            "include_unverified_ascendancy",
            false,
            "Include partial/unparsed ascendancy nodes.",
        ),
        p_int(
            "max_bundle_cost",
            0,
            Some(10),
            "Max hop-cost per greedy path bundle.",
        ),
        p_int(
            "max_candidates",
            0,
            None,
            "Optional cap on greedy candidates scored per step.",
        ),
        p_int(
            "max_main_points",
            0,
            None,
            "Optional cap on WS0 main-tree passive points.",
        ),
        p_bool(
            "allow_keystones",
            true,
            "Allow Keystones as greedy targets.",
        ),
        p_bool(
            "fill_remaining_small_nodes",
            true,
            "Enable 1-hop small passive fallback.",
        ),
        p_enum(
            "benchmark_jewel",
            JEWELS,
            None,
            "Optional benchmark rare jewel base.",
        ),
        p_sws(),
        p_detail(),
        p_to(),
        p_bool(
            "allow_unverified",
            false,
            "Allow running on engine_unverified builds.",
        ),
        p_str(
            "out",
            "Optional .toml/.json output path for the resulting BuildSpec.",
        ),
    ];
    v.extend(extra);
    v
}
