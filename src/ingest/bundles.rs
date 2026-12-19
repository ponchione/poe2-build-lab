use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::bundles_codec::{
    PathHashAlgo, decompress_bundle_range, hash_path, read_u32_le, read_u64_le,
};

pub use super::bundles_codec::{decompress_bundle_all, discover_poe2_install_dir};

/// Location of a single virtual file inside one `.bundle.bin` container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundleFileEntry {
    pub bundle_index: u32,
    pub offset: u32,
    pub size: u32,
}

/// Parsed PoE 2 `Bundles2/_.index.bin` directory supporting fast ranged file reads.
#[derive(Debug)]
pub struct BundleArchive {
    bundles_dir: PathBuf,
    bundle_names: Vec<String>,
    files_by_path: HashMap<String, BundleFileEntry>,
}

fn decode_path_rep_slice(slice: &[u8], out: &mut Vec<String>) {
    let mut pos = 0usize;
    let mut base_mode = false;
    let mut bases: Vec<String> = Vec::new();
    while pos + 4 <= slice.len() {
        let cmd = u32::from_le_bytes([slice[pos], slice[pos + 1], slice[pos + 2], slice[pos + 3]]);
        pos += 4;
        if cmd == 0 {
            base_mode = !base_mode;
            if base_mode {
                bases.clear();
            }
            continue;
        }
        let Some(rel_nul) = slice[pos..].iter().position(|&b| b == 0) else {
            break;
        };
        let frag = String::from_utf8_lossy(&slice[pos..pos + rel_nul]);
        pos += rel_nul + 1;
        let full = if let Some(prefix) = bases.get((cmd - 1) as usize) {
            let mut joined = String::with_capacity(prefix.len() + frag.len());
            joined.push_str(prefix);
            joined.push_str(&frag);
            joined
        } else {
            frag.into_owned()
        };
        if base_mode {
            bases.push(full);
        } else {
            out.push(full);
        }
    }
}

fn detect_hash_algo(
    sample_paths: &[String],
    by_hash: &HashMap<u64, BundleFileEntry>,
) -> PathHashAlgo {
    let algos = [
        PathHashAlgo::Fnv1aPlusPlus,
        PathHashAlgo::Murmur64A,
        PathHashAlgo::Fnv1aRaw,
    ];
    let mut best = PathHashAlgo::Fnv1aPlusPlus;
    let mut best_hits = 0usize;
    for algo in algos {
        let hits = sample_paths
            .iter()
            .take(128)
            .filter(|p| by_hash.contains_key(&hash_path(algo, &p.to_ascii_lowercase())))
            .count();
        if hits > best_hits {
            best_hits = hits;
            best = algo;
        }
    }
    best
}

