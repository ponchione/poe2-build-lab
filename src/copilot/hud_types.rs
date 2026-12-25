use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_HUD_DURATION_MS: u32 = 6000;
pub const DEFAULT_HUD_OPACITY: f32 = 0.92;

fn default_hud_duration_ms() -> u32 {
    DEFAULT_HUD_DURATION_MS
}

/// Semantic category for a Windows click-through HUD toast card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudToastKind {
    LootEval,
    LevelUp,
    ZoneQuest,
    Death,
    Waystone,
    Info,
}

/// Visual accent tone for a HUD toast card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudTone {
    Good,
    Bad,
    Warn,
    Info,
}

/// Optional subtle PCM WAV audio cue played alongside a HUD event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudChime {
    Upgrade,
    Downgrade,
    Warning,
    LevelUp,
    Quest,
}

/// Screen corner where the click-through HUD card anchors.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudCorner {
    #[default]
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
}

impl HudCorner {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "top_right" | "top-right" | "topright" => Some(Self::TopRight),
            "top_left" | "top-left" | "topleft" => Some(Self::TopLeft),
            "bottom_right" | "bottom-right" | "bottomright" => Some(Self::BottomRight),
            "bottom_left" | "bottom-left" | "bottomleft" => Some(Self::BottomLeft),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TopRight => "top_right",
            Self::TopLeft => "top_left",
            Self::BottomRight => "bottom_right",
            Self::BottomLeft => "bottom_left",
        }
    }
}

/// Structured HUD overlay toast payload serialized to the Windows WinForms helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HudToastMessage {
    pub kind: HudToastKind,
    pub tone: HudTone,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub metrics: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default = "default_hud_duration_ms")]
    pub duration_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chime: Option<HudChime>,
}

impl HudToastMessage {
    /// A silent card with only a title, shown for the default time.
    pub fn new(kind: HudToastKind, tone: HudTone, title: impl Into<String>) -> Self {
        Self {
            kind,
            tone,
            title: title.into(),
            subtitle: None,
            metrics: Vec::new(),
            warnings: Vec::new(),
            duration_ms: DEFAULT_HUD_DURATION_MS,
            chime: None,
        }
    }
}

/// Per-dispatch visual and audio rendering options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudDispatchOptions {
    pub show_visual: bool,
    pub play_audio: bool,
    pub corner: HudCorner,
    pub opacity: f32,
}

impl Default for HudDispatchOptions {
    fn default() -> Self {
        Self {
            show_visual: true,
            play_audio: true,
            corner: HudCorner::TopRight,
            opacity: DEFAULT_HUD_OPACITY,
        }
    }
}

/// Single-line JSON-lines wire envelope sent over stdin to the persistent PowerShell HUD host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HudWireCommand {
    pub op: String,
    pub show_visual: bool,
    pub play_audio: bool,
    pub corner: HudCorner,
    pub opacity: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toast: Option<HudToastMessage>,
}

impl HudWireCommand {
    pub fn show(toast: HudToastMessage, opts: HudDispatchOptions) -> Self {
        Self {
            op: "show".to_string(),
            show_visual: opts.show_visual,
            play_audio: opts.play_audio,
            corner: opts.corner,
            opacity: opts.opacity.clamp(0.25, 1.0),
            toast: Some(toast),
        }
    }
}

/// Serialize a [`HudWireCommand`] as a single ASCII-safe JSON line (escaping non-ASCII code points
/// as `\uXXXX` so Windows PowerShell 5.1 stdin pipes preserve Unicode symbols losslessly).
pub fn encode_wire_json_line(cmd: &HudWireCommand) -> Result<String> {
    let raw = serde_json::to_string(cmd).context("failed to serialize HudWireCommand")?;
    let mut out = String::with_capacity(raw.len() + 16);
    for ch in raw.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        if ch.is_ascii() {
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    Ok(out)
}

/// Build the preview toast shown when the player clicks `Test HUD`.
pub fn default_hud_test_toast() -> HudToastMessage {
    HudToastMessage {
        kind: HudToastKind::Info,
        tone: HudTone::Good,
        title: "PoE2 Build Lab HUD Ready".to_string(),
        subtitle: Some("Click-through overlay · zero focus steal".to_string()),
        metrics: vec![
            "DPS +14.2% · Phys Max Hit +8.5%".to_string(),
            "Press Ctrl+C on items in PoE 2 for instant verdict".to_string(),
        ],
        warnings: Vec::new(),
        duration_ms: 4500,
        chime: Some(HudChime::Upgrade),
    }
}
