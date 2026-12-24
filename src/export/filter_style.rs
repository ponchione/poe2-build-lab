use serde::Serialize;

/// How one kind of drop looks and sounds on the ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Look {
    pub size: u8,
    pub text: [u8; 3],
    pub border: [u8; 3],
    pub fill: [u8; 4],
    /// Built-in alert sound and its volume.
    pub sound: Option<(u8, u16)>,
    /// Light beam colour.
    pub beam: Option<&'static str>,
    /// Minimap icon size (0 is largest), colour, and shape.
    pub icon: Option<(u8, &'static str, &'static str)>,
}

impl Look {
    const fn plain(size: u8, text: [u8; 3], border: [u8; 3], fill: [u8; 4]) -> Self {
        Self {
            size,
            text,
            border,
            fill,
            sound: None,
            beam: None,
            icon: None,
        }
    }

    const fn sound(mut self, id: u8, volume: u16) -> Self {
        self.sound = Some((id, volume));
        self
    }

    const fn beam(mut self, colour: &'static str) -> Self {
        self.beam = Some(colour);
        self
    }

    const fn icon(mut self, size: u8, colour: &'static str, shape: &'static str) -> Self {
        self.icon = Some((size, colour, shape));
        self
    }

    fn lines(&self) -> Vec<String> {
        let rgb = |[r, g, b]: [u8; 3]| format!("{r} {g} {b} 255");
        let [r, g, b, a] = self.fill;
        let mut out = vec![
            format!("SetFontSize {}", self.size),
            format!("SetTextColor {}", rgb(self.text)),
            format!("SetBorderColor {}", rgb(self.border)),
            format!("SetBackgroundColor {r} {g} {b} {a}"),
        ];
        out.extend(
            self.sound
                .map(|(id, volume)| format!("PlayAlertSound {id} {volume}")),
        );
        out.extend(self.beam.map(|colour| format!("PlayEffect {colour}")));
        out.extend(
            self.icon
                .map(|(size, colour, shape)| format!("MinimapIcon {size} {colour} {shape}")),
        );
        out
    }
}

pub(super) const TOP: Look = Look::plain(45, [200, 0, 0], [200, 0, 0], [255, 255, 255, 255])
    .sound(6, 300)
    .beam("Red")
    .icon(0, "Red", "Star");
pub(super) const PLANNED_UNIQUE: Look =
    Look::plain(45, [255, 175, 60], [255, 175, 60], [45, 20, 5, 245])
        .sound(6, 300)
        .beam("Orange")
        .icon(0, "Orange", "Star");
pub(super) const HIGH: Look = Look::plain(45, [255, 255, 255], [255, 255, 255], [190, 70, 10, 255])
    .sound(3, 300)
    .beam("Orange")
    .icon(0, "Orange", "Circle");
pub(super) const UNIQUE: Look = Look::plain(40, [175, 96, 37], [175, 96, 37], [25, 12, 5, 235])
    .sound(3, 250)
    .beam("Brown")
    .icon(1, "Brown", "Star");
pub(super) const MID: Look = Look::plain(40, [20, 16, 8], [255, 240, 190], [225, 190, 115, 255])
    .sound(2, 220)
    .icon(1, "Yellow", "Circle");
pub(super) const CURRENCY: Look =
    Look::plain(36, [235, 205, 145], [180, 150, 95], [25, 20, 10, 235]);
pub(super) const KEY: Look = Look::plain(42, [225, 190, 255], [180, 110, 255], [38, 14, 60, 245])
    .sound(4, 280)
    .beam("Purple")
    .icon(1, "Purple", "Hexagon");
pub(super) const LEAGUE: Look = Look::plain(38, [225, 190, 255], [120, 80, 170], [28, 12, 44, 235])
    .icon(2, "Purple", "Hexagon");
pub(super) const QUEST: Look =
    Look::plain(40, [90, 235, 80], [90, 235, 80], [8, 34, 10, 240]).icon(1, "Green", "Hexagon");
pub(super) const GEM: Look = Look::plain(42, [40, 240, 220], [40, 240, 220], [8, 36, 42, 245])
    .sound(2, 280)
    .beam("Cyan")
    .icon(1, "Cyan", "Triangle");
pub(super) const OLD_GEM: Look = Look::plain(28, [90, 160, 155], [40, 80, 80], [8, 24, 28, 200]);
pub(super) const WAYSTONE: Look =
    Look::plain(40, [255, 120, 120], [255, 90, 90], [42, 12, 12, 240])
        .sound(4, 280)
        .beam("Red")
        .icon(1, "Red", "Square");
pub(super) const OLD_WAYSTONE: Look =
    Look::plain(32, [200, 120, 120], [110, 50, 50], [30, 12, 12, 220]);
pub(super) const GOLD_PILE: Look =
    Look::plain(38, [255, 235, 150], [225, 190, 90], [30, 24, 4, 240]).icon(2, "Yellow", "Cross");
pub(super) const GOLD: Look = Look::plain(26, [190, 175, 120], [60, 50, 20], [20, 16, 4, 180]);
pub(super) const EXCEPTIONAL: Look =
    Look::plain(42, [0, 240, 190], [0, 240, 190], [0, 55, 45, 245])
        .sound(3, 250)
        .beam("Blue")
        .icon(1, "Blue", "Diamond");
