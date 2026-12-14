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
    Trap,
    OneHandMace,
    OneHandAxe,
    OneHandSword,
    Dagger,
    Claw,
    Flail,
    Sceptre,
    Bow,
    Crossbow,
    Staff,
    Talisman,
    TwoHandMace,
    TwoHandAxe,
    TwoHandSword,
    Quarterstaff,
}

impl UniqueEquipSlot {
    fn is_two_handed(self) -> bool {
        matches!(
            self,
            Self::Trap
                | Self::Bow
                | Self::Crossbow
                | Self::Staff
                | Self::Talisman
                | Self::TwoHandMace
                | Self::TwoHandAxe
                | Self::TwoHandSword
                | Self::Quarterstaff
        )
    }

    fn is_weapon(self) -> bool {
        matches!(
            self,
            Self::Spear
                | Self::Wand
                | Self::Trap
                | Self::OneHandMace
                | Self::OneHandAxe
                | Self::OneHandSword
                | Self::Dagger
                | Self::Claw
                | Self::Flail
                | Self::Sceptre
                | Self::Bow
                | Self::Crossbow
                | Self::Staff
                | Self::Talisman
                | Self::TwoHandMace
                | Self::TwoHandAxe
                | Self::TwoHandSword
                | Self::Quarterstaff
        )
    }

    fn is_dual_wieldable_same_type(self) -> bool {
        matches!(
            self,
            Self::OneHandMace
                | Self::OneHandAxe
                | Self::OneHandSword
                | Self::Dagger
                | Self::Claw
                | Self::Flail
                | Self::Sceptre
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
    match key.to_ascii_lowercase().as_str() {
        "amulet" => Some(UniqueEquipSlot::Amulet),
        "belt" => Some(UniqueEquipSlot::Belt),
        "body armour" | "body" => Some(UniqueEquipSlot::BodyArmour),
        "boots" => Some(UniqueEquipSlot::Boots),
        "gloves" => Some(UniqueEquipSlot::Gloves),
        "helmet" => Some(UniqueEquipSlot::Helmet),
        "shield" => Some(UniqueEquipSlot::Shield),
        "focus" => Some(UniqueEquipSlot::Focus),
        "quiver" => Some(UniqueEquipSlot::Quiver),
        "flask" => {
            let b = base_name?.to_ascii_lowercase();
            if b.contains("life flask") {
                Some(UniqueEquipSlot::LifeFlask)
            } else if b.contains("mana flask") {
                Some(UniqueEquipSlot::ManaFlask)
            } else {
                None
            }
        }
        "spear" => Some(UniqueEquipSlot::Spear),
        "wand" => Some(UniqueEquipSlot::Wand),
        "trap" => Some(UniqueEquipSlot::Trap),
        "one hand mace" => Some(UniqueEquipSlot::OneHandMace),
        "one hand axe" => Some(UniqueEquipSlot::OneHandAxe),
        "one hand sword" => Some(UniqueEquipSlot::OneHandSword),
        "dagger" => Some(UniqueEquipSlot::Dagger),
        "claw" => Some(UniqueEquipSlot::Claw),
        "flail" => Some(UniqueEquipSlot::Flail),
        "sceptre" => Some(UniqueEquipSlot::Sceptre),
        "bow" => Some(UniqueEquipSlot::Bow),
        "crossbow" => Some(UniqueEquipSlot::Crossbow),
        "staff" => Some(UniqueEquipSlot::Staff),
        "talisman" => Some(UniqueEquipSlot::Talisman),
        "two hand mace" => Some(UniqueEquipSlot::TwoHandMace),
        "two hand axe" => Some(UniqueEquipSlot::TwoHandAxe),
        "two hand sword" => Some(UniqueEquipSlot::TwoHandSword),
        "quarterstaff" => Some(UniqueEquipSlot::Quarterstaff),
        _ => None,
    }
}

fn unique_slots_conflict(a: UniqueEquipSlot, b: UniqueEquipSlot) -> bool {
    if a == b {
        return !a.is_dual_wieldable_same_type();
    }
    if a.is_off_hand() && b.is_off_hand() {
        return true;
    }
    if a.is_two_handed() && b.is_weapon() || b.is_two_handed() && a.is_weapon() {
        return true;
    }
    if (a.is_two_handed()
        && b.is_off_hand()
        && !(a == UniqueEquipSlot::Bow && b == UniqueEquipSlot::Quiver))
        || (b.is_two_handed()
            && a.is_off_hand()
            && !(b == UniqueEquipSlot::Bow && a == UniqueEquipSlot::Quiver))
    {
        return true;
    }
    if (a == UniqueEquipSlot::Quiver && b.is_weapon() && b != UniqueEquipSlot::Bow)
        || (b == UniqueEquipSlot::Quiver && a.is_weapon() && a != UniqueEquipSlot::Bow)
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trap_slot_is_two_handed_and_conflicts_with_offhands_and_weapons() {
        let trap = derive_unique_slot(Some("Trap"), None, None).expect("trap slot");
        assert_eq!(trap, UniqueEquipSlot::Trap);
        assert!(trap.is_two_handed());
        assert!(trap.is_weapon());
        for conflicting in [
            UniqueEquipSlot::Shield,
            UniqueEquipSlot::Focus,
            UniqueEquipSlot::Quiver,
            UniqueEquipSlot::Wand,
            UniqueEquipSlot::OneHandMace,
            UniqueEquipSlot::Trap,
        ] {
            assert!(
                unique_slots_conflict(trap, conflicting)
                    && unique_slots_conflict(conflicting, trap),
                "Trap must conflict with {conflicting:?}"
            );
        }
        assert!(!unique_slots_conflict(trap, UniqueEquipSlot::Amulet));
    }
}
