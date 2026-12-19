use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};

use crate::buildspec::{BuildSpec, ItemSpec};

use super::graph::PassiveGraph;

#[derive(Debug, Clone, Default)]
pub(crate) struct ParsedItemTreeEffects {
    pub title: String,
    pub is_unique_or_relic: bool,
    pub is_jewel_base: bool,
    pub is_non_basic_jewel: bool,
    pub limit: Option<u32>,
    pub is_historic: bool,
    pub radius_index: Option<usize>,
    pub intuitive_leap_like: bool,
    pub from_nothing_keystones: Vec<String>,
    pub alternate_class_starts: Vec<String>,
    pub voices_sinister_sockets: usize,
    pub allocated_passive_names: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ItemVariantSelection {
    pub selected_variant: Option<u32>,
    pub variant_alts: Vec<u32>,
    pub selected_version: Option<u32>,
}

impl ItemVariantSelection {
    pub(crate) fn has_variant_selection(&self) -> bool {
        self.selected_variant.is_some() || !self.variant_alts.is_empty()
    }

    pub(crate) fn is_line_active(&self, mut rest: &str) -> bool {
        while let Some(open) = rest.find('{') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('}') else { break };
            let tag = &after[..close];
            if let Some(s) = strip_ascii_prefix(tag, "variant:")
                && !csv_u32_active(s, |id| {
                    self.selected_variant == Some(id) || self.variant_alts.contains(&id)
                })
            {
                return false;
            } else if let Some(s) = strip_ascii_prefix(tag, "version:")
                && self.selected_version.is_some()
                && !csv_u32_active(s, |id| self.selected_version == Some(id))
            {
                return false;
            }
            rest = &after[close + 1..];
        }
        true
    }
}

pub(crate) fn parse_item_variant_selection(item: &ItemSpec) -> ItemVariantSelection {
    const ALT_PREFIXES: &[&str] = &[
        "Selected Alt Variant:",
        "Selected Alt Variant Two:",
        "Selected Alt Variant Three:",
        "Selected Alt Variant Four:",
        "Selected Alt Variant Five:",
    ];
    let (mut variant_count, mut version_count) = (0u32, 0u32);
    let (mut explicit_variant, mut explicit_version) = (None, None);
    let mut variant_alts = item.variant_alts.clone();
    for line in item.raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if strip_ascii_prefix(line, "Variant:").is_some() {
            variant_count += 1;
        } else if strip_ascii_prefix(line, "Version:").is_some() {
            version_count += 1;
        } else if let Some(val) = strip_ascii_prefix(line, "Selected Variant:") {
            explicit_variant = val.trim().parse().ok().or(explicit_variant);
        } else if let Some(val) = strip_ascii_prefix(line, "Selected Version:") {
            explicit_version = val.trim().parse().ok().or(explicit_version);
        } else if let Some(val) = ALT_PREFIXES
            .iter()
            .find_map(|p| strip_ascii_prefix(line, p))
            && let Ok(alt_id) = val.trim().parse::<u32>()
            && alt_id > 0
            && !variant_alts.contains(&alt_id)
        {
            variant_alts.push(alt_id);
        }
    }
    let clamp = |v: Option<u32>, n| (n > 0).then(|| v.unwrap_or(n).clamp(1, n)).or(v);
    ItemVariantSelection {
        selected_variant: clamp(explicit_variant.or(item.variant), variant_count),
        variant_alts,
        selected_version: clamp(explicit_version, version_count),
    }
}

