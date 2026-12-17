#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn features_in(cfg: &str) -> Vec<String> {
    cfg.split("feature")
        .skip(1)
        .filter_map(|rest| {
            let rest = rest.trim_start().strip_prefix('=')?.trim_start();
            let rest = rest.strip_prefix('"')?;
            Some(rest[..rest.find('"')?].to_string())
        })
        .collect()
}

fn gated_items() -> BTreeMap<String, Vec<String>> {
    let lib = std::fs::read_to_string(manifest_dir().join("src/lib.rs")).unwrap();
    let mut items = BTreeMap::new();
    let mut pending: Vec<String> = Vec::new();
    for line in lib.lines().map(str::trim) {
        if line.starts_with("#[cfg(") {
            pending = features_in(line);
            continue;
        }
        if !pending.is_empty() {
            if let Some(name) = line.strip_prefix("pub mod ") {
                items.insert(name.trim_end_matches(';').to_string(), pending.clone());
            } else if let Some(path) = line.strip_prefix("pub use ") {
                let path = path.trim_end_matches(';');
                let names = match path.find('{') {
                    Some(open) => path[open + 1..path.len() - 1].to_string(),
                    None => path.rsplit("::").next().unwrap().to_string(),
                };
                for name in names.split(',').map(str::trim) {
                    items.insert(name.to_string(), pending.clone());
                }
            }
        }
        pending.clear();
    }
    items
}

fn required_features() -> BTreeMap<(String, String), Vec<String>> {
    let manifest = std::fs::read_to_string(manifest_dir().join("Cargo.toml")).unwrap();
    let mut targets = BTreeMap::new();
    let mut kind = String::new();
    let mut name = String::new();
    for line in manifest.lines().map(str::trim) {
        match line {
            "[[test]]" => kind = "tests".into(),
            "[[example]]" => kind = "examples".into(),
            l if l.starts_with('[') => kind.clear(),
            l if !kind.is_empty() && l.starts_with("name") => {
                name = l.split('"').nth(1).unwrap().to_string();
                targets.insert((kind.clone(), name.clone()), Vec::new());
            }
            l if !kind.is_empty() && l.starts_with("required-features") => {
                let list = l.split('"').skip(1).step_by(2).map(String::from);
                targets.insert((kind.clone(), name.clone()), list.collect());
            }
            _ => {}
        }
    }
    targets
}

fn uses(source: &str, item: &str) -> bool {
    let direct = format!("hwmedia::{item}");
    source.match_indices(&direct).any(|(at, _)| {
        let next = source[at + direct.len()..].chars().next();
        !matches!(next, Some(c) if c.is_alphanumeric() || c == '_')
    }) || source.split("use hwmedia::{").skip(1).any(|group| {
        group[..group.find('}').unwrap_or(group.len())]
            .split(',')
            .any(|name| name.trim() == item)
    })
}

fn sources(dir: &str) -> Vec<(String, String)> {
    let mut found: Vec<_> = std::fs::read_dir(manifest_dir().join(dir))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "rs"))
        .map(|path: PathBuf| {
            let stem = Path::new(&path).file_stem().unwrap();
            (
                stem.to_string_lossy().into_owned(),
                std::fs::read_to_string(&path).unwrap(),
            )
        })
        .collect();
    found.sort();
    found
}

#[test]
fn every_target_using_a_feature_gated_item_requires_that_feature() {
    let gated = gated_items();
    assert!(gated.contains_key("nvidia"), "{gated:?}");
    assert!(gated.contains_key("NvidiaBackend"), "{gated:?}");
    let targets = required_features();
    let mut missing = Vec::new();
    for dir in ["tests", "examples"] {
        for (name, source) in sources(dir) {
            let file_gate: Vec<String> = source
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("#![cfg(") || l.starts_with("#[cfg("))
                .flat_map(features_in)
                .collect();
            let required = targets
                .get(&(dir.to_string(), name.clone()))
                .cloned()
                .unwrap_or_default();
            for (item, features) in &gated {
                if !uses(&source, item) {
                    continue;
                }
                for feature in features {
                    if !required.contains(feature) && !file_gate.contains(feature) {
                        missing.push(format!(
                            "{dir}/{name}.rs uses hwmedia::{item}, gated by feature {feature}"
                        ));
                    }
                }
            }
        }
    }
    missing.dedup();
    assert!(
        missing.is_empty(),
        "add the feature to required-features in Cargo.toml:\n{}",
        missing.join("\n")
    );
}
