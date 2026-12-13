use serde_json::Value as JsonValue;

use super::extract::json_str;
use super::types::{CandidateRecord, PassiveOverrideMap};

/// Equipment slot category used to reject mutually exclusive unique pairs (H9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UniqueEquipSlot {
    Amulet,
    Belt,
    BodyArmour,
    Boots,
    Gloves,
    Helmet,
    Shield,
    Focus,
    Quiver,
    LifeFlask,
    ManaFlask,
    Spear,
    Wand,
    OneHandMace,
    Sceptre,
    Bow,
    Crossbow,
    Staff,
    Talisman,
    TwoHandMace,
}

impl UniqueEquipSlot {
    fn is_two_handed(self) -> bool {
        matches!(
            self,
            Self::Bow | Self::Crossbow | Self::Staff | Self::Talisman | Self::TwoHandMace
        )
    }

    fn is_weapon(self) -> bool {
        matches!(
            self,
            Self::Spear
                | Self::Wand
                | Self::OneHandMace
                | Self::Sceptre
                | Self::Bow
                | Self::Crossbow
                | Self::Staff
                | Self::Talisman
                | Self::TwoHandMace
        )
    }

    fn is_off_hand(self) -> bool {
        matches!(self, Self::Shield | Self::Focus | Self::Quiver)
    }
}

pub(super) fn entities_conflict(
    en: &CandidateRecord,
    py: &CandidateRecord,
    passive_overrides: &PassiveOverrideMap,
) -> bool {
    if en.entity.kind == "passive" && py.entity.kind == "passive" && en.entity.id == py.entity.id {
        return true;
    }

    if let (Some(c1), Some(c2)) = (
        en.entity.class_name.as_deref(),
        py.entity.class_name.as_deref(),
    ) && !c1.eq_ignore_ascii_case(c2)
    {
        return true;
    }

    if let (Some(a1), Some(a2)) = (
        en.entity.ascendancy_id.as_deref(),
        py.entity.ascendancy_id.as_deref(),
    ) && !a1.eq_ignore_ascii_case(a2)
    {
        let witch3b_overrides = passive_overrides.get("Witch3b");
        let shared_witch3 = (a1 == "Witch3"
            && a2 == "Witch3b"
            && witch3b_overrides.is_none_or(|ov| !ov.contains(&en.entity.id)))
            || (a1 == "Witch3b"
                && a2 == "Witch3"
                && witch3b_overrides.is_none_or(|ov| !ov.contains(&py.entity.id)));
        if !shared_witch3 {
            return true;
        }
    }

    if is_base_passive_overridden_by(en, py, passive_overrides)
        || is_base_passive_overridden_by(py, en, passive_overrides)
    {
        return true;
    }

    if en.entity.kind == "unique"
        && py.entity.kind == "unique"
        && let (Some(sa), Some(sb)) = (en.unique_slot, py.unique_slot)
        && unique_slots_conflict(sa, sb)
    {
        return true;
    }

    false
}

fn is_base_passive_overridden_by(
    constrained: &CandidateRecord,
    other: &CandidateRecord,
    passive_overrides: &PassiveOverrideMap,
) -> bool {
    if other.entity.kind != "passive" || !other.entity.scope.is_empty() {
        return false;
    }
    if let Some(cls) = constrained.entity.class_name.as_deref()
        && passive_overrides
            .get(cls)
            .is_some_and(|ov| ov.contains(&other.entity.id))
    {
        return true;
    }
    if let Some(asc) = constrained.entity.ascendancy_id.as_deref()
        && passive_overrides
            .get(asc)
            .is_some_and(|ov| ov.contains(&other.entity.id))
    {
        return true;
    }
    false
}

pub(super) fn derive_unique_slot(
    obj: &serde_json::Map<String, JsonValue>,
) -> Option<UniqueEquipSlot> {
    let item_type = json_str(obj, "item_type").map(str::to_ascii_lowercase);
    let category = json_str(obj, "category").map(str::to_ascii_lowercase);
    let base_name = json_str(obj, "base_name").map(str::to_ascii_lowercase);

    let key = item_type.as_deref().or(category.as_deref())?;
    match key {
        "amulet" => Some(UniqueEquipSlot::Amulet),
        "belt" => Some(UniqueEquipSlot::Belt),
        "body armour" | "body" => Some(UniqueEquipSlot::BodyArmour),
        "boots" => Some(UniqueEquipSlot::Boots),
        "gloves" => Some(UniqueEquipSlot::Gloves),
        "helmet" => Some(UniqueEquipSlot::Helmet),
        "shield" => Some(UniqueEquipSlot::Shield),
        "focus" => Some(UniqueEquipSlot::Focus),
        "quiver" => Some(UniqueEquipSlot::Quiver),
        "flask" => match base_name.as_deref() {
            Some(b) if b.contains("life flask") => Some(UniqueEquipSlot::LifeFlask),
            Some(b) if b.contains("mana flask") => Some(UniqueEquipSlot::ManaFlask),
            _ => None,
        },
        "spear" => Some(UniqueEquipSlot::Spear),
        "wand" => Some(UniqueEquipSlot::Wand),
        "one hand mace" => Some(UniqueEquipSlot::OneHandMace),
        "sceptre" => Some(UniqueEquipSlot::Sceptre),
        "bow" => Some(UniqueEquipSlot::Bow),
        "crossbow" => Some(UniqueEquipSlot::Crossbow),
        "staff" => Some(UniqueEquipSlot::Staff),
        "talisman" => Some(UniqueEquipSlot::Talisman),
        "two hand mace" => Some(UniqueEquipSlot::TwoHandMace),
        _ => None,
    }
}

fn unique_slots_conflict(a: UniqueEquipSlot, b: UniqueEquipSlot) -> bool {
    if a == b {
        return !matches!(a, UniqueEquipSlot::OneHandMace | UniqueEquipSlot::Sceptre);
    }
    if a.is_off_hand() && b.is_off_hand() {
        return true;
    }
    if a.is_two_handed() && b.is_two_handed() {
        return true;
    }
    if (a == UniqueEquipSlot::Quiver && b.is_weapon() && b != UniqueEquipSlot::Bow)
        || (b == UniqueEquipSlot::Quiver && a.is_weapon() && a != UniqueEquipSlot::Bow)
    {
        return true;
    }
    false
}
