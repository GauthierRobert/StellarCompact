//! The engine stays pure: no clock, no unseeded randomness, no hash-ordered
//! collections, no network/process/thread/filesystem access anywhere in its
//! sources (a host reads profile files itself: `BalanceProfile::from_bytes`).

use std::fs;
use std::path::{Path, PathBuf};

const FORBIDDEN: &[&str] = &[
    "std::time",
    "SystemTime",
    "Instant::",
    "HashMap",
    "HashSet",
    "std::net",
    "std::env",
    "std::process",
    "std::thread",
    "std::sync",
    "rand::",
    "tokio",
    "println!",
    "unsafe ",
];

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn sources_use_nothing_impure() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_sources(&root, &mut files);
    assert!(
        files.len() > 20,
        "source tree not found at {}",
        root.display()
    );

    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        let name = file.strip_prefix(&root).unwrap().display().to_string();
        for token in FORBIDDEN {
            assert!(!text.contains(token), "{name} must not use `{token}`");
        }
        for token in ["std::fs", "std::path", "std::io", "File::"] {
            assert!(
                !text.contains(token),
                "{name} must not touch the filesystem (`{token}`)"
            );
        }
    }
}

#[test]
fn dependencies_are_the_pure_set() {
    let manifest = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let deps: Vec<&str> = manifest
        .split("[dependencies]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name.trim()))
        .collect();
    assert_eq!(
        deps,
        ["serde", "serde_json", "thiserror", "libm", "sha2", "hex"]
    );
}
