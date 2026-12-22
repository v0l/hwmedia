use std::fs;
use std::path::{Path, PathBuf};

const KEY_FRAGMENTS: [&str; 5] = ["host", "user", "login", "serial", "uuid"];
const PLACEHOLDERS: [&str; 4] = ["host", "user", "", "0"];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn key_value(line: &str) -> Option<(String, String)> {
    let line = line.trim().trim_end_matches(',');
    let rest = line.strip_prefix('"')?;
    let (key, rest) = rest.split_once('"')?;
    let value = rest.trim_start().strip_prefix(':')?.trim();
    let value = value.trim_matches('"');
    Some((key.to_lowercase(), value.to_string()))
}

#[test]
fn wasapi_fixtures_hold_only_placeholder_endpoint_ids() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sink");
    let mut all = Vec::new();
    files(&root, &mut all);
    let mut leaks = Vec::new();
    let mut scanned = 0;
    for path in all {
        if path.extension().and_then(|e| e.to_str()) != Some("wasapi") {
            continue;
        }
        scanned += 1;
        let text = fs::read_to_string(&path).unwrap();
        for (number, line) in text.lines().enumerate() {
            if line.starts_with('#') {
                continue;
            }
            if has_guid_endpoint(line) {
                leaks.push(format!("{}:{}", path.display(), number + 1));
            }
        }
    }
    assert!(scanned > 0);
    assert!(leaks.is_empty(), "real endpoint ids: {leaks:?}");
}

fn has_guid_endpoint(line: &str) -> bool {
    let mut rest = line;
    while let Some(at) = rest.find("{0.0.") {
        rest = &rest[at + 5..];
        let guid = rest.split_once(".{").map(|(_, g)| g).unwrap_or("");
        let bytes = guid.as_bytes();
        let hex = |range: std::ops::Range<usize>| {
            bytes
                .get(range)
                .is_some_and(|b| b.iter().all(u8::is_ascii_hexdigit))
        };
        if hex(0..8) && bytes.get(8) == Some(&b'-') && hex(9..13) && bytes.get(13) == Some(&b'-') {
            return true;
        }
    }
    false
}

#[test]
fn sink_fixtures_hold_only_placeholder_identity_values() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sink");
    let mut all = Vec::new();
    files(&root, &mut all);
    assert!(!all.is_empty());
    let mut leaks = Vec::new();
    for path in all {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for (number, line) in text.lines().enumerate() {
            let Some((key, value)) = key_value(line) else {
                continue;
            };
            let forbidden = KEY_FRAGMENTS.iter().any(|fragment| key.contains(fragment));
            if forbidden && !PLACEHOLDERS.contains(&value.as_str()) {
                leaks.push(format!("{}:{}: {key}", path.display(), number + 1));
            }
        }
    }
    assert!(
        leaks.is_empty(),
        "identity keys with real values: {leaks:?}"
    );
}
