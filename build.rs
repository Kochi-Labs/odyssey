// Keep infrequently used functions together, away from ordinary folder startup.
// This is a layout hint only. Unmatched functions keep their normal placement,
// including when the compiler changes its symbol mangling.
use std::{env, fmt::Write, fs, path::PathBuf, process::Command};

fn section(script: &mut String, name: &str, symbols: &[&str]) {
    write!(script, "  .{name}_text ALIGN(4096) : {{ *(").unwrap();
    for symbol in symbols {
        write!(script, " .text.*{symbol}*").unwrap();
    }
    script.push_str(" ) }\n");
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Use the same scalable icon for portable builds and desktop installs.
    println!("cargo::rerun-if-changed=data/odyssey.gresource.xml");
    println!("cargo::rerun-if-changed=data/io.github.kochi_labs.Odyssey.svg");
    let resource = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("odyssey.gresource");
    let status = Command::new("glib-compile-resources")
        .args(["--sourcedir=data", "data/odyssey.gresource.xml", "--target"])
        .arg(resource)
        .status()
        .expect("install the GLib development tools to build Odyssey's icons");
    assert!(status.success(), "could not compile Odyssey's icons");

    println!("cargo::rerun-if-env-changed=ODYSSEY_DEFAULT_LAYOUT");
    if env::var("TARGET").as_deref() != Ok("x86_64-unknown-linux-gnu")
        || env::var("PROFILE").as_deref() != Ok("release")
        || env::var_os("ODYSSEY_DEFAULT_LAYOUT").is_some()
    {
        return;
    }

    // Rust paths encode identifier lengths. Qualify short application names
    // to avoid moving common library code such as std::sync out of the hot path.
    let mut layout = String::from("SECTIONS {\n");
    section(
        &mut layout,
        "archive",
        &[
            "7archive",
            "sevenz_rust2",
            "rars",
            "lzma_rust2",
            "ruzstd",
            "3zip",
            "3tar",
        ],
    );
    section(
        &mut layout,
        "tools",
        &[
            "regex_automata",
            "regex_syntax",
            "5regex",
            "flate2",
            "zlib_rs",
            "3png",
            "10duplicates",
            "7convert",
            "14custom_actions",
            "7inspect",
            "8job_copy",
            "14local_recovery",
            "8transfer",
            "7pattern",
            "8trash_ui",
            "9open_with",
            "8terminal",
            "7desktop",
            "7odyssey4sync",
            "7odyssey4edit",
            "7odyssey4undo",
            "7odyssey6search",
            "7odyssey7network",
        ],
    );
    layout.push_str("} INSERT BEFORE .text;\n");
    let script = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("layout.ld");
    fs::write(&script, layout).expect("write Odyssey release layout");
    println!(
        "cargo::rustc-link-arg-bin=odyssey=-Wl,-T,{}",
        script.display()
    );
}
