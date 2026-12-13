use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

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
