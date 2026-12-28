//! Writes the list of what this build is made of for the About view: the crates the `sharex` executable is built from for
//! this target, as Cargo resolved them, and the Rust compiler's version. Nothing is typed by hand.

use std::{collections::BTreeSet, env, fs, path::Path, process::Command};

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR");
    let root = Path::new(&manifest_dir).join("../..");
    println!("cargo:rerun-if-changed=build.rs");
    for file in ["Cargo.lock", "Cargo.toml"] {
        println!("cargo:rerun-if-changed={}", root.join(file).display());
    }
    // A feature or a dependency's kind can change in a crate's manifest without changing Cargo.lock.
    for entry in fs::read_dir(root.join("crates"))
        .expect("the crates folder")
        .flatten()
    {
        let manifest = entry.path().join("Cargo.toml");
        if manifest.is_file() {
            println!("cargo:rerun-if-changed={}", manifest.display());
        }
    }

    // `cargo tree` with normal dependencies only: no development, build or procedural macro crates, and none of other
    // targets. It needs nothing that the build itself has not downloaded, so it works offline.
    let target = env::var("TARGET").expect("Cargo sets TARGET");
    let tree = run(
        Command::new(env::var_os("CARGO").expect("Cargo sets CARGO"))
            .args([
                "tree",
                "--locked",
                "--offline",
                "--package",
                "sharex",
                "--edges",
                "normal,no-proc-macro",
            ])
            .args([
                "--target", &target, "--prefix", "none", "--format", "{p}", "--color", "never",
            ])
            .arg("--manifest-path")
            .arg(root.join("Cargo.toml")),
    );

    let mut components = BTreeSet::new();
    let mut nsh_commit = None;
    for line in tree.lines() {
        // `name v1.2.3`, then for some `(source)` and `(*)` (listed before).
        let mut words = line.split_whitespace();
        let (Some(name), Some(version)) =
            (words.next(), words.next().and_then(|v| v.strip_prefix('v')))
        else {
            continue;
        };
        // Only the name, version and commit leave this script: a source can be a path in the builder's home folder.
        if name == "nsh-core" {
            nsh_commit = line
                .split_once("github.com/ShareX/nsh?rev=")
                .map(|(_, rest)| {
                    rest.chars()
                        .take_while(char::is_ascii_hexdigit)
                        .collect::<String>()
                });
        }
        components.insert((name.to_owned(), version.to_owned()));
    }
    let nsh_version = components
        .iter()
        .find(|(name, _)| name == "nsh-core")
        .map(|(_, v)| v.clone());
    let nsh_version = nsh_version.expect("nsh-core is a dependency of sharex");
    let nsh_commit =
        nsh_commit.expect("nsh-core comes from github.com/ShareX/nsh at a pinned commit");

    let rustc = run(Command::new(env::var_os("RUSTC").expect("Cargo sets RUSTC")).arg("--version"));
    // `rustc 1.99.0 (abc 2026-01-01)`
    let rustc = rustc
        .split_whitespace()
        .nth(1)
        .unwrap_or("unknown")
        .to_owned();

    let mut out = format!(
        "pub const NSH_VERSION: &str = {nsh_version:?};\n\
         pub const NSH_COMMIT: &str = {nsh_commit:?};\n\
         pub const RUSTC_VERSION: &str = {rustc:?};\n\
         pub const COMPONENTS: &[(&str, &str)] = &[\n"
    );
    for (name, version) in &components {
        out.push_str(&format!("    ({name:?}, {version:?}),\n"));
    }
    out.push_str("];\n");
    let path =
        Path::new(&env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join("components.rs");
    fs::write(path, out).expect("components.rs");
}

fn run(command: &mut Command) -> String {
    let output = command
        .output()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    assert!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 output")
}
