use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

const DAT64_SEPARATOR: [u8; 8] = [0xBB; 8];
const NULL_KEY_32: u64 = 0xFEFE_FEFE;
const NULL_KEY_64: u64 = 0xFEFE_FEFE_FEFE_FEFE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatColKind {
    Bool,
    UInt16,
    Int,
    UInt,
    Float,
    Interval,
    String,
    Enum,
    ShortKey,
    Key,
}

impl DatColKind {
    fn from_spec_name(name: &str) -> Option<Self> {
        match name {
            "Bool" => Some(Self::Bool),
            "UInt16" => Some(Self::UInt16),
            "Int" => Some(Self::Int),
            "UInt" => Some(Self::UInt),
            "Float" => Some(Self::Float),
            "Interval" => Some(Self::Interval),
            "String" => Some(Self::String),
            "Enum" => Some(Self::Enum),
            "ShortKey" => Some(Self::ShortKey),
            "Key" => Some(Self::Key),
            _ => None,
        }
    }

    fn element_size(self) -> usize {
        match self {
            Self::Bool => 1,
            Self::UInt16 => 2,
            Self::Int | Self::UInt | Self::Float | Self::Enum => 4,
            Self::Interval | Self::String | Self::ShortKey => 8,
            Self::Key => 16,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DatColSpec {
    pub name: String,
    pub kind: DatColKind,
    pub list: bool,
    pub offset: usize,
}

/// Parsed schema table definitions from `vendor/PathOfBuilding-PoE2/src/Export/spec.lua`.
#[derive(Debug, Default)]
pub struct DatSpecCatalog {
    tables: HashMap<String, Vec<DatColSpec>>,
}

impl DatSpecCatalog {
    pub fn load_from_spec_lua(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed reading PoB2 spec.lua at {}", path.display()))?;
        Ok(Self::parse_spec_lua(&text))
    }

    pub fn parse_spec_lua(text: &str) -> Self {
        let mut tables: HashMap<String, Vec<DatColSpec>> = HashMap::new();
        let mut current_table: Option<String> = None;
        let mut current_cols: Vec<DatColSpec> = Vec::new();
        let mut col_offset = 0usize;
        let mut in_col = false;
        let mut c_name = String::new();
        let mut c_type = String::new();
        let mut c_list = false;

        for raw_line in text.lines() {
            let trimmed = raw_line.trim();
            if current_table.is_none() {
                if raw_line.starts_with('\t')
                    && !raw_line.starts_with("\t\t")
                    && let Some(tname) = trimmed.strip_suffix("={")
                {
                    let clean = tname
                        .trim()
                        .trim_matches(|c| c == '[' || c == ']' || c == '"');
                    current_table = Some(clean.to_ascii_lowercase());
                    current_cols.clear();
                    col_offset = 0;
                }
                continue;
            }

            if raw_line == "\t}," || raw_line == "\t}" {
                if let Some(tname) = current_table.take() {
                    tables.insert(tname, std::mem::take(&mut current_cols));
                }
                in_col = false;
                continue;
            }

            if !in_col {
                if raw_line.starts_with("\t\t[") && trimmed.ends_with("]={") {
                    in_col = true;
                    c_name.clear();
                    c_type.clear();
                    c_list = false;
                }
                continue;
            }

            if raw_line == "\t\t}," || raw_line == "\t\t}" {
                if let Some(kind) = DatColKind::from_spec_name(&c_type) {
                    let size = if c_list { 16 } else { kind.element_size() };
                    current_cols.push(DatColSpec {
                        name: c_name.clone(),
                        kind,
                        list: c_list,
                        offset: col_offset,
                    });
                    col_offset += size;
                }
                in_col = false;
                continue;
            }

            if let Some(val) = trimmed.strip_prefix("list=") {
                c_list = val.trim_end_matches(',') == "true";
            } else if let Some(val) = trimmed.strip_prefix("name=\"") {
                c_name = val.trim_end_matches(',').trim_end_matches('"').to_string();
            } else if let Some(val) = trimmed.strip_prefix("type=\"") {
                c_type = val.trim_end_matches(',').trim_end_matches('"').to_string();
            }
        }

        Self { tables }
    }

    pub fn columns(&self, table_name: &str) -> Result<&[DatColSpec]> {
        let key = table_name.to_ascii_lowercase();
        self.tables
            .get(&key)
            .map(Vec::as_slice)
            .with_context(|| format!("table '{table_name}' not found in PoB2 spec.lua"))
    }
}

/// Binary reader over an in-memory PoE 2 `.datc64` data table.
pub struct Dat64Table<'a> {
    raw: &'a [u8],
    row_count: usize,
    row_size: usize,
    data_offset: usize,
    col_by_name: HashMap<String, DatColSpec>,
}

impl<'a> Dat64Table<'a> {
    pub fn parse(raw: &'a [u8], cols: &[DatColSpec]) -> Result<Self> {
        if raw.len() < 12 {
            bail!("datc64 buffer too small ({} bytes)", raw.len());
        }
        let row_count = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
        let sep_pos = raw[4..]
            .windows(8)
            .position(|w| w == DAT64_SEPARATOR)
            .map(|p| p + 4)
            .context("datc64 missing 0xBB separator")?;
        let row_size = (sep_pos - 4).checked_div(row_count).unwrap_or(0);
        let mut col_by_name = HashMap::new();
        for col in cols {
            if !col.name.is_empty() {
                col_by_name
                    .entry(col.name.clone())
                    .or_insert_with(|| col.clone());
            }
        }
        Ok(Self {
            raw,
            row_count,
            row_size,
            data_offset: sep_pos,
            col_by_name,
        })
    }

    pub fn row_count(&self) -> usize {
        self.row_count
    }

    fn cell_offset(&self, row: usize, col_name: &str) -> Option<(usize, &DatColSpec)> {
        if row >= self.row_count {
            return None;
        }
        let col = self.col_by_name.get(col_name)?;
        let base = 4 + row * self.row_size + col.offset;
        let width = if col.list {
            16
        } else {
            col.kind.element_size()
        };
        if base + width > self.data_offset {
            return None;
        }
        Some((base, col))
    }

    fn read_u64(&self, at: usize) -> Option<u64> {
        let slice = self.raw.get(at..at + 8)?;
        let mut buf = [0u8; 8];
        buf.copy_from_slice(slice);
        Some(u64::from_le_bytes(buf))
    }

    fn read_i32(&self, at: usize) -> Option<i32> {
        let slice = self.raw.get(at..at + 4)?;
        Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn decode_utf16_at(&self, rel_offset: u64) -> Option<String> {
        let start = self
            .data_offset
            .checked_add(usize::try_from(rel_offset).ok()?)?;
        if start >= self.raw.len() {
            return None;
        }
        let mut units = Vec::new();
        let mut pos = start;
        while pos + 2 <= self.raw.len() {
            let u = u16::from_le_bytes([self.raw[pos], self.raw[pos + 1]]);
            if u == 0 {
                break;
            }
            units.push(u);
            pos += 2;
        }
        Some(String::from_utf16_lossy(&units))
    }

    pub fn string(&self, row: usize, col_name: &str) -> Option<String> {
        let (base, col) = self.cell_offset(row, col_name)?;
        if col.list || col.kind != DatColKind::String {
            return None;
        }
        let rel = self.read_u64(base)?;
        self.decode_utf16_at(rel)
    }

    pub fn int(&self, row: usize, col_name: &str) -> Option<i32> {
        let (base, col) = self.cell_offset(row, col_name)?;
        if col.list || col.kind != DatColKind::Int {
            return None;
        }
        self.read_i32(base)
    }

    pub fn bool(&self, row: usize, col_name: &str) -> Option<bool> {
        let (base, col) = self.cell_offset(row, col_name)?;
        if col.list || col.kind != DatColKind::Bool {
            return None;
        }
        Some(self.raw.get(base).copied().unwrap_or(0) == 1)
    }

    pub fn key(&self, row: usize, col_name: &str) -> Option<usize> {
        let (base, col) = self.cell_offset(row, col_name)?;
        if col.list || !matches!(col.kind, DatColKind::Key | DatColKind::ShortKey) {
            return None;
        }
        let idx = self.read_u64(base)?;
        if idx == NULL_KEY_32 || idx == NULL_KEY_64 {
            return None;
        }
        usize::try_from(idx).ok()
    }

    pub fn key_list(&self, row: usize, col_name: &str) -> Vec<usize> {
        let Some((base, col)) = self.cell_offset(row, col_name) else {
            return Vec::new();
        };
        if !col.list || !matches!(col.kind, DatColKind::Key | DatColKind::ShortKey) {
            return Vec::new();
        }
        let Some(count) = self.read_u64(base) else {
            return Vec::new();
        };
        let Some(rel) = self.read_u64(base + 8) else {
            return Vec::new();
        };
        let Ok(rel_usize) = usize::try_from(rel) else {
            return Vec::new();
        };
        let elem_sz = col.kind.element_size();
        let capped = count.min(256) as usize;
        let mut out = Vec::with_capacity(capped);
        let Some(mut ptr) = self.data_offset.checked_add(rel_usize) else {
            return out;
        };
        for _ in 0..capped {
            let Some(idx) = self.read_u64(ptr) else {
                break;
            };
            if idx != NULL_KEY_32
                && idx != NULL_KEY_64
                && let Ok(v) = usize::try_from(idx)
            {
                out.push(v);
            }
            ptr += elem_sz;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_lua_and_dat64_table_decode_strings_ints_bools_and_keys() {
        let spec_src = "\
return {\n\
\tdemo={\n\
\t\t[1]={\n\
\t\t\tlist=false,\n\
\t\t\tname=\"Id\",\n\
\t\t\trefTo=\"\",\n\
\t\t\ttype=\"String\",\n\
\t\t\twidth=150\n\
\t\t},\n\
\t\t[2]={\n\
\t\t\tlist=false,\n\
\t\t\tname=\"Width\",\n\
\t\t\trefTo=\"\",\n\
\t\t\ttype=\"Int\",\n\
\t\t\twidth=100\n\
\t\t},\n\
\t\t[3]={\n\
\t\t\tlist=false,\n\
\t\t\tname=\"IsUnique\",\n\
\t\t\trefTo=\"\",\n\
\t\t\ttype=\"Bool\",\n\
\t\t\twidth=50\n\
\t\t},\n\
\t\t[4]={\n\
\t\t\tlist=false,\n\
\t\t\tname=\"Visual\",\n\
\t\t\trefTo=\"ItemVisualIdentity\",\n\
\t\t\ttype=\"Key\",\n\
\t\t\twidth=150\n\
\t\t},\n\
\t},\n\
}\n";
        let catalog = DatSpecCatalog::parse_spec_lua(spec_src);
        let cols = catalog.columns("Demo").expect("columns");
        assert_eq!(cols.len(), 4);

        let mut data_sec: Vec<u8> = DAT64_SEPARATOR.to_vec();
        let str0_off = data_sec.len() as u64;
        for u in "Recurve Bow".encode_utf16().chain(std::iter::once(0)) {
            data_sec.extend_from_slice(&u.to_le_bytes());
        }
        let str1_off = data_sec.len() as u64;
        for u in "Widowhail".encode_utf16().chain(std::iter::once(0)) {
            data_sec.extend_from_slice(&u.to_le_bytes());
        }

        let mut raw = Vec::new();
        raw.extend_from_slice(&2u32.to_le_bytes());
        raw.extend_from_slice(&str0_off.to_le_bytes());
        raw.extend_from_slice(&2i32.to_le_bytes());
        raw.push(0);
        raw.extend_from_slice(&7u64.to_le_bytes());
        raw.extend_from_slice(&0u64.to_le_bytes());

        raw.extend_from_slice(&str1_off.to_le_bytes());
        raw.extend_from_slice(&2i32.to_le_bytes());
        raw.push(1);
        raw.extend_from_slice(&NULL_KEY_64.to_le_bytes());
        raw.extend_from_slice(&0u64.to_le_bytes());
        raw.extend_from_slice(&data_sec);

        let table = Dat64Table::parse(&raw, cols).expect("parse dat64");
        assert_eq!(table.row_count(), 2);
        assert_eq!(table.string(0, "Id").as_deref(), Some("Recurve Bow"));
        assert_eq!(table.int(0, "Width"), Some(2));
        assert_eq!(table.bool(0, "IsUnique"), Some(false));
        assert_eq!(table.key(0, "Visual"), Some(7));
        assert_eq!(table.string(1, "Id").as_deref(), Some("Widowhail"));
        assert_eq!(table.bool(1, "IsUnique"), Some(true));
        assert_eq!(table.key(1, "Visual"), None);
    }
}
