use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use oozextract::Extractor;

use crate::config::windows_to_wsl_path;

const POE2_STEAM_APP_ID: &str = "2694490";

pub(super) struct BundleHeader {
    pub uncompressed_size: u64,
    pub chunk_size: u32,
    pub chunk_sizes: Vec<u32>,
    pub data_start: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PathHashAlgo {
    Fnv1aPlusPlus,
    Fnv1aRaw,
    Murmur64A,
}

pub(super) fn read_u32_le(bytes: &[u8], pos: &mut usize) -> Result<u32> {
    if *pos + 4 > bytes.len() {
        bail!("unexpected EOF reading u32 at offset {}", *pos);
    }
    let val = u32::from_le_bytes([
        bytes[*pos],
        bytes[*pos + 1],
        bytes[*pos + 2],
        bytes[*pos + 3],
    ]);
    *pos += 4;
    Ok(val)
}

pub(super) fn read_u64_le(bytes: &[u8], pos: &mut usize) -> Result<u64> {
    if *pos + 8 > bytes.len() {
        bail!("unexpected EOF reading u64 at offset {}", *pos);
    }
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[*pos..*pos + 8]);
    *pos += 8;
    Ok(u64::from_le_bytes(buf))
}

pub(super) fn parse_bundle_header(bytes: &[u8]) -> Result<BundleHeader> {
    if bytes.len() < 60 {
        bail!("bundle header truncated ({} bytes)", bytes.len());
    }
    let mut pos = 0;
    let _uncomp32 = read_u32_le(bytes, &mut pos)?;
    let _payload32 = read_u32_le(bytes, &mut pos)?;
    let head_payload_size = read_u32_le(bytes, &mut pos)?;
    let _first_encode = read_u32_le(bytes, &mut pos)?;
    let _unk10 = read_u32_le(bytes, &mut pos)?;
    let uncompressed_size = read_u64_le(bytes, &mut pos)?;
    let _total_payload_size = read_u64_le(bytes, &mut pos)?;
    let chunk_count = read_u32_le(bytes, &mut pos)? as usize;
    let chunk_size = read_u32_le(bytes, &mut pos)?;
    pos += 16;
    if chunk_size == 0 {
        bail!("bundle header has zero chunk_size");
    }
    if pos + chunk_count * 4 > bytes.len() {
        bail!("bundle header chunk_sizes table truncated");
    }
    let mut chunk_sizes = Vec::with_capacity(chunk_count);
    for _ in 0..chunk_count {
        chunk_sizes.push(read_u32_le(bytes, &mut pos)?);
    }
    let data_start = 12u64 + u64::from(head_payload_size);
    Ok(BundleHeader {
        uncompressed_size,
        chunk_size,
        chunk_sizes,
        data_start,
    })
}

fn read_bundle_header_from_file(file: &mut File) -> Result<BundleHeader> {
    let mut fixed = [0u8; 60];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut fixed)
        .context("failed reading 60-byte bundle header")?;
    let head_payload_size = u32::from_le_bytes([fixed[8], fixed[9], fixed[10], fixed[11]]);
    let total_head = 12usize + head_payload_size as usize;
    let mut full = vec![0u8; total_head.max(60)];
    full[..60].copy_from_slice(&fixed);
    if full.len() > 60 {
        file.read_exact(&mut full[60..])
            .context("failed reading bundle chunk_sizes table")?;
    }
    parse_bundle_header(&full)
}

fn decompress_chunk(extractor: &mut Extractor, comp: &[u8], out: &mut [u8]) -> Result<()> {
    if comp.len() == out.len() && !comp.is_empty() && comp[0] != 0x8C && comp[0] != 0xCC {
        out.copy_from_slice(comp);
        return Ok(());
    }
    match extractor.read_from_slice(comp, out) {
        Ok(_) => Ok(()),
        Err(err) => {
            if comp.len() == out.len() {
                out.copy_from_slice(comp);
                Ok(())
            } else {
                bail!("Oodle chunk decompression failed: {err:?}")
            }
        }
    }
}

/// Decompresses an entire in-memory PoE `.bundle.bin` / `_.index.bin` buffer.
pub fn decompress_bundle_all(raw: &[u8]) -> Result<Vec<u8>> {
    let hdr = parse_bundle_header(raw)?;
    let total = usize::try_from(hdr.uncompressed_size).context("bundle too large")?;
    let mut out = vec![0u8; total];
    let mut extractor = Extractor::new();
    let mut src_pos = usize::try_from(hdr.data_start).context("bundle data_start overflow")?;
    let mut dst_pos = 0usize;
    let chunk_size = hdr.chunk_size as usize;
    for (idx, &comp_len) in hdr.chunk_sizes.iter().enumerate() {
        let comp_len = comp_len as usize;
        if src_pos + comp_len > raw.len() {
            bail!("bundle truncated at chunk {idx}");
        }
        let uncomp_len = (total - dst_pos).min(chunk_size);
        decompress_chunk(
            &mut extractor,
            &raw[src_pos..src_pos + comp_len],
            &mut out[dst_pos..dst_pos + uncomp_len],
        )
        .with_context(|| format!("failed decompressing bundle chunk {idx}"))?;
        src_pos += comp_len;
        dst_pos += uncomp_len;
    }
    Ok(out)
}

