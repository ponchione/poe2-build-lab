pub mod schema;
pub mod share_code;
pub mod xml;

use std::path::PathBuf;

use thiserror::Error;

pub use schema::{
    ASCENDANCIES_1_0, AilmentAnswer, AscendancyInfo, AttributeOverrides, BuildSpec,
    BuildSpecOverride, CLASSES_1_0, CharacterOverride, CharacterSpec, ClaimSource, ClassInfo,
    ConfigValue, GemSpec, ItemSpec, MetaOverride, MetaSpec, MilestoneContext, ObjectiveSpec,
    QUEST_REWARD_CHECKBOXES, SkillGroup, StarterGearSpec, TreeOverride, TreeSpec, UptimeClaim,
    lookup_ascendancy, lookup_ascendancy_by_legacy_id, lookup_ascendancy_by_name, lookup_class,
    lookup_class_by_id,
};
pub use share_code::{decode_share_code, encode_share_code};
pub use xml::{XmlRenderOptions, buildspec_to_xml, buildspec_to_xml_with_options, xml_to_buildspec};

#[derive(Debug, Error)]
pub enum BuildSpecError {
    #[error("failed to read build spec file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("TOML parse error: {0}")]
    TomlParse(String),

    #[error("TOML serialization error: {0}")]
    TomlSerialize(String),

    #[error("JSON parse error: {0}")]
    JsonParse(String),

    #[error("JSON serialization error: {0}")]
    JsonSerialize(String),

    #[error("unknown milestone `{milestone}` (expected act1, act3, act6, early-maps, or endgame)")]
    UnknownMilestone { milestone: String },

    #[error("invalid character level {level} (must be 1..=100)")]
    InvalidLevel { level: u8 },

    #[error("unknown PoE 2 1.0 class `{class}`")]
    UnknownClass { class: String },

    #[error("unknown PoE 2 1.0 ascendancy internal id `{ascendancy}`")]
    UnknownAscendancy { ascendancy: String },

    #[error("ascendancy `{ascendancy}` belongs to class `{expected_class}`, not `{class}`")]
    AscendancyClassMismatch {
        class: String,
        ascendancy: String,
        expected_class: String,
    },

    #[error("invalid weapon set {set} (must be 1..=3)")]
    InvalidWeaponSet { set: u8 },

    #[error("passive node {node_id} assigned to multiple weapon sets ({set_a} and {set_b})")]
    ConflictingNodeWeaponSet { node_id: u32, set_a: u8, set_b: u8 },

    #[error("attribute node {node_id} assigned to multiple attributes ({attr_a} and {attr_b})")]
    ConflictingAttributeOverride {
        node_id: u32,
        attr_a: &'static str,
        attr_b: &'static str,
    },

    #[error("duplicate item key `{key}` in BuildSpec.items")]
    DuplicateItemKey { key: String },

    #[error("jewel socket node {node_id} references unknown item key `{item_key}`")]
    UnknownJewelItemKey { node_id: u32, item_key: String },

    #[error("gem entry has an empty `id` (gems must be identified by PoB2 `gemId`, never by name alone)")]
    EmptyGemId,

    #[error("XML write error: {0}")]
    XmlWrite(String),

    #[error("XML parse error: {0}")]
    XmlParse(String),

    #[error("invalid PoB2 XML: {0}")]
    InvalidXml(String),

    #[error("share code encode error: {0}")]
    ShareCodeEncode(String),

    #[error("share code decode error: {0}")]
    ShareCodeDecode(String),
}