pub(super) const CRAFT_BASE: Look =
    Look::plain(36, [235, 235, 235], [210, 175, 80], [24, 20, 12, 235]).icon(2, "White", "Diamond");
pub(super) const JEWEL: Look = Look::plain(38, [240, 210, 120], [200, 165, 70], [28, 22, 10, 235])
    .icon(2, "Yellow", "Pentagon");
pub(super) const FLASK: Look = Look::plain(38, [160, 235, 200], [70, 150, 120], [8, 40, 28, 235]);
pub(super) const SALVAGE: Look =
    Look::plain(32, [205, 205, 205], [150, 150, 150], [15, 15, 15, 220]);
pub(super) const RARE: Look = Look::plain(32, [255, 255, 119], [110, 105, 45], [15, 15, 5, 210]);
pub(super) const MAGIC: Look = Look::plain(24, [136, 136, 255], [40, 40, 80], [0, 0, 0, 120]);
pub(super) const NORMAL: Look = Look::plain(24, [190, 190, 190], [50, 50, 50], [0, 0, 0, 120]);
pub(super) const UNKNOWN: Look =
    Look::plain(38, [255, 150, 255], [255, 80, 255], [40, 8, 40, 245]).icon(1, "Pink", "Pentagon");

/// A gear slot group's colour for items that beat what the character wears.
pub(super) const fn upgrade(slot: GearGroup) -> Look {
    let look = match slot {
        GearGroup::Weapons => Look::plain(45, [255, 230, 120], [255, 230, 120], [38, 28, 10, 245])
            .beam("Yellow")
            .icon(0, "Yellow", "Diamond"),
        GearGroup::Jewellery => {
            Look::plain(45, [255, 170, 235], [255, 170, 235], [40, 14, 36, 245])
                .beam("Pink")
                .icon(0, "Pink", "Circle")
        }
        GearGroup::Armour => Look::plain(45, [165, 235, 165], [165, 235, 165], [12, 32, 18, 245])
            .beam("Green")
            .icon(0, "Green", "Square"),
    };
    look.sound(1, 250)
}

/// The quieter form of [`upgrade`] for items that only might be better.
pub(super) const fn candidate(slot: GearGroup) -> Look {
    let mut look = upgrade(slot);
    look.size = 38;
    look.sound = None;
    look.beam = None;
    if let Some((_, colour, shape)) = look.icon {
        look.icon = Some((2, colour, shape));
    }
    look
}

/// [`candidate`] with magic-item text, so the player can tell the rarity from the label.
pub(super) const fn magic_candidate(slot: GearGroup) -> Look {
    let mut look = candidate(slot);
    look.text = MAGIC.text;
    look
}

/// Equipment slots that share a colour in the filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum GearGroup {
    Weapons,
    Jewellery,
    Armour,
}

impl GearGroup {
    pub(super) const ALL: [Self; 3] = [Self::Weapons, Self::Jewellery, Self::Armour];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Weapons => "Weapons",
            Self::Jewellery => "Jewellery",
            Self::Armour => "Armour",
        }
    }
}

/// One kind of drop, for showing the player what the filter does with it.
#[derive(Debug, Clone, Serialize)]
pub struct FilterLegendEntry {
    pub title: String,
    pub hidden: bool,
    pub look: Look,
}

/// Filter rules in match order: the game applies the first one that fits an item.
#[derive(Debug, Default)]
pub(super) struct RuleSet {
    text: String,
    pub(super) count: usize,
    pub(super) legend: Vec<FilterLegendEntry>,
}

impl RuleSet {
    pub(super) fn show(&mut self, title: &str, look: Look, when: &[&str]) {
        self.push(title, false, look, when);
    }

    /// Hides items and silences the sound they make when they drop.
    pub(super) fn hide(&mut self, title: &str, when: &[&str]) {
        self.push(title, true, NORMAL, when);
    }

    fn push(&mut self, title: &str, hidden: bool, look: Look, when: &[&str]) {
        let (action, style) = if hidden {
            ("Hide", vec!["DisableDropSound True".to_string()])
        } else {
            ("Show", look.lines())
        };
        self.text.push_str(&format!("# {title}\n{action}\n"));
        for line in when.iter().copied().chain(style.iter().map(String::as_str)) {
            self.text.push_str(&format!("    {line}\n"));
        }
        self.text.push('\n');
        self.count += 1;
        if !self.legend.iter().any(|entry| entry.title == title) {
            self.legend.push(FilterLegendEntry {
                title: title.to_string(),
                hidden,
                look,
            });
        }
    }

    pub(super) fn into_text(self, header: &str) -> String {
        format!("{header}\n{}", self.text)
    }
}

/// An exact-match condition such as `BaseType == "Gold" "Ring"`.
pub(super) fn any_of<S: AsRef<str>>(keyword: &str, names: impl IntoIterator<Item = S>) -> String {
    names
        .into_iter()
        .fold(format!("{keyword} =="), |line, name| {
            format!("{line} \"{}\"", name.as_ref())
        })
}