pub(crate) fn parse_item_tree_effects(item: &ItemSpec) -> ParsedItemTreeEffects {
    let mut out = ParsedItemTreeEffects::default();
    let (mut seen_rarity, mut single_line_rarity, mut variable_radius, mut has_radius_header) =
        (false, false, false, false);
    let mut header_radius_index = None;
    let mut base_line = String::new();
    for line in item.raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(val) = strip_ascii_prefix(line, "Rarity:") {
            seen_rarity = true;
            let r = val.trim();
            out.is_unique_or_relic |=
                r.eq_ignore_ascii_case("UNIQUE") || r.eq_ignore_ascii_case("RELIC");
            single_line_rarity =
                r.eq_ignore_ascii_case("NORMAL") || r.eq_ignore_ascii_case("MAGIC");
        } else if seen_rarity && out.title.is_empty() {
            out.title = line.to_string();
            if single_line_rarity {
                base_line = line.to_string();
            }
        } else if seen_rarity
            && base_line.is_empty()
            && line != "--------"
            && !is_item_header_line(line)
        {
            base_line = line.to_string();
        } else if let Some(val) = strip_ascii_prefix(line, "Limited to:") {
            let t = val.trim();
            out.limit = t
                .split_whitespace()
                .next()
                .and_then(|w| w.parse().ok())
                .or(out.limit);
            out.is_historic |= t.to_ascii_lowercase().contains("historic");
        } else if let Some(val) = strip_ascii_prefix(line, "Radius:") {
            has_radius_header = true;
            let label = val.trim();
            if label.eq_ignore_ascii_case("Variable") {
                variable_radius = true;
            } else {
                header_radius_index = PassiveGraph::jewel_radius_index_for_label(label);
            }
        }
    }
    let bl = if base_line.is_empty() {
        &out.title
    } else {
        &base_line
    }
    .to_ascii_lowercase();
    out.is_jewel_base = ["emerald", "ruby", "sapphire", "diamond", "jewel"]
        .iter()
        .any(|kw| bl.contains(kw));
    out.is_non_basic_jewel =
        has_radius_header || bl.contains("time-lost") || bl.contains("timeless");
    let mut mod_radius_index = None;
    for_each_active_item_mod(item, |lower| {
        if let Some(cls) = lower
            .strip_prefix("can allocate passive skills from the ")
            .or_else(|| lower.strip_prefix("can allocate passives from the "))
            .and_then(|s| s.strip_suffix("'s starting point"))
            .filter(|s| !s.is_empty())
        {
            out.alternate_class_starts.push(cls.to_string());
        } else if lower
            == "passives in radius can be allocated without being connected to your tree"
        {
            out.intuitive_leap_like = true;
        } else if let Some(ri) = parse_ring_radius_line(lower) {
            mod_radius_index = Some(ri);
        } else if let Some(ks) = lower
            .strip_prefix("passives in radius of ")
            .and_then(|r| r.strip_suffix(" can be allocated without being connected to your tree"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.from_nothing_keystones.push(ks.to_string());
        } else if let Some(rest) = lower.strip_prefix("allocates ").map(str::trim) {
            if let Some(count) = rest
                .strip_suffix(" sinister jewel sockets")
                .or_else(|| rest.strip_suffix(" sinister jewel socket"))
                .and_then(|s| s.trim().parse::<usize>().ok())
            {
                out.voices_sinister_sockets = out.voices_sinister_sockets.max(count);
            } else if !rest.is_empty() {
                out.allocated_passive_names.push(rest.to_string());
            }
        }
        true
    });
    out.radius_index = if variable_radius {
        mod_radius_index
    } else {
        header_radius_index.or(mod_radius_index)
    };
    out
}

fn parse_ring_radius_line(lower: &str) -> Option<usize> {
    let (only, rest) = match lower.strip_prefix("only ") {
        Some(r) => (true, r),
        None => (false, lower),
    };
    let ring = rest
        .strip_prefix("affects passives in ")?
        .strip_suffix(" ring")?;
    match (only, ring) {
        (true, "very small") => Some(5),
        (_, "small") => Some(6),
        (true, "medium-small") => Some(7),
        (_, "medium") => Some(8),
        (true, "medium-large") => Some(9),
        (_, "large") => Some(10),
        (_, "very large") => Some(11),
        (_, "massive") => Some(12),
        _ => None,
    }
}

fn strip_ascii_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|h| h.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

fn strip_ascii_suffix<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let start = s.len().checked_sub(suffix.len())?;
    s.get(start..)
        .filter(|t| t.eq_ignore_ascii_case(suffix))
        .map(|_| &s[..start])
}

