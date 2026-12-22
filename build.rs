// Arrange codec functions together so opening a regular folder touches fewer
// pages of executable code. This is a layout hint only. No sections are
// discarded, and the default layout is retained for other targets.
use std::{env, path::PathBuf};
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/archive/layout.ld");
    println!("cargo::rerun-if-env-changed=ODYSSEY_DEFAULT_LAYOUT");
    if env::var("TARGET").as_deref() != Ok("x86_64-unknown-linux-gnu")
        || env::var("PROFILE").as_deref() != Ok("release")
        || env::var_os("ODYSSEY_DEFAULT_LAYOUT").is_some()
    {
        return;
    }
    let script =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("src/archive/layout.ld");
    println!(
        "cargo::rustc-link-arg-bin=odyssey=-Wl,-T,{}",
        script.display()
    );
}