impl BundleArchive {
    /// Opens a PoE 2 game directory (either the game root containing `Bundles2/` or `Bundles2/`).
    pub fn open(game_or_bundles_dir: &Path) -> Result<Self> {
        let bundles_dir = if game_or_bundles_dir.join("_.index.bin").is_file() {
            game_or_bundles_dir.to_path_buf()
        } else {
            game_or_bundles_dir.join("Bundles2")
        };
        let index_path = bundles_dir.join("_.index.bin");
        if !index_path.is_file() {
            bail!("PoE 2 bundle index not found at {}", index_path.display());
        }
        let index_raw = fs::read(&index_path)
            .with_context(|| format!("failed reading {}", index_path.display()))?;
        let index =
            decompress_bundle_all(&index_raw).context("failed decompressing _.index.bin")?;

        let mut pos = 0usize;
        let bundle_count = read_u32_le(&index, &mut pos)? as usize;
        let mut bundle_names = Vec::with_capacity(bundle_count);
        for _ in 0..bundle_count {
            let name_len = read_u32_le(&index, &mut pos)? as usize;
            if pos + name_len + 4 > index.len() {
                bail!("_.index.bin truncated in bundle table");
            }
            let name = String::from_utf8_lossy(&index[pos..pos + name_len]).into_owned();
            pos += name_len;
            let _uncomp = read_u32_le(&index, &mut pos)?;
            bundle_names.push(name);
        }

        let file_count = read_u32_le(&index, &mut pos)? as usize;
        let mut by_hash = HashMap::with_capacity(file_count);
        for _ in 0..file_count {
            let hash = read_u64_le(&index, &mut pos)?;
            let bundle_index = read_u32_le(&index, &mut pos)?;
            let offset = read_u32_le(&index, &mut pos)?;
            let size = read_u32_le(&index, &mut pos)?;
            by_hash.insert(
                hash,
                BundleFileEntry {
                    bundle_index,
                    offset,
                    size,
                },
            );
        }

        let path_rep_count = read_u32_le(&index, &mut pos)? as usize;
        let mut path_reps = Vec::with_capacity(path_rep_count);
        for _ in 0..path_rep_count {
            let _hash = read_u64_le(&index, &mut pos)?;
            let payload_offset = read_u32_le(&index, &mut pos)? as usize;
            let payload_size = read_u32_le(&index, &mut pos)? as usize;
            let _recursive = read_u32_le(&index, &mut pos)?;
            path_reps.push((payload_offset, payload_size));
        }

        let path_payload = decompress_bundle_all(&index[pos..])
            .context("failed decompressing _.index.bin path_rep bundle")?;
        let mut decoded_paths = Vec::with_capacity(file_count);
        for (off, sz) in path_reps {
            if off + sz <= path_payload.len() {
                decode_path_rep_slice(&path_payload[off..off + sz], &mut decoded_paths);
            }
        }

        let algo = detect_hash_algo(&decoded_paths, &by_hash);
        let mut files_by_path = HashMap::with_capacity(decoded_paths.len());
        for raw_path in decoded_paths {
            let lower = raw_path.to_ascii_lowercase();
            let h = hash_path(algo, &lower);
            if let Some(&entry) = by_hash.get(&h) {
                files_by_path.insert(lower, entry);
            }
        }

        Ok(Self {
            bundles_dir,
            bundle_names,
            files_by_path,
        })
    }

    pub fn len(&self) -> usize {
        self.files_by_path.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files_by_path.is_empty()
    }

    pub fn contains(&self, virtual_path: &str) -> bool {
        let norm = normalize_virtual_path(virtual_path);
        self.files_by_path.contains_key(&norm)
    }

    pub fn lookup(&self, virtual_path: &str) -> Option<BundleFileEntry> {
        let norm = normalize_virtual_path(virtual_path);
        self.files_by_path.get(&norm).copied()
    }

    pub fn read_file(&self, virtual_path: &str) -> Result<Vec<u8>> {
        let norm = normalize_virtual_path(virtual_path);
        let Some(&entry) = self.files_by_path.get(&norm) else {
            bail!("virtual file not found in PoE 2 bundle index: {virtual_path}");
        };
        self.read_entry(entry)
    }

    pub fn read_entry(&self, entry: BundleFileEntry) -> Result<Vec<u8>> {
        let Some(bundle_name) = self.bundle_names.get(entry.bundle_index as usize) else {
            bail!("invalid bundle_index {}", entry.bundle_index);
        };
        let bundle_path = self.bundles_dir.join(format!("{bundle_name}.bundle.bin"));
        decompress_bundle_range(&bundle_path, entry.offset, entry.size)
    }

    pub fn read_bundle_entries(
        &self,
        bundle_index: u32,
        entries: &[BundleFileEntry],
    ) -> Result<Vec<Result<Vec<u8>>>> {
        let Some(bundle_name) = self.bundle_names.get(bundle_index as usize) else {
            bail!("invalid bundle_index {bundle_index}");
        };
        let bundle_path = self.bundles_dir.join(format!("{bundle_name}.bundle.bin"));
        let ranges: Vec<(u32, u32)> = entries.iter().map(|e| (e.offset, e.size)).collect();
        super::bundles_codec::decompress_bundle_ranges(&bundle_path, &ranges)
    }
}

pub fn normalize_virtual_path(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}
