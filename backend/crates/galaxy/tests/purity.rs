//! Build-time guard that the galaxy crate stays a pure library (the Rust
//! counterpart of the Java `GalaxyPurityTest`): its manifest may only depend
//! on the small allow-list of I/O-free crates, and its sources may not reach
//! for I/O, time, threads, randomness or hash-ordered collections.

use std::path::Path;

const ALLOWED_DEPENDENCIES: [&str; 3] = ["libm", "serde", "thiserror"];

const BANNED_IN_SOURCES: [&str; 12] = [
    "std::fs",
    "std::io",
    "std::net",
    "std::env",
    "std::process",
    "std::thread",
    "std::time",
    "std::sync",
    "HashMap",
    "HashSet",
    "unsafe ",
    "stellar_engine",
];

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

#[test]
fn manifest_has_only_pure_dependencies() {
    let manifest = read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"));
    let section = manifest
        .split("\n[dependencies]\n")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .expect("a [dependencies] section");
    let deps: Vec<&str> = section
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split(['=', ' ', '.']).next())
        .collect();
    assert!(!deps.is_empty());
    for dep in deps {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&dep),
            "`{dep}` is not an approved dependency of the pure galaxy crate"
        );
    }
}

#[test]
fn sources_use_no_io_or_nondeterministic_apis() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut checked = 0;
    for entry in std::fs::read_dir(&src).expect("src directory") {
        let path = entry.expect("directory entry").path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = read(&path);
        // Unit tests may use whatever they like; only production code is policed.
        let production = text.split("#[cfg(test)]").next().unwrap_or_default();
        for banned in BANNED_IN_SOURCES {
            assert!(
                !production.contains(banned),
                "{} must not use `{banned}`",
                path.display()
            );
        }
        checked += 1;
    }
    assert!(
        checked >= 10,
        "expected to scan the whole crate, saw {checked} files"
    );
}
