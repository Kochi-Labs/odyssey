//! Support commands must work on machines without a running graphical session.
use std::process::Command;

#[test]
fn headless_version_and_diagnostics_are_self_contained() {
    for flag in ["--version", "--diagnostics", "--help"] {
        let result = Command::new(env!("CARGO_BIN_EXE_odyssey"))
            .env_clear()
            .env("HOME", "/private/test-user")
            .arg(flag)
            .output()
            .unwrap();
        assert!(result.status.success(), "{flag}: {:?}", result.stderr);
        let output = String::from_utf8(result.stdout).unwrap();
        assert!(!output.contains("/private"));
        match flag {
            "--version" => assert_eq!(output, format!("Odyssey {}\n", env!("CARGO_PKG_VERSION"))),
            "--diagnostics" => {
                for (feature, enabled) in [
                    ("Content index", cfg!(feature = "content-index")),
                    ("Terminal panel", cfg!(feature = "terminal-panel")),
                ] {
                    let state = if enabled { "compiled" } else { "omitted" };
                    assert!(
                        output
                            .lines()
                            .any(|line| line == format!("{feature} {state}"))
                    );
                }
                assert!(output.contains("GTK 4.") && output.contains(std::env::consts::ARCH))
            }
            _ => assert!(output.contains("--diagnostics")),
        }
    }
}