const ITEM_HEADER_KEYS: &str = "Rarity|Variant|Version|Selected Variant|Selected Version|\
Selected Base Variant|Selected Variant Group|Selected Alt Variant|Selected Alt Variant Two|\
Selected Alt Variant Three|Selected Alt Variant Four|Selected Alt Variant Five|Base Variant|\
Limited to|Radius|Charm Slots|Unique ID|Base Type Id|Item Level|Quality|Sockets|Implicits|\
League|Source";
const ITEM_FLAG_LINES: &[&str] = &["Corrupted", "Twice Corrupted", "Mirrored", "Sanctified"];
const DECORATOR_SUFFIXES: &str =
    " (enchant)| (implicit)| (crafted)| (fractured)| (desecrated)| (mutated)| (rune)";

fn is_item_header_line(line: &str) -> bool {
    if let Some((key, _)) = line.split_once(':') {
        return ITEM_HEADER_KEYS
            .split('|')
            .any(|k| key.eq_ignore_ascii_case(k));
    }
    strip_ascii_prefix(line, "Requires").is_some()
        || ITEM_FLAG_LINES.iter().any(|s| line.eq_ignore_ascii_case(s))
}

fn csv_u32_active(spec: &str, pred: impl Fn(u32) -> bool) -> bool {
    let mut ids = spec
        .split(',')
        .filter_map(|t| t.trim().parse::<u32>().ok())
        .peekable();
    ids.peek().is_none() || ids.any(pred)
}

fn strip_item_mod_decorators(line: &str) -> Cow<'_, str> {
    if !line.contains('{') {
        return Cow::Borrowed(strip_decorator_suffixes(line.trim()));
    }
    let (mut out, mut depth) = (String::with_capacity(line.len()), 0usize);
    for ch in line.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    Cow::Owned(strip_decorator_suffixes(out.trim()).to_string())
}

fn strip_decorator_suffixes(mut s: &str) -> &str {
    while s.ends_with(')')
        && let Some(p) = DECORATOR_SUFFIXES
            .split('|')
            .find_map(|f| strip_ascii_suffix(s, f))
    {
        s = p.trim_end();
    }
    s
}

pub(crate) fn for_each_active_item_mod(item: &ItemSpec, mut f: impl FnMut(&str) -> bool) {
    let sel = parse_item_variant_selection(item);
    for line in item.raw.lines().map(str::trim) {
        if line.is_empty()
            || line == "--------"
            || is_item_header_line(line)
            || !sel.is_line_active(line)
        {
            continue;
        }
        let lower = strip_item_mod_decorators(line).trim().to_ascii_lowercase();
        if !lower.is_empty() && !f(&lower) {
            break;
        }
    }
}

