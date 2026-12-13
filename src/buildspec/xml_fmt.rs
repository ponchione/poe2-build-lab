use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::BuildSpecError;

pub(crate) struct IntBuf {
    buf: [u8; 24],
}

impl IntBuf {
    pub(crate) fn new() -> Self {
        Self { buf: [0u8; 24] }
    }

    pub(crate) fn fmt_u64(&mut self, mut n: u64) -> &str {
        let mut pos = self.buf.len();
        loop {
            pos -= 1;
            self.buf[pos] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        std::str::from_utf8(&self.buf[pos..]).expect("ascii digits")
    }

    pub(crate) fn fmt_u8(&mut self, n: u8) -> &str {
        self.fmt_u64(u64::from(n))
    }

    pub(crate) fn fmt_u32(&mut self, n: u32) -> &str {
        self.fmt_u64(u64::from(n))
    }

    pub(crate) fn fmt_usize(&mut self, n: usize) -> &str {
        self.fmt_u64(n as u64)
    }

    pub(crate) fn fmt_i64(&mut self, n: i64) -> &str {
        let neg = n < 0;
        let mut mag = n.unsigned_abs();
        let mut pos = self.buf.len();
        loop {
            pos -= 1;
            self.buf[pos] = b'0' + (mag % 10) as u8;
            mag /= 10;
            if mag == 0 {
                break;
            }
        }
        if neg {
            pos -= 1;
            self.buf[pos] = b'-';
        }
        std::str::from_utf8(&self.buf[pos..]).expect("ascii digits")
    }

    pub(crate) fn fmt_i32(&mut self, n: i32) -> &str {
        self.fmt_i64(i64::from(n))
    }
}

pub(crate) fn bool_str(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

pub(crate) fn sorted_dedup_u32(slice: &[u32]) -> Vec<u32> {
    let mut out = slice.to_vec();
    out.sort_unstable();
    out.dedup();
    out
}

pub(crate) fn sorted_dedup_owned_u32(mut vec: Vec<u32>) -> Vec<u32> {
    vec.sort_unstable();
    vec.dedup();
    vec
}

pub(crate) fn first_common_sorted(a: &[u32], b: &[u32]) -> Option<u32> {
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Equal => return Some(a[i]),
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
        }
    }
    None
}

pub(crate) fn check_disjoint_sets(sets: &[(&[u32], u8)]) -> Result<(), BuildSpecError> {
    for i in 0..sets.len() {
        for j in (i + 1)..sets.len() {
            if let Some(node_id) = first_common_sorted(sets[i].0, sets[j].0) {
                return Err(BuildSpecError::ConflictingNodeWeaponSet {
                    node_id,
                    set_a: sets[i].1,
                    set_b: sets[j].1,
                });
            }
        }
    }
    Ok(())
}

pub(crate) fn check_disjoint_attributes(
    str_nodes: &[u32],
    dex_nodes: &[u32],
    int_nodes: &[u32],
) -> Result<(), BuildSpecError> {
    for (a, a_name, b, b_name) in [
        (str_nodes, "str", dex_nodes, "dex"),
        (str_nodes, "str", int_nodes, "int"),
        (dex_nodes, "dex", int_nodes, "int"),
    ] {
        if let Some(node_id) = first_common_sorted(a, b) {
            return Err(BuildSpecError::ConflictingAttributeOverride {
                node_id,
                attr_a: a_name,
                attr_b: b_name,
            });
        }
    }
    Ok(())
}

pub(crate) fn join_u32_slice(slice: &[u32]) -> String {
    if slice.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(slice.len() * 6);
    let mut ib = IntBuf::new();
    for (idx, &id) in slice.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(ib.fmt_u32(id));
    }
    out
}

pub(crate) fn format_mastery_effects(map: &BTreeMap<u32, u32>) -> String {
    if map.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(map.len() * 14);
    let mut ib = IntBuf::new();
    for (idx, (&mastery, &effect)) in map.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('{');
        out.push_str(ib.fmt_u32(mastery));
        out.push(',');
        out.push_str(ib.fmt_u32(effect));
        out.push('}');
    }
    out
}

pub(crate) fn format_number_for_pob(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f >= (i64::MIN as f64) && f <= (i64::MAX as f64) {
        let mut ib = IntBuf::new();
        ib.fmt_i64(f as i64).to_owned()
    } else {
        f.to_string()
    }
}

pub(crate) fn normalize_item_raw_into(raw: &str, out: &mut String, wrap_newlines: bool) {
    out.clear();
    if wrap_newlines {
        out.push('\n');
    }
    let mut first = true;
    for line in raw.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !first {
            out.push('\n');
        }
        out.push_str(trimmed);
        first = false;
    }
    if wrap_newlines {
        out.push('\n');
    }
}

pub(crate) fn normalize_custom_mod_text_into(raw: &str, out: &mut String, wrap_newlines: bool) {
    out.clear();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    if wrap_newlines {
        out.push('\n');
    }
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            out.push_str(&trimmed[start..i]);
            out.push('\n');
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&trimmed[start..]);
    if wrap_newlines {
        out.push('\n');
    }
}

pub(crate) fn parse_u32_csv(csv: &str) -> Vec<u32> {
    csv.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u32>().ok())
        .collect()
}

pub(crate) fn parse_mastery_effects(raw: &str) -> BTreeMap<u32, u32> {
    let mut map = BTreeMap::new();
    let mut rest = raw;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('}') else {
            break;
        };
        let pair = &rest[..close];
        if let Some((a, b)) = pair.split_once(',')
            && let (Ok(m), Ok(e)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
        {
            map.insert(m, e);
        }
        rest = &rest[close + 1..];
    }
    map
}