pub(super) fn decompress_bundle_range(path: &Path, offset: u32, size: u32) -> Result<Vec<u8>> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let mut file =
        File::open(path).with_context(|| format!("failed to open bundle {}", path.display()))?;
    let hdr = read_bundle_header_from_file(&mut file)?;
    let start = u64::from(offset);
    let end = start + u64::from(size);
    if end > hdr.uncompressed_size {
        bail!(
            "requested range {start}..{end} exceeds bundle uncompressed size {}",
            hdr.uncompressed_size
        );
    }
    let chunk_sz = u64::from(hdr.chunk_size);
    let first_chunk = (start / chunk_sz) as usize;
    let last_chunk = ((end - 1) / chunk_sz) as usize;
    let skip_comp: u64 = hdr.chunk_sizes[..first_chunk]
        .iter()
        .map(|&s| u64::from(s))
        .sum();
    file.seek(SeekFrom::Start(hdr.data_start + skip_comp))?;

    let mut extractor = Extractor::new();
    let mut slice_buf = Vec::with_capacity(size as usize);
    let mut comp_buf = Vec::new();
    let mut uncomp_buf = vec![0u8; hdr.chunk_size as usize];

    for chunk_idx in first_chunk..=last_chunk {
        let comp_len = hdr.chunk_sizes[chunk_idx] as usize;
        comp_buf.resize(comp_len, 0);
        file.read_exact(&mut comp_buf)?;
        let chunk_start = (chunk_idx as u64) * chunk_sz;
        let chunk_uncomp = (hdr.uncompressed_size - chunk_start).min(chunk_sz) as usize;
        decompress_chunk(&mut extractor, &comp_buf, &mut uncomp_buf[..chunk_uncomp])?;
        let lo = start.saturating_sub(chunk_start) as usize;
        let hi = (end - chunk_start).min(chunk_uncomp as u64) as usize;
        slice_buf.extend_from_slice(&uncomp_buf[lo..hi]);
    }
    Ok(slice_buf)
}

pub(super) fn decompress_bundle_ranges(
    path: &Path,
    ranges: &[(u32, u32)],
) -> Result<Vec<Result<Vec<u8>>>> {
    if ranges.is_empty() {
        return Ok(Vec::new());
    }
    let mut file =
        File::open(path).with_context(|| format!("failed to open bundle {}", path.display()))?;
    let hdr = read_bundle_header_from_file(&mut file)?;
    let chunk_sz = u64::from(hdr.chunk_size);
    let mut chunk_offsets = Vec::with_capacity(hdr.chunk_sizes.len());
    let mut acc = hdr.data_start;
    for &sz in &hdr.chunk_sizes {
        chunk_offsets.push(acc);
        acc += u64::from(sz);
    }

    let mut extractor = Extractor::new();
    let mut comp_buf = Vec::new();
    let mut uncomp_buf = vec![0u8; hdr.chunk_size as usize];
    let mut cached_chunk: Option<(usize, usize)> = None;
    let mut file_pos: Option<u64> = None;
    let mut out = Vec::with_capacity(ranges.len());

    for &(offset, size) in ranges {
        if size == 0 {
            out.push(Ok(Vec::new()));
            continue;
        }
        let start = u64::from(offset);
        let end = start + u64::from(size);
        if end > hdr.uncompressed_size {
            out.push(Err(anyhow::anyhow!(
                "requested range {start}..{end} exceeds bundle uncompressed size {}",
                hdr.uncompressed_size
            )));
            continue;
        }
        let first_chunk = (start / chunk_sz) as usize;
        let last_chunk = ((end - 1) / chunk_sz) as usize;
        let mut slice_buf = Vec::with_capacity(size as usize);
        let mut entry_err: Option<anyhow::Error> = None;

        for chunk_idx in first_chunk..=last_chunk {
            let chunk_start = (chunk_idx as u64) * chunk_sz;
            let chunk_uncomp = match cached_chunk {
                Some((idx, len)) if idx == chunk_idx => len,
                _ => {
                    let target_pos = chunk_offsets[chunk_idx];
                    if file_pos != Some(target_pos)
                        && let Err(e) = file.seek(SeekFrom::Start(target_pos))
                    {
                        entry_err = Some(e.into());
                        break;
                    }
                    let comp_len = hdr.chunk_sizes[chunk_idx] as usize;
                    comp_buf.resize(comp_len, 0);
                    if let Err(e) = file.read_exact(&mut comp_buf) {
                        file_pos = None;
                        entry_err = Some(e.into());
                        break;
                    }
                    file_pos = Some(target_pos + comp_len as u64);
                    let len = (hdr.uncompressed_size - chunk_start).min(chunk_sz) as usize;
                    if let Err(e) =
                        decompress_chunk(&mut extractor, &comp_buf, &mut uncomp_buf[..len])
                    {
                        cached_chunk = None;
                        entry_err = Some(e);
                        break;
                    }
                    cached_chunk = Some((chunk_idx, len));
                    len
                }
            };
            let lo = start.saturating_sub(chunk_start) as usize;
            let hi = (end - chunk_start).min(chunk_uncomp as u64) as usize;
            slice_buf.extend_from_slice(&uncomp_buf[lo..hi]);
        }

        if let Some(err) = entry_err {
            out.push(Err(err));
        } else {
            out.push(Ok(slice_buf));
        }
    }

    Ok(out)
}

