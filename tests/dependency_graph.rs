//! The GTK workspace job checks both graphs. Core-only builds need no app dependencies.
use std::{collections::BTreeSet, process::Command};

fn tree(package: &str, edges: &str, extra: &[&str]) -> String {
    let result = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "tree",
            "--locked",
            "--offline",
            "--edges",
            edges,
            "--prefix",
            "none",
            "--format",
            "{p}|{f}",
            "--no-dedupe",
            "--package",
            package,
        ])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn core_stays_headless_including_build_and_test_dependencies() {
    for line in tree("odyssey-core", "normal,build,dev", &[]).lines() {
        let name = line.split_whitespace().next().unwrap();
        let library = name.strip_suffix("-sys").unwrap_or(name);
        assert!(
            !matches!(
                library,
                "glib"
                    | "gio"
                    | "gobject"
                    | "gtk"
                    | "gtk4"
                    | "gdk4"
                    | "gsk4"
                    | "pango"
                    | "gdk-pixbuf"
            ),
            "unexpected desktop dependency in odyssey-core: {line}"
        );
    }
}

#[test]
fn production_dependencies_and_costly_features_are_reviewed() {
    for (package, expected) in [
        ("odyssey-core", &["rustix"][..]),
        (
            "odyssey",
            &[
                "flate2",
                "futures-channel",
                "futures-util",
                "gtk4",
                "libc",
                "odyssey-core",
                "png",
                "rustix",
                "tar",
                "tempfile",
                "zip",
            ][..],
        ),
    ] {
        let graph = tree(package, "normal,build", &["--depth", "1"]);
        let mut direct = BTreeSet::new();
        for line in graph.lines().skip(1) {
            let (id, features) = line.rsplit_once('|').unwrap();
            let name = id.split_whitespace().next().unwrap();
            direct.insert(name);
            // Check resolved features, including any enabled through other crates.
            let approved = match name {
                "gtk4" | "tar" => "",
                "flate2" => {
                    "any_impl,any_zlib,default,miniz_oxide,runtime_detection,rust_backend,zlib-rs"
                }
                "rustix" => "alloc,default,fs,std",
                "zip" => "_deflate-any,deflate-flate2,deflate-flate2-zlib-rs",
                _ => continue,
            };
            for feature in features.split(',').filter(|feature| !feature.is_empty()) {
                assert!(
                    approved.split(',').any(|item| item == feature),
                    "review new {name} feature {feature} in {package}"
                );
            }
        }
        assert_eq!(
            direct,
            expected.iter().copied().collect(),
            "review {package} dependencies"
        );
    }
}
