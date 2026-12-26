//! Check installed files from their prefix without executing the candidate.
use super::*;
use std::os::unix::fs::PermissionsExt;

fn desktop_files(target: &str) -> Vec<(String, String)> {
    let portable = portable(target);
    let command = if portable {
        "odyssey"
    } else {
        r#""/usr/bin/odyssey""#
    };
    let mut launcher = include_str!("../../data/io.github.kochi_labs.Odyssey.desktop")
        .replace("Exec=odyssey ", &format!("Exec={command} "));
    if target == "arch" {
        launcher = launcher.replace("DBusActivatable=true", "DBusActivatable=false");
    }
    let mut files = vec![
        (format!("applications/{HANDLER}"), launcher),
        (
            format!("dbus-1/services/{APP}.service"),
            include_str!("../../data/io.github.kochi_labs.Odyssey.service.in")
                .replace(r#""@BINDIR@/odyssey""#, command),
        ),
        (
            format!("icons/hicolor/scalable/apps/{APP}.svg"),
            include_str!("../../data/io.github.kochi_labs.Odyssey.svg").into(),
        ),
        (
            format!("metainfo/{APP}.metainfo.xml"),
            include_str!("../../data/io.github.kochi_labs.Odyssey.metainfo.xml").into(),
        ),
    ];
    if !portable {
        files.push((
            "xfce4/helpers/odyssey.desktop".into(),
            include_str!("../../data/odyssey.xfce.in").replace("@BINDIR@", "/usr/bin"),
        ));
    }
    files
}

fn check_catalog(bytes: &[u8], language: &str, template: &Path) -> Result<()> {
    // Ask gettext to decode the entire file. A valid catalog copied into the
    // wrong language directory would otherwise pass a format check.
    // Decode exactly the bytes included in the report, even if another
    // process replaces the installed file during verification.
    let mut catalog = tempfile::NamedTempFile::new()?;
    catalog.write_all(bytes)?;
    let output = Command::new("msgunfmt")
        .args(["--no-wrap", "--"])
        .arg(catalog.path())
        .output()
        .map_err(|err| {
            format!("Cannot run msgunfmt. Install gettext on the verifier host: {err}")
        })?;
    let header = format!(r#""Language: {language}\n""#);
    let decoded = String::from_utf8_lossy(&output.stdout);
    if !output.status.success()
        || !decoded
            .lines()
            .take_while(|line| !line.is_empty())
            .any(|line| line == header)
        || !decoded.contains("\n\nmsgid ")
    {
        return Err(format!("Invalid or misplaced {language} catalog").into());
    }
    let mut translations = tempfile::NamedTempFile::new()?;
    translations.write_all(&output.stdout)?;
    let result = Command::new("msgcmp")
        .arg("--no-fuzzy-matching")
        .arg(translations.path())
        .arg(template)
        .output()?;
    if !result.status.success() {
        return Err(format!("Incomplete {language} catalog for this release").into());
    }
    Ok(())
}

pub(super) fn verify(target: &str, binary: &Path) -> Result<String> {
    if !matrix::supported(target) || !binary.ends_with("bin/odyssey") {
        return Err("Expected a matrix target and the installed prefix/bin/odyssey".into());
    }
    let meta = binary.symlink_metadata()?;
    if !meta.is_file() || meta.len() == 0 || meta.permissions().mode() & 0o111 != 0o111 {
        return Err(format!("Missing executable permissions on {}", binary.display()).into());
    }
    // The executable digest is independently checked against the manifest.
    let share = binary.parent().unwrap().parent().unwrap().join("share");
    let mut hash = glib::Checksum::new(glib::ChecksumType::Sha256).ok_or("SHA-256 unavailable")?;
    let mut record = |name: &str| -> Result<Vec<u8>> {
        let bytes = read_regular(&share.join(name)).map_err(|e| format!("{name}: {e}"))?;
        hash.update(name.as_bytes());
        hash.update(&[0]);
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
        Ok(bytes)
    };
    for (name, expected) in desktop_files(target) {
        if record(&name)? != expected.as_bytes() {
            return Err(format!("Unexpected installed contents for {name}").into());
        }
    }
    let mut template = tempfile::NamedTempFile::new()?;
    template.write_all(include_bytes!("../../po/odyssey.pot"))?;
    for language in include_str!("../../po/LINGUAS").split_whitespace() {
        let name = format!("locale/{language}/LC_MESSAGES/odyssey.mo");
        check_catalog(&record(&name)?, language, template.path())?;
    }
    hash.string().ok_or_else(|| "SHA-256 failed".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_native_and_portable_installations_without_running_them() -> Result<()> {
        for target in ["fedora-rpm", "arch", "flatpak", "appimage"] {
            let temp = tempfile::tempdir()?;
            let binary = temp.path().join("bin/odyssey");
            let share = temp.path().join("share");
            fs::create_dir_all(binary.parent().unwrap())?;
            fs::write(&binary, b"never execute a package during verification")?;
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
            for (name, text) in desktop_files(target) {
                let path = share.join(name);
                fs::create_dir_all(path.parent().unwrap())?;
                fs::write(path, text)?;
            }
            let catalog = |lang: &str| share.join(format!("locale/{lang}/LC_MESSAGES/odyssey.mo"));
            for lang in include_str!("../../po/LINGUAS").split_whitespace() {
                let path = catalog(lang);
                fs::create_dir_all(path.parent().unwrap())?;
                let po = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("po/{lang}.po"));
                assert!(
                    Command::new("msgfmt")
                        .arg("-o")
                        .arg(path)
                        .arg(po)
                        .status()?
                        .success()
                );
            }
            let hash = verify(target, &binary)?;
            assert_eq!(hash.len(), 64);
            assert!(verify("unsupported", &binary).is_err());
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o644))?;
            assert!(verify(target, &binary).is_err());
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
            let de = fs::read(catalog("de"))?;
            let partial = temp.path().join("incomplete.po");
            fs::write(
                &partial,
                "msgid \"\"\nmsgstr \"\"\n\"Language: de\\n\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\nmsgid \"Search results\"\nmsgstr \"Suchergebnisse\"\n",
            )?;
            assert!(
                Command::new("msgfmt")
                    .arg("-o")
                    .arg(catalog("de"))
                    .arg(partial)
                    .status()?
                    .success()
            );
            assert!(
                verify(target, &binary).is_err(),
                "accepted an incomplete translation"
            );
            fs::copy(catalog("es"), catalog("de"))?;
            assert!(verify(target, &binary).is_err());
            fs::write(catalog("de"), b"not an MO file")?;
            assert!(verify(target, &binary).is_err());
            fs::write(catalog("de"), de)?;
            assert_eq!(verify(target, &binary)?, hash);
            let path = share.join(format!("applications/{HANDLER}"));
            fs::write(&path, "Exec=other")?;
            assert!(verify(target, &binary).is_err());
            fs::remove_file(path)?;
            assert!(verify(target, &binary).is_err());
        }
        Ok(())
    }
}