fn fnv1a_64_bytes(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in data {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x00000100000001b3);
    }
    hash
}

fn murmur64a(data: &[u8], seed: u64) -> u64 {
    const M: u64 = 0xc6a4a7935bd1e995;
    const R: u32 = 47;
    let len = data.len();
    let mut h = seed ^ ((len as u64).wrapping_mul(M));
    let nblocks = len / 8;
    for i in 0..nblocks {
        let mut buf = [0u8; 8];
        buf.copy_from_slice(&data[i * 8..i * 8 + 8]);
        let mut k = u64::from_le_bytes(buf);
        k = k.wrapping_mul(M);
        k ^= k >> R;
        k = k.wrapping_mul(M);
        h ^= k;
        h = h.wrapping_mul(M);
    }
    let rem = &data[nblocks * 8..];
    for (idx, &b) in rem.iter().enumerate().rev() {
        h ^= u64::from(b) << (idx * 8);
    }
    if !rem.is_empty() {
        h = h.wrapping_mul(M);
    }
    h ^= h >> R;
    h = h.wrapping_mul(M);
    h ^= h >> R;
    h
}

pub(super) fn hash_path(algo: PathHashAlgo, lower_path: &str) -> u64 {
    match algo {
        PathHashAlgo::Fnv1aPlusPlus => {
            let mut h: u64 = 0xcbf29ce484222325;
            for &b in lower_path.as_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x00000100000001b3);
            }
            for &b in b"++" {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x00000100000001b3);
            }
            h
        }
        PathHashAlgo::Fnv1aRaw => fnv1a_64_bytes(lower_path.as_bytes()),
        PathHashAlgo::Murmur64A => murmur64a(lower_path.as_bytes(), 0x1337b33f),
    }
}

pub(super) fn has_poe2_bundles(dir: &Path) -> bool {
    dir.join("Bundles2").join("_.index.bin").is_file() || dir.join("_.index.bin").is_file()
}

pub(super) fn parse_steam_library_paths(vdf_text: &str) -> Vec<PathBuf> {
    let mut prioritized = Vec::new();
    let mut others = Vec::new();
    let mut current_path: Option<String> = None;
    let mut has_poe2 = false;

    for raw_line in vdf_text.lines() {
        let line = raw_line.trim();
        if line == "}" && current_path.is_some() {
            if let Some(p) = current_path.take()
                && let Some(wsl) = windows_to_wsl_path(&p)
            {
                if has_poe2 {
                    prioritized.push(wsl);
                } else {
                    others.push(wsl);
                }
            }
            has_poe2 = false;
            continue;
        }
        let quoted: Vec<&str> = line
            .split('"')
            .enumerate()
            .filter_map(|(i, s)| (i % 2 == 1).then_some(s))
            .collect();
        if quoted.len() >= 2 {
            if quoted[0].eq_ignore_ascii_case("path") {
                current_path = Some(quoted[1].replace("\\\\", "\\"));
            } else if quoted[0] == POE2_STEAM_APP_ID {
                has_poe2 = true;
            }
        }
    }
    prioritized.extend(others);
    prioritized
}

/// Auto-discovers a local Path of Exile 2 installation directory containing `Bundles2/_.index.bin`.
pub fn discover_poe2_install_dir() -> Option<PathBuf> {
    if let Some(env_dir) = std::env::var_os("POE2_GAME_DIR") {
        let p = PathBuf::from(env_dir);
        if has_poe2_bundles(&p) {
            return Some(p);
        }
    }

    let vdf_candidates = [
        "/mnt/c/Program Files (x86)/Steam/steamapps/libraryfolders.vdf",
        "/mnt/c/Program Files (x86)/Steam/config/libraryfolders.vdf",
    ];
    for vdf_path in vdf_candidates {
        if let Ok(text) = fs::read_to_string(vdf_path) {
            for lib in parse_steam_library_paths(&text) {
                let candidate = lib.join("steamapps/common/Path of Exile 2");
                if has_poe2_bundles(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    for letter in b'c'..=b'z' {
        let drive = PathBuf::from(format!("/mnt/{}", letter as char));
        if !drive.is_dir() {
            continue;
        }
        for rel in [
            "SteamLibrary/steamapps/common/Path of Exile 2",
            "Program Files (x86)/Steam/steamapps/common/Path of Exile 2",
            "Games/Path of Exile 2",
            "Program Files (x86)/Grinding Gear Games/Path of Exile 2",
        ] {
            let cand = drive.join(rel);
            if has_poe2_bundles(&cand) {
                return Some(cand);
            }
        }
    }
    None
}
