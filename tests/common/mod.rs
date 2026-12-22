use std::{path::PathBuf, process::Command};

// Test binaries can live outside the selected profile directory. Ask Cargo
// where it wrote the real installer before redirecting HOME for the fixture.
pub fn installer() -> PathBuf {
    let mut build = Command::new(env!("CARGO"));
    build.args([
        "build",
        "--locked",
        "--offline",
        "--example",
        "desktop-install",
        "--message-format=json-render-diagnostics",
    ]);
    if !cfg!(debug_assertions) {
        build.arg("--release");
    }
    let output = build.output().expect("start Cargo for desktop-install");
    assert!(
        output.status.success(),
        "installer build failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
        .stdout
        .split(|&byte| byte == b'\n')
        .find_map(|line| {
            let record = serde_json::from_slice::<serde_json::Value>(line).ok()?;
            if record["reason"] == "compiler-artifact"
                && record["target"]["name"] == "desktop-install"
            {
                record["executable"].as_str().map(PathBuf::from)
            } else {
                None
            }
        })
        .expect("Cargo did not report the desktop-install executable")
}
