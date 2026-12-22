use std::{path::PathBuf, process::Command};

// Cargo builds examples as test harnesses during cargo test. Build the real
// installer before redirecting HOME or starting the private session bus.
pub fn installer() -> PathBuf {
    let profile = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_owned();
    let mut build = Command::new(env!("CARGO"));
    build.args([
        "build",
        "--locked",
        "--offline",
        "--example",
        "desktop-install",
    ]);
    if profile.ends_with("release") {
        build.arg("--release");
    }
    assert!(build.status().unwrap().success());
    profile.join("examples/desktop-install")
}
