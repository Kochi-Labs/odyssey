//! Synthetic fixtures exercise the gate without talking to a desktop.
use super::*;

fn fixtures() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, ..) in DESKTOPS {
        write_new(
            &dir.path().join(format!("{name}.json")),
            &json!({
                "desktop": name, "binary": "test-build", "session": "wayland",
                "completed": "2026-01-01T00:00:00Z", "passed": check_names(),
            }),
        )
        .unwrap();
    }
    dir
}

#[test]
fn requires_all_desktops_and_the_same_build() {
    let reports = fixtures();
    let folder = reports.path();
    verify(folder, "test-build").unwrap();
    fs::remove_file(folder.join("CINNAMON.json")).unwrap();
    fs::copy(folder.join("KDE.json"), folder.join("GNOME.json")).unwrap();
    let failed = verify(folder, "test-build").unwrap_err().to_string();
    assert!(failed.contains("CINNAMON") && failed.contains("GNOME"));
    assert!(!failed.contains("KDE"));
    assert!(
        verify(folder, "other")
            .unwrap_err()
            .to_string()
            .contains("KDE")
    );
}

#[test]
fn rejects_missing_or_reordered_steps_and_invalid_sessions() {
    let reports = fixtures();
    let path = reports.path().join("XFCE.json");
    let mut data = read_json(&path).unwrap();
    data["session"] = json!("x11");
    fs::write(&path, data.to_string()).unwrap();
    verify(reports.path(), "test-build").unwrap();

    let mut skipped = check_names().to_vec();
    skipped.pop();
    let mut reordered = check_names();
    reordered.swap(0, 1);
    for (field, invalid) in [
        ("passed", json!(skipped)),
        ("passed", json!(reordered)),
        ("completed", json!("")),
        ("session", json!("tty")),
        ("binary", json!("other")),
    ] {
        let mut bad = data.clone();
        bad[field] = invalid;
        fs::write(&path, bad.to_string()).unwrap();
        assert!(
            verify(reports.path(), "test-build")
                .unwrap_err()
                .to_string()
                .contains("XFCE")
        );
    }
}

#[test]
fn cannot_overwrite_an_existing_report() {
    let reports = fixtures();
    let path = reports.path().join("KDE.json");
    assert!(write_new(&path, &json!({})).is_err());
    verify(reports.path(), "test-build").unwrap();
}

#[test]
fn desktop_aliases_and_new_login_are_required() {
    assert_eq!(desktop("ubuntu:GNOME").unwrap().0, "GNOME");
    assert_eq!(desktop("X-Cinnamon").unwrap().0, "CINNAMON");
    assert!(desktop("other").is_err());
    let state = json!({"binary":"expected","previous":"stock.desktop","shell":"42","bus":"first"});
    assert_eq!(
        prior_handler(&state, "expected", "43", "second").unwrap(),
        "stock.desktop"
    );
    assert!(prior_handler(&state, "wrong", "43", "second").is_err());
    assert!(prior_handler(&state, "expected", "42", "second").is_err());
    assert!(prior_handler(&state, "expected", "43", "first").is_err());
    assert!(prior_handler(&json!({"binary":"expected"}), "expected", "43", "second").is_err());
}
