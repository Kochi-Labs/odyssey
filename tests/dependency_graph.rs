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
                "lzma-rust2",
                "odyssey-core",
                "png",
                "rars",
                "regex",
                "rustix",
                "ruzstd",
                "sevenz-rust2",
                "tar",
                "tempfile",
                "zip",
            ][..],
        ),
    ] {
        let full = package == "odyssey"
            && (cfg!(feature = "terminal-panel") || cfg!(feature = "content-index"));
        let mut args = vec!["--depth", "1"];
        if full {
            args.push("--all-features");
        }
        let graph = tree(package, "normal,build", &args);
        let mut direct = BTreeSet::new();
        for line in graph.lines().skip(1) {
            let (id, features) = line.rsplit_once('|').unwrap();
            let name = id.split_whitespace().next().unwrap();
            direct.insert(name);
            // Check resolved features, including any enabled through other crates.
            let approved = match name {
                "gtk4" | "tar" | "rars" | "vte4-sys" | "rusqlite" => "",
                "flate2" => {
                    "any_impl,any_zlib,default,miniz_oxide,runtime_detection,rust_backend,zlib-rs"
                }
                "lzma-rust2" => "encoder,optimization,sha2,std,xz",
                "sevenz-rust2" => "aes256,compress",
                // Filename patterns need Unicode classes and case folding. Keep the
                // optional full DFA tables and performance cache features disabled.
                "regex" => concat!(
                    "perf-dfa,perf-inline,perf-literal,std,unicode,unicode-age,unicode-bool,",
                    "unicode-case,unicode-gencat,unicode-perl,unicode-script,unicode-segment"
                ),
                "ruzstd" => "default,hash,std",
                "rustix" => "alloc,default,fs,std",
                "zip" => "_deflate-any,aes-crypto,deflate-flate2,deflate-flate2-zlib-rs",
                _ => continue,
            };
            for feature in features.split(',').filter(|feature| !feature.is_empty()) {
                assert!(
                    approved.split(',').any(|item| item == feature),
                    "review new {name} feature {feature} in {package}"
                );
            }
        }
        let mut approved: BTreeSet<_> = expected.iter().copied().collect();
        if full {
            approved.extend(["rusqlite", "vte4-sys"]);
        }
        assert_eq!(direct, approved, "review {package} dependencies");
    }
}

#[test]
fn archive_decoders_do_not_link_native_codecs() {
    for codec in [
        "zip",
        "flate2",
        "tar",
        "lzma-rust2",
        "rars",
        "ruzstd",
        "sevenz-rust2",
    ] {
        for line in tree(codec, "normal,build", &[]).lines() {
            let name = line.split_whitespace().next().unwrap();
            assert!(
                !matches!(
                    name,
                    "cc" | "cmake"
                        | "pkg-config"
                        | "zstd-sys"
                        | "lzma-sys"
                        | "bzip2-sys"
                        | "libz-sys"
                        | "libz-ng-sys"
                        | "unrar_sys"
                ),
                "Review native dependency of {codec}: {line}"
            );
        }
    }
}
