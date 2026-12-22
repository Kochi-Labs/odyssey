use super::*;

#[test]
fn missing_catalog_uses_english_and_substitutions_respect_order() {
    assert_eq!(tr("No such catalog entry"), "No such catalog entry");
    assert_eq!(counts("{skipped} : {count}", 2, 3), "3 : 2");
    assert_eq!(counts("{count} found", 0, 0), "0 found");
}

#[test]
fn translated_search_uses_plurals_and_context() {
    with_catalog("de", || {
        assert_eq!(tr("_Containing text"), "_Enthaltener Text");
        assert_eq!(context("command", "Run"), "Ausführen");
        assert_eq!(context("other", "Run"), "Run");
        for (n, noun) in [(0, "Einträge"), (1, "Eintrag"), (2, "Einträge")] {
            let text = plural(
                "{count} found, {skipped} inaccessible item skipped",
                "{count} found, {skipped} inaccessible items skipped",
                n,
            );
            assert_eq!(
                counts(&text, 5, n),
                format!(
                    "5 gefunden, {n} unzugängliche{} {noun} übersprungen",
                    if n == 1 { "r" } else { "" }
                )
            );
        }
    });
}

pub(crate) fn with_catalog(language: &str, check: impl FnOnce()) {
    // Only the isolated child changes process-wide locale settings.
    if let Some(dir) = std::env::var_os("ODYSSEY_TEST_CATALOG") {
        if std::env::var("LANGUAGE").unwrap() == language {
            bind(std::path::Path::new(&dir));
            check();
        }
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(language).join("LC_MESSAGES");
    std::fs::create_dir_all(&dir).unwrap();
    let mut compiler = std::process::Command::new("msgfmt");
    compiler
        .args(["--check", &format!("po/{language}.po"), "-o"])
        .arg(dir.join("odyssey.mo"));
    match compiler.status() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("msgfmt unavailable, run scripts/check-i18n.sh on the translation builder");
            return;
        }
        result => assert!(result.unwrap().success()),
    }
    let test = std::thread::current().name().unwrap().to_owned();
    assert!(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test])
            .env("ODYSSEY_TEST_CATALOG", root.path())
            // GNU gettext intentionally skips translated catalogs in C.UTF-8.
            .env("LC_ALL", "en_US.UTF-8")
            .env("LANGUAGE", language)
            .status()
            .unwrap()
            .success()
    );
}
