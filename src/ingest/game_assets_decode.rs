use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use image::codecs::webp::WebPEncoder;
use image::imageops::FilterType;
use image::{ColorType, DynamicImage, ImageEncoder};
use image_dds::ddsfile::Dds;

use super::bundles::{BundleArchive, BundleFileEntry, normalize_virtual_path};
use super::util::sha256_hex;

const MAX_ICON_DIMENSION: u32 = 256;

/// Summary of DDS-to-WebP texture decoding during `extract-assets`.
#[derive(Debug, Clone, Default)]
pub struct DecodeStats {
    pub decoded: usize,
    pub reused: usize,
    pub missing: usize,
    pub failed: usize,
    pub bytes_written: u64,
}

/// Maps a normalized game virtual DDS path (e.g. `art/2dart/skillicons/foo.dds`) to its relative
/// WebP cache path (`icons/<hash>.webp`).
pub fn icon_rel_path_for_dds(dds_virtual_path: &str) -> String {
    let norm = normalize_virtual_path(dds_virtual_path);
    let digest = sha256_hex(norm.as_bytes());
    format!("icons/{}.webp", &digest[..16])
}

fn composite_poe_flask_strip(rgba: &image::RgbaImage) -> image::RgbaImage {
    let (w, h) = rgba.dimensions();
    let frame_w = w / 3;
    let mut out = image::RgbaImage::new(frame_w, h);
    for y in 0..h {
        for x in 0..frame_w {
            let top = rgba.get_pixel(x, y).0;
            let liq = rgba.get_pixel(x + frame_w * 2, y).0;
            let ta = f32::from(top[3]) / 255.0;
            let la = f32::from(liq[3]) / 255.0;
            let oa = ta + la * (1.0 - ta);
            let mut px = [0u8; 4];
            if oa > 0.0 {
                for c in 0..3 {
                    let premul = f32::from(top[c]) * ta + f32::from(liq[c]) * la * (1.0 - ta);
                    px[c] = (premul / oa).clamp(0.0, 255.0) as u8;
                }
                px[3] = (oa * 255.0).clamp(0.0, 255.0) as u8;
            }
            out.put_pixel(x, y, image::Rgba(px));
        }
    }
    out
}

/// Decodes raw DDS bytes into a bounded RGBA lossless WebP buffer.
pub fn dds_bytes_to_webp(dds_bytes: &[u8], virtual_path: &str) -> Result<Vec<u8>> {
    let mut cursor = Cursor::new(dds_bytes);
    let dds = Dds::read(&mut cursor).context("failed to parse DDS header")?;
    let mut rgba = image_dds::image_from_dds(&dds, 0).context("failed to decode DDS surface")?;
    let (rw, rh) = rgba.dimensions();
    if virtual_path.contains("/flasks/") && rw >= 3 && rh > 0 {
        let ratio = rw as f32 / rh as f32;
        if (1.2..=1.85).contains(&ratio) {
            rgba = composite_poe_flask_strip(&rgba);
        }
    }
    let bounded = if rgba.width() > MAX_ICON_DIMENSION || rgba.height() > MAX_ICON_DIMENSION {
        DynamicImage::ImageRgba8(rgba)
            .resize(MAX_ICON_DIMENSION, MAX_ICON_DIMENSION, FilterType::Lanczos3)
            .to_rgba8()
    } else {
        rgba
    };
    let (w, h) = bounded.dimensions();
    let mut out = Vec::with_capacity((w as usize * h as usize) / 2);
    WebPEncoder::new_lossless(&mut out)
        .write_image(bounded.as_raw(), w, h, ColorType::Rgba8.into())
        .context("failed to encode lossless WebP")?;
    Ok(out)
}

/// Extracts and decodes all requested virtual DDS paths in parallel into `out_dir/icons/`.
/// Returns a map from normalized DDS virtual path to relative icon path (`icons/<hash>.webp`)
/// for every texture that succeeded or already existed on disk.
pub fn extract_dds_icons_parallel(
    archive: &BundleArchive,
    dds_paths: &[String],
    out_dir: &Path,
    force: bool,
) -> Result<(BTreeMap<String, String>, DecodeStats)> {
    let icons_dir = out_dir.join("icons");
    fs::create_dir_all(&icons_dir)
        .with_context(|| format!("failed to create {}", icons_dir.display()))?;

    let mut work: Vec<(String, String, BundleFileEntry)> = Vec::new();
    let mut resolved: BTreeMap<String, String> = BTreeMap::new();
    let mut stats = DecodeStats::default();
    let mut seen: HashMap<String, ()> = HashMap::new();

    for raw in dds_paths {
        let norm = normalize_virtual_path(raw);
        if norm.is_empty() || seen.insert(norm.clone(), ()).is_some() {
            continue;
        }
        let rel = icon_rel_path_for_dds(&norm);
        let full = out_dir.join(&rel);
        if !force && full.is_file() {
            stats.reused += 1;
            resolved.insert(norm, rel);
            continue;
        }
        let Some(entry) = archive.lookup(&norm) else {
            stats.missing += 1;
            continue;
        };
        work.push((norm, rel, entry));
    }

    work.sort_by_key(|(_, _, e)| (e.bundle_index, e.offset));

    type DecodeItem = (String, String, BundleFileEntry);
    let mut groups: Vec<(u32, Vec<DecodeItem>)> = Vec::new();
    for item in work {
        let bidx = item.2.bundle_index;
        if let Some(last) = groups.last_mut()
            && last.0 == bidx
        {
            last.1.push(item);
        } else {
            groups.push((bidx, vec![item]));
        }
    }

    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 8))
        .unwrap_or(4);
    let next_group = std::sync::atomic::AtomicUsize::new(0);
    let ok_map: Mutex<Vec<(String, String, u64)>> = Mutex::new(Vec::new());
    let fail_count = std::sync::atomic::AtomicUsize::new(0);

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut local_ok: Vec<(String, String, u64)> = Vec::new();
                loop {
                    let g = next_group.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((bidx, items)) = groups.get(g) else {
                        break;
                    };
                    let entries: Vec<BundleFileEntry> = items.iter().map(|(_, _, e)| *e).collect();
                    let raw_results = match archive.read_bundle_entries(*bidx, &entries) {
                        Ok(r) => r,
                        Err(_) => {
                            fail_count.fetch_add(items.len(), std::sync::atomic::Ordering::Relaxed);
                            continue;
                        }
                    };
                    for ((norm, rel, _), raw_res) in items.iter().zip(raw_results) {
                        let res = raw_res
                            .and_then(|raw| dds_bytes_to_webp(&raw, norm))
                            .and_then(|webp| {
                                let dst = out_dir.join(rel);
                                fs::write(&dst, &webp)?;
                                Ok(webp.len() as u64)
                            });
                        match res {
                            Ok(nbytes) => local_ok.push((norm.clone(), rel.clone(), nbytes)),
                            Err(_) => {
                                fail_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                    }
                }
                if !local_ok.is_empty()
                    && let Ok(mut guard) = ok_map.lock()
                {
                    guard.extend(local_ok);
                }
            });
        }
    });

    if let Ok(done) = ok_map.into_inner() {
        for (norm, rel, nbytes) in done {
            stats.decoded += 1;
            stats.bytes_written += nbytes;
            resolved.insert(norm, rel);
        }
    }
    stats.failed = fail_count.load(std::sync::atomic::Ordering::Relaxed);

    Ok((resolved, stats))
}
