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
    item_type: Option<&str>,
    category: Option<&str>,
    base_name: Option<&str>,
) -> Option<UniqueEquipSlot> {
    let key = item_type.or(category)?;
    if key.eq_ignore_ascii_case("amulet") {
        Some(UniqueEquipSlot::Amulet)
    } else if key.eq_ignore_ascii_case("belt") {
        Some(UniqueEquipSlot::Belt)
    } else if key.eq_ignore_ascii_case("body armour") || key.eq_ignore_ascii_case("body") {
        Some(UniqueEquipSlot::BodyArmour)
    } else if key.eq_ignore_ascii_case("boots") {
        Some(UniqueEquipSlot::Boots)
    } else if key.eq_ignore_ascii_case("gloves") {
        Some(UniqueEquipSlot::Gloves)
    } else if key.eq_ignore_ascii_case("helmet") {
        Some(UniqueEquipSlot::Helmet)
    } else if key.eq_ignore_ascii_case("shield") {
        Some(UniqueEquipSlot::Shield)
    } else if key.eq_ignore_ascii_case("focus") {
        Some(UniqueEquipSlot::Focus)
    } else if key.eq_ignore_ascii_case("quiver") {
        Some(UniqueEquipSlot::Quiver)
    } else if key.eq_ignore_ascii_case("flask") {
        let b = base_name?.to_ascii_lowercase();
        if b.contains("life flask") {
            Some(UniqueEquipSlot::LifeFlask)
        } else if b.contains("mana flask") {
            Some(UniqueEquipSlot::ManaFlask)
        } else {
            None
        }
    } else if key.eq_ignore_ascii_case("spear") {
        Some(UniqueEquipSlot::Spear)
    } else if key.eq_ignore_ascii_case("wand") {
        Some(UniqueEquipSlot::Wand)
    } else if key.eq_ignore_ascii_case("one hand mace") {
        Some(UniqueEquipSlot::OneHandMace)
    } else if key.eq_ignore_ascii_case("sceptre") {
        Some(UniqueEquipSlot::Sceptre)
    } else if key.eq_ignore_ascii_case("bow") {
        Some(UniqueEquipSlot::Bow)
    } else if key.eq_ignore_ascii_case("crossbow") {
        Some(UniqueEquipSlot::Crossbow)
    } else if key.eq_ignore_ascii_case("staff") {
        Some(UniqueEquipSlot::Staff)
    } else if key.eq_ignore_ascii_case("talisman") {
        Some(UniqueEquipSlot::Talisman)
    } else if key.eq_ignore_ascii_case("two hand mace") {
        Some(UniqueEquipSlot::TwoHandMace)
    } else {
        None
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
