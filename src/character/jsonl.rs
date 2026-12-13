use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub fn count_jsonl_records(path: &Path) -> usize {
    let Ok(file) = fs::File::open(path) else {
        return 0;
    };
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut count = 0usize;
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let has_content = buf.iter().any(|&b| !b.is_ascii_whitespace() && b < 0x80)
                    || std::str::from_utf8(&buf).map_or_else(
                        |_| buf.iter().any(|b| !b.is_ascii_whitespace()),
                        |s| !s.trim().is_empty(),
                    );
                if has_content {
                    count += 1;
                }
            }
            Err(_) => return 0,
        }
    }
    count
}

pub(crate) fn append_jsonl_record<T: Serialize>(
    path: &Path,
    record: &T,
    label: &str,
) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let line =
        serde_json::to_string(record).with_context(|| format!("failed to serialize {label}"))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("failed to open {} for append", path.display()))?;
    writeln!(file, "{line}")
        .with_context(|| format!("failed to write {label} to {}", path.display()))?;
    file.flush()
        .with_context(|| format!("failed to flush {}", path.display()))?;
    Ok(())
}

pub(crate) fn read_jsonl_records<T: DeserializeOwned>(path: &Path, label: &str) -> Result<Vec<T>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read {label} {}", path.display()))?;
    raw.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let trimmed = line.trim();
            (!trimmed.is_empty()).then(|| {
                serde_json::from_str(trimmed).with_context(|| {
                    format!(
                        "invalid {label} JSONL record at {}:{}",
                        path.display(),
                        idx + 1
                    )
                })
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_jsonl_records_streams_and_ignores_blank_lines() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing.jsonl");
        assert_eq!(count_jsonl_records(&missing), 0);

        let log = dir.path().join("evals.jsonl");
        fs::write(
            &log,
            "\n   \r\n{\"id\":\"loot-0001\"}\r\n\u{00a0}  \n{\"id\":\"loot-0002\"}\n{\"id\":\"loot-0003\"}",
        )
        .expect("write jsonl");
        assert_eq!(count_jsonl_records(&log), 3);
    }
}
