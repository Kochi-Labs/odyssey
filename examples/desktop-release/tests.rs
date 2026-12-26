//! Synthetic fixtures exercise the gate without talking to a desktop.
use super::*;

fn fixtures() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, ..) in DESKTOPS {
        write_new(
            &dir.path().join(format!("{name}.json")),
            &json!({
                "desktop": name, "binary": "test-build", "session": "wayland",
                "completed": "2026-01-01T00:00:00Z", "passed": check_names(false),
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
    verify(folder, "test-build", &DESKTOPS).unwrap();
    fs::remove_file(folder.join("CINNAMON.json")).unwrap();
    fs::copy(folder.join("KDE.json"), folder.join("GNOME.json")).unwrap();
    let failed = verify(folder, "test-build", &DESKTOPS)
        .unwrap_err()
        .to_string();
    assert!(failed.contains("CINNAMON") && failed.contains("GNOME"));
    assert!(!failed.contains("KDE"));
    assert!(
        verify(folder, "other", &DESKTOPS)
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
    verify(reports.path(), "test-build", &DESKTOPS).unwrap();

    let mut skipped = check_names(false).to_vec();
    skipped.pop();
    let mut reordered = check_names(false);
    reordered.swap(0, 1);
    for (field, invalid) in [
        ("passed", json!(skipped)),
        ("passed", json!(reordered)),
        ("completed", json!("")),
        ("completed", json!("pending")),
        ("session", json!("tty")),
        ("binary", json!("other")),
    ] {
        let mut bad = data.clone();
        bad[field] = invalid;
        fs::write(&path, bad.to_string()).unwrap();
        assert!(
            verify(reports.path(), "test-build", &DESKTOPS)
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
    verify(reports.path(), "test-build", &DESKTOPS).unwrap();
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

#[test]
fn compositors_need_wayland_and_may_start_without_a_handler() {
    for name in ["Hyprland", "sway"] {
        let (name, ..) = desktop(name).unwrap();
        assert!(!valid_session(name, "x11"));
        assert!(valid_session(name, "wayland"));
    }
    let mut state = json!({"binary":"expected","shell":"42","bus":"first","previous":""});
    assert_eq!(
        prior_handler(&state, "expected", "43", "second").unwrap(),
        ""
    );
    for bad in [Value::Null, json!(HANDLER)] {
        state["previous"] = bad;
        assert!(prior_handler(&state, "expected", "43", "second").is_err());
    }
    let reports = fixtures();
    fs::remove_file(reports.path().join("SWAY.json")).unwrap();
    verify(reports.path(), "test-build", &DESKTOPS[..4]).unwrap();
    assert!(verify(reports.path(), "test-build", &DESKTOPS).is_err());
}

fn manifest() -> Value {
    let mut claims = vec![];
    for (desktop, ..) in DESKTOPS {
        let native = match desktop {
            "GNOME" => vec!["fedora-rpm", "ubuntu-deb"],
            "KDE" => vec!["fedora-rpm"],
            "XFCE" => vec!["debian-deb"],
            "CINNAMON" => vec!["linuxmint-deb"],
            _ => vec!["arch"],
        };
        for target in native.into_iter().chain(["flatpak", "appimage"]) {
            let artifact =
                glib::compute_checksum_for_data(glib::ChecksumType::Sha256, target.as_bytes())
                    .unwrap();
            claims.push(json!({
                "target":target,"desktop":desktop,"session":"wayland","artifact":artifact.as_str(),
                "binary":if portable(target) {"c".repeat(64)} else {"d".repeat(64)},
            }));
        }
    }
    let mut second = claims[0].clone();
    second["session"] = json!("x11");
    claims.push(second);
    json!({"source":"a".repeat(64),"lock":"b".repeat(64),"claims":claims})
}

#[test]
fn distribution_must_match_every_claim_and_contain_only_regular_packages() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("release.json");
    let packages = tmp.path().join("packages");
    fs::create_dir(&packages).unwrap();
    let mut plan = manifest();
    write_new(&path, &plan).unwrap();
    let matrix = matrix::Matrix::read(&path).unwrap();
    let files = [
        ("fedora-rpm", "rpm"),
        ("debian-deb", "deb"),
        ("ubuntu-deb", "deb"),
        ("linuxmint-deb", "deb"),
        ("arch", "pkg.tar.zst"),
        ("flatpak", "flatpak"),
        ("appimage", "AppImage"),
    ];
    let mut last = packages.clone();
    for (target, suffix) in files {
        assert!(matrix.verify_packages(&packages).is_err());
        last = packages.join(format!(
            "odyssey-{}-{target}.{suffix}",
            env!("CARGO_PKG_VERSION")
        ));
        fs::write(&last, target).unwrap();
    }
    matrix.verify_packages(&packages).unwrap();
    let extra = packages.join(".old");
    fs::write(&extra, "extra").unwrap();
    assert!(matrix.verify_packages(&packages).is_err());
    fs::remove_file(extra).unwrap();
    fs::write(&last, "different bytes").unwrap();
    assert!(matrix.verify_packages(&packages).is_err());
    let other = tmp.path().join("other");
    fs::write(&other, "appimage").unwrap();
    fs::remove_file(&last).unwrap();
    std::os::unix::fs::symlink(&other, &last).unwrap();
    assert!(matrix.verify_packages(&packages).is_err());
    fs::remove_file(&last).unwrap();
    fs::rename(other, last).unwrap();
    plan["claims"][19]["artifact"] = json!("9".repeat(64));
    fs::write(&path, plan.to_string()).unwrap();
    assert!(
        matrix::Matrix::read(&path)
            .unwrap()
            .verify_packages(&packages)
            .is_err()
    );
}

#[test]
fn manifest_must_cover_each_target_and_distinguish_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("release.json");
    let mut data = manifest();
    fs::write(&path, data.to_string()).unwrap();
    matrix::Matrix::read(&path).unwrap();
    data["claims"][19]["binary"] = json!("f".repeat(64));
    fs::write(&path, data.to_string()).unwrap();
    assert!(matrix::Matrix::read(&path).is_err());
    data["claims"][19] = data["claims"][0].clone();
    fs::write(&path, data.to_string()).unwrap();
    assert!(matrix::Matrix::read(&path).is_err());
    data["claims"].as_array_mut().unwrap().truncate(18);
    fs::write(&path, data.to_string()).unwrap();
    assert!(matrix::Matrix::read(&path).is_err());
}

#[test]
fn reports_are_bound_to_the_manifest_package_build_and_session() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("reports");
    fs::create_dir(&folder).unwrap();
    let package = dir.path().join("package");

    let path = dir.path().join("release.json");
    let mut data = manifest();
    write_new(&path, &data).unwrap();
    let matrix = matrix::Matrix::read(&path).unwrap();
    for claim in data["claims"].as_array().unwrap() {
        let target = claim["target"].as_str().unwrap();
        let desktop = claim["desktop"].as_str().unwrap();
        let session = claim["session"].as_str().unwrap();
        let binary = claim["binary"].as_str().unwrap();
        let key = format!("{target}-{desktop}-{session}");
        fs::write(&package, target).unwrap();
        let release = matrix.select(&key, binary, &package).unwrap();
        let report = json!({
            "release":release,"desktop":desktop,"session":session,"binary":binary,
            "host":target.split('-').next().unwrap(),"peer":"nemo","previous":"",
            "payload":"e".repeat(64),
            "completed":"2026-01-01T00:00:00Z", "passed":check_names(portable(target)),
        });
        write_new(&folder.join(format!("{key}.json")), &report).unwrap();
    }
    matrix.verify(&folder).unwrap();
    let key = "fedora-rpm-KDE-x11";
    let report = folder.join(format!("{key}.json"));
    let good = read_json(&report).unwrap();
    assert!(matrix.select(key, "wrong", &package).is_err());
    fs::write(&package, "changed").unwrap();
    assert!(
        matrix
            .select(key, good["binary"].as_str().unwrap(), &package)
            .is_err()
    );
    for (field, bad) in [
        ("session", json!("wayland")),
        ("host", json!("debian")),
        ("passed", json!(check_names(true))),
        ("release", Value::Null),
        ("previous", Value::Null),
        ("peer", json!("")),
        ("payload", Value::Null),
        ("payload", json!("not-a-digest")),
        ("payload", json!("a".repeat(64))),
    ] {
        let mut altered = good.clone();
        altered[field] = bad;
        fs::write(&report, altered.to_string()).unwrap();
        assert!(matrix.verify(&folder).is_err(), "{field}");
    }
    fs::write(&report, good.to_string()).unwrap();
    data["source"] = json!("f".repeat(64));
    fs::write(&path, data.to_string()).unwrap();
    assert!(
        matrix::Matrix::read(&path)
            .unwrap()
            .verify(&folder)
            .is_err()
    );
    fs::copy(&report, folder.join("duplicate.json")).unwrap();
    assert!(matrix.verify(&folder).is_err());
    fs::remove_file(folder.join("duplicate.json")).unwrap();
    fs::remove_file(&report).unwrap();
    assert!(matrix.verify(&folder).is_err());
}