pub(crate) fn parse_charm_slot_mod_line(lower: &str) -> Option<usize> {
    let s = lower.strip_prefix("has ").unwrap_or(lower).trim();
    let num = s
        .strip_suffix(" charm slots")
        .or_else(|| s.strip_suffix(" charm slot"))?
        .trim();
    let digits = num.strip_prefix('+').unwrap_or(num).trim();
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

pub(crate) fn item_charm_slot_effect(item: &ItemSpec) -> Option<usize> {
    let header_slots = item
        .raw
        .lines()
        .map(str::trim)
        .filter_map(|line| strip_ascii_prefix(line, "Charm Slots:"))
        .filter_map(|val| val.trim().parse::<usize>().ok())
        .next_back();
    let (mut disabled, mut mod_slots) = (false, 0usize);
    for_each_active_item_mod(item, |lower| {
        if lower == "cannot use charms" {
            disabled = true;
            return false;
        }
        if let Some(n) = parse_charm_slot_mod_line(lower) {
            mod_slots = mod_slots.saturating_add(n);
        }
        true
    });
    (!disabled).then_some(if mod_slots > 0 {
        mod_slots
    } else {
        header_slots.unwrap_or(0)
    })
}

pub(crate) fn collect_radius_allocatable_set0_nodes(
    graph: &PassiveGraph,
    spec: &BuildSpec,
    alloc_main_set0: &BTreeSet<u32>,
    all_allocated_and_roots: &BTreeSet<u32>,
) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    let mut entwined_radii: Vec<usize> = Vec::new();
    for &nid in all_allocated_and_roots {
        if let Some(node) = graph.node(nid)
            && let Some(r_idx) = node.allocate_from_keystone_radius_index
            && !entwined_radii.contains(&r_idx)
        {
            entwined_radii.push(r_idx);
        }
    }
    if !entwined_radii.is_empty() {
        for &nid in alloc_main_set0 {
            if graph.node(nid).is_some_and(|n| n.is_keystone) {
                for &r_idx in &entwined_radii {
                    for &cand in &graph.nodes_in_keystone_radius(nid, r_idx) {
                        if graph.node(cand).is_some_and(|n| !n.is_keystone) {
                            out.insert(cand);
                        }
                    }
                }
            }
        }
    }
    if !spec.tree.jewels.is_empty() {
        let items_by_key: HashMap<&str, &ItemSpec> =
            spec.items.iter().map(|it| (it.key.as_str(), it)).collect();
        for (&socket_id, item_key) in &spec.tree.jewels {
            if !all_allocated_and_roots.contains(&socket_id) {
                continue;
            }
            let Some(&item) = items_by_key.get(item_key.as_str()) else {
                continue;
            };
            let parsed = parse_item_tree_effects(item);
            if parsed.intuitive_leap_like
                && let Some(r_idx) = parsed.radius_index
            {
                out.extend(graph.nodes_in_socket_radius(socket_id, r_idx));
            }
            if !parsed.from_nothing_keystones.is_empty() {
                let r_idx = parsed.radius_index.unwrap_or(1);
                for ks_name in &parsed.from_nothing_keystones {
                    if let Some(ks_node) = graph.keystone_by_name(ks_name) {
                        out.extend(graph.nodes_in_keystone_radius(ks_node.skill_id, r_idx));
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspacePaths;

    #[test]
    fn collect_radius_allocatable_set0_nodes_supports_from_nothing_and_entwined_realities() {
        let paths = WorkspacePaths::discover(None).expect("workspace");
        let graph = PassiveGraph::load_cached_from_workspace(&paths).expect("graph");
        let base_spec = BuildSpec::from_file(
            &paths
                .root
                .join("tests/fixtures/regress/shadow_infiltrator_endgame.toml"),
        )
        .expect("load fixture");

        let mut fn_spec = base_spec.clone();
        fn_spec.tree.nodes = vec![32671];
        fn_spec.tree.jewels = [(32671, "fn".to_string())].into_iter().collect();
        fn_spec.items = vec![ItemSpec {
            key: "fn".to_string(),
            slot: None,
            raw: "Rarity: UNIQUE\nFrom Nothing\nDiamond\nRadius: Small\nPassives in radius of Blood Magic can be Allocated without being connected to your tree".to_string(),
            active: false,
            note: None,
            variant: None,
            variant_alts: Vec::new(),
            build_enabler: false,
            mod_ranges: Default::default(),
        }];
        let fn_alloc: BTreeSet<u32> = [32671].into_iter().collect();
        let fn_nodes =
            collect_radius_allocatable_set0_nodes(&graph, &fn_spec, &fn_alloc, &fn_alloc);
        let expected_fn: BTreeSet<u32> = graph
            .nodes_in_keystone_radius(51749, 1)
            .into_iter()
            .collect();
        assert!(!expected_fn.is_empty());
        assert_eq!(fn_nodes, expected_fn);

        let mut er_spec = base_spec;
        er_spec.tree.jewels.clear();
        let er_set0: BTreeSet<u32> = [51749].into_iter().collect();
        let er_all: BTreeSet<u32> = [32905, 51749].into_iter().collect();
        let er_nodes = collect_radius_allocatable_set0_nodes(&graph, &er_spec, &er_set0, &er_all);
        let expected_er: BTreeSet<u32> = graph
            .nodes_in_keystone_radius(51749, 2)
            .into_iter()
            .filter(|id| graph.node(*id).is_some_and(|n| !n.is_keystone))
            .collect();
        assert!(!expected_er.is_empty());
        assert_eq!(er_nodes, expected_er);
    }
}
