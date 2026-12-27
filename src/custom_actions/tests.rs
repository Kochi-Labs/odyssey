use super::*;
use std::{
    ffi::OsStr,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
};

pub(crate) fn fixture(root: &Path) -> PathBuf {
    let dir = root.join("odyssey");
    fs::create_dir_all(&dir).unwrap();
    for path in [root, &dir] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let file = dir.join("actions.conf");
    fs::write(&file, "").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    file
}

pub(crate) fn assert_action_count(root: &Path, expected: usize) {
    assert_eq!(config::load(root).unwrap().len(), expected);
}

#[test]
fn accepts_only_trusted_bounded_settings_and_absolute_programs() {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let load = || config::load(root.path());
    assert!(load().unwrap().is_empty());
    let file = fixture(root.path());
    for bad in [
        "[Missing]",
        "[Relative]\nProgram=editor",
        "[Duplicate]\nProgram=/bin/true\nProgram=/bin/false",
        "[Control]\nProgram=/bin/true\nArg=bad\0value",
        "[Script]\nCommand=foo",
        &"#".repeat(65537),
    ] {
        fs::write(&file, bad).unwrap();
        assert!(load().is_err());
    }
    fs::write(&file, "[Example]\nProgram=/usr/bin/true").unwrap();
    assert_eq!(load().unwrap().len(), 1);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o620)).unwrap();
    assert!(load().is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let target = root.path().join("target");
    fs::rename(&file, &target).unwrap();
    symlink(target, &file).unwrap();
    assert!(load().is_err());
    let dir = root.path().join("odyssey");
    fs::rename(&dir, root.path().join("old")).unwrap();
    symlink("old", &dir).unwrap();
    assert!(load().is_err());
}

#[test]
fn selected_paths_stay_literal_and_replacements_stop_the_action() {
    let root = tempfile::tempdir().unwrap();
    let file = fixture(root.path());
    let args = "--name=two words; $PATH";
    fs::write(
        file,
        format!("[Example]\nProgram=/opt/Test Tool\nArg={args}"),
    )
    .unwrap();
    let items = config::load(root.path()).unwrap();
    let action = &items[0];
    let path = root.path().join(OsStr::from_bytes(b"--odd\n; $(text)\xff"));
    fs::write(&path, "old").unwrap();
    let targets = [Target::read(path.clone()).unwrap()];
    let cmd = command(action, &targets).unwrap();
    assert_eq!(cmd.get_program(), "/opt/Test Tool");
    assert_eq!(
        cmd.get_args().collect::<Vec<_>>(),
        [OsStr::new(args), path.as_os_str()]
    );
    let old = root.path().join("old");
    fs::rename(&path, &old).unwrap();
    fs::write(&path, "old").unwrap();
    assert!(command(action, &targets).is_err());
    fs::remove_file(&path).unwrap();
    symlink(&old, &path).unwrap();
    assert!(command(action, &targets).is_err());
    assert!(Target::read(path).is_err());
    assert!(Target::read(root.path().to_owned()).is_ok());
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn menu_reviews_literal_arguments_and_requires_confirmation() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "custom_actions::tests::menu_reviews_literal_arguments_and_requires_confirmation",
        |home| {
            gtk::init().unwrap();
            let marker = home.join("marker");
            let config = fixture(&glib::user_config_dir());
            fs::write(
                config,
                format!(
                    "[First]\nProgram=/usr/bin/true\n[Second]\nProgram=/usr/bin/touch\nArg={}",
                    marker.display()
                ),
            )
            .unwrap();
            let folder = home.join("folder");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("a b"), "").unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(folder));
            let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let window = gtk::Window::builder().child(&list).build();
            window.present();
            wait_for(|| list.is_mapped() && directory.n_items() == 1);
            let open = || {
                let actions = gio::SimpleActionGroup::new();
                let menu = gio::Menu::new();
                offer(
                    &actions,
                    &menu,
                    list.upcast_ref(),
                    &directory,
                    &gtk::Bitset::new_range(0, 1),
                );
                assert_eq!(menu.n_items(), 1);
                actions.activate_action("custom-actions", None);
                let dialog = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                        .find(|d| d.is_visible() && d.title().as_deref() == Some("Custom Actions"))
                };
                wait_for(|| dialog().is_some());
                let dialog = dialog().unwrap();
                let dropdown = find(dialog.upcast_ref(), &|_: &gtk::DropDown| true).unwrap();
                assert!(dropdown.enables_search() && dropdown.expression().is_some());
                let buffer = find(dialog.upcast_ref(), &|_: &gtk::TextView| true)
                    .unwrap()
                    .buffer();
                assert!(
                    buffer
                        .text(&buffer.start_iter(), &buffer.end_iter(), false)
                        .contains("/usr/bin/true")
                );
                dropdown.set_selected(1);
                let review = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
                assert!(
                    review.contains("/usr/bin/touch")
                        && review.contains("marker")
                        && review.contains("a b")
                );
                assert!(!marker.exists());
                dialog
            };
            let dialog = open();
            dialog.response(gtk::ResponseType::Cancel);
            wait_for(|| !dialog.is_visible());
            open().response(gtk::ResponseType::Accept);
            wait_for(|| marker.exists());
            window.close();
        },
    );
}

const PACK: &str = include_str!("../../examples/actions/open-text.action");

#[test]
fn pack_grammar_and_selectors() {
    let pack = manifest::parse(PACK).unwrap();
    assert_eq!(pack.id, "org.example.open-text");
    assert_eq!(pack.action.args, ["--new"]);
    for bad in [
        PACK.replace("Version=1", "Version=2"),
        PACK.replace("Kind=file", "Kind=folder"),
        PACK.replace("Program=/", "Program="),
        PACK.replace("MinSelection=1", "MinSelection=0"),
        PACK.replace("MaxSelection=16", "MaxSelection=65"),
        PACK.replace("org.example.open-text", "../x"),
        format!("{PACK}Version=1\n"),
        format!("{PACK}Unknown=value\n"),
        format!("{PACK}{}", "Arg=foo\n".repeat(64)),
    ] {
        assert!(manifest::parse(&bad).is_err(), "{bad}");
    }
    let tmp = tempfile::tempdir().unwrap();
    let make = |name: &str| {
        let p = tmp.path().join(name);
        fs::write(&p, []).unwrap();
        Target::read(p).unwrap()
    };
    assert!(pack.matches(&[make("a.txt")]));
    assert!(!pack.matches(&[]));
    assert!(!pack.matches(&[make("a.txt"), make("b.png")]));
    assert!(!pack.matches(&[Target::read(tmp.path().into()).unwrap()]));
    assert!(!pack.matches(&(0..17).map(|_| make("a.txt")).collect::<Vec<_>>()));
}

#[test]
fn packs_require_explicit_approval_and_recheck_on_change() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let legacy = fixture(root);
    fs::write(legacy, "[Legacy]\nProgram=/usr/bin/true").unwrap();
    let file = root.join("from.action");
    fs::write(&file, PACK.replace("/usr/bin/kate", "/usr/bin/true")).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let p = root.join("a.txt");
    fs::write(&p, []).unwrap();
    let targets = [Target::read(p).unwrap()];
    let load = || catalog(root, &targets).unwrap();
    manifest::import(root, manifest::Incoming::read(&file).unwrap()).unwrap();
    assert!(manifest::import(root, manifest::Incoming::read(&file).unwrap()).is_err());
    assert_eq!(load().len(), 1);
    let change = |ch| manifest::change(root, &manifest::list(root).unwrap()[0], ch).unwrap();
    change(manifest::Change::Enable);
    assert_eq!(load().len(), 2);
    let reviewed = load().pop().unwrap();
    assert!(recheck(root, &reviewed, &targets).is_ok());
    let dir = root.join("odyssey/actions.d");
    let action = dir.join("org.example.open-text.action");
    fs::write(&action, PACK).unwrap();
    assert!(manifest::commands(root).unwrap().is_empty());
    assert!(!manifest::list(root).unwrap()[0].enabled);
    assert_eq!(load().len(), 1);
    assert!(recheck(root, &reviewed, &targets).is_err());
    change(manifest::Change::Enable);
    change(manifest::Change::Disable);
    assert_eq!(load().len(), 1);
    change(manifest::Change::Remove);
    assert!(!action.exists());
    assert!(file.exists());
    symlink(&file, &action).unwrap();
    assert!(manifest::list(root).unwrap().is_empty());
    assert_eq!(load().len(), 1);
}

#[test]
fn pack_updates_are_disabled_reversible_and_conflict_checked() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root);
    let path = root.join("tool.action");
    fs::write(&path, PACK).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    manifest::import(root, manifest::Incoming::read(&path).unwrap()).unwrap();
    let current = || manifest::list(root).unwrap().remove(0);
    let old = current();
    fs::write(&path, PACK.replace("org.example", "org.other")).unwrap();
    let update = || manifest::Change::Update(Box::new(manifest::Incoming::read(&path).unwrap()));
    assert!(manifest::change(root, &old, update()).is_err());
    fs::write(&path, PACK.replace("--new", "--updated")).unwrap();
    manifest::change(root, &old, update()).unwrap();
    assert!(!current().enabled);
    assert_eq!(current().action.args, ["--updated"]);
    assert!(manifest::change(root, &old, manifest::Change::Enable).is_err());
    assert!(manifest::change(root, &current(), update()).is_err());
    manifest::change(root, &current(), manifest::Change::Restore).unwrap();
    assert_eq!(current().action, old.action);
    assert!(!current().enabled);
}

#[test]
fn rollback_rechecks_saved_bytes_and_commands_skip_backup_reads() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root);
    let source = root.join("tool.action");
    fs::write(&source, PACK).unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
    manifest::import(root, manifest::Incoming::read(&source).unwrap()).unwrap();
    let current = || manifest::list(root).unwrap().remove(0);
    fs::write(&source, PACK.replace("--new", "--updated")).unwrap();
    manifest::change(
        root,
        &current(),
        manifest::Change::Update(Box::new(manifest::Incoming::read(&source).unwrap())),
    )
    .unwrap();
    let reviewed = current();
    assert!(reviewed.label().contains("org.example.open-text"));
    assert_eq!(reviewed.previous().unwrap().action.args, ["--new"]);
    assert!(manifest::commands(root).unwrap().is_empty());
    let backup = root.join("odyssey/actions.d/org.example.open-text.previous");
    // A comment changes the exact bytes without changing command semantics.
    let swapped = format!("{PACK}# changed since review\n");
    fs::write(&backup, &swapped).unwrap();
    for change in [
        manifest::Change::Restore,
        manifest::Change::Remove,
        manifest::Change::Update(Box::new(manifest::Incoming::read(&source).unwrap())),
    ] {
        assert!(manifest::change(root, &reviewed, change).is_err());
        assert_eq!(current().action.args, ["--updated"]);
        assert_eq!(fs::read_to_string(&backup).unwrap(), swapped);
    }
    manifest::change(root, &current(), manifest::Change::Restore).unwrap();
    assert_eq!(current().action.args, ["--new"]);
    assert!(!current().enabled);
    manifest::change(root, &current(), manifest::Change::Enable).unwrap();
    fs::write(&backup, "damaged").unwrap();
    assert!(current().enabled);
    let enabled = manifest::commands(root).unwrap();
    assert_eq!(enabled.len(), 1);
    assert!(enabled[0].previous().is_none());
    manifest::change(root, &current(), manifest::Change::Disable).unwrap();
    assert!(!current().enabled);
    assert_eq!(fs::read_to_string(&backup).unwrap(), "damaged");
    assert!(manifest::change(root, &current(), manifest::Change::Remove).is_err());
}

#[test]
fn occupied_pack_siblings_are_preserved() {
    for suffix in ["previous", "approved"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fixture(root);
        let source = root.join("pack.action");
        fs::write(&source, PACK).unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
        let dir = root.join("odyssey/actions.d");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let sibling = dir.join(format!("org.example.open-text.{suffix}"));
        let sentinel = PACK.replace("org.example", "org.other");
        fs::write(&sibling, &sentinel).unwrap();
        fs::set_permissions(&sibling, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(manifest::import(root, manifest::Incoming::read(&source).unwrap()).is_err());
        assert_eq!(fs::read_to_string(&sibling).unwrap(), sentinel);
        fs::remove_file(&sibling).unwrap();
        manifest::import(root, manifest::Incoming::read(&source).unwrap()).unwrap();
        fs::write(&sibling, &sentinel).unwrap();
        fs::set_permissions(&sibling, fs::Permissions::from_mode(0o600)).unwrap();
        let current = manifest::list(root).unwrap().remove(0);
        fs::write(&source, PACK.replace("--new", "--updated")).unwrap();
        assert!(
            manifest::change(
                root,
                &current,
                manifest::Change::Update(Box::new(manifest::Incoming::read(&source).unwrap()))
            )
            .is_err()
        );
        assert!(manifest::change(root, &current, manifest::Change::Remove).is_err());
        assert_eq!(fs::read_to_string(&sibling).unwrap(), sentinel);
    }
}

#[test]
fn child_receives_literal_path_bytes_and_exit_status() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let path = fixture(root);
    let recorder = root.join("recorder");
    let captured = root.join("argv");
    crate::tests::compile_fixture(&recorder);
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        path,
        format!(
            "[Record]\nProgram={}\nArg={}\nArg=$HOME; 'x'",
            recorder.display(),
            captured.display()
        ),
    )
    .unwrap();
    let item = root.join(OsStr::from_bytes(b"--newline\n; $(text)'\xff"));
    fs::write(&item, []).unwrap();
    let targets = [Target::read(item.clone()).unwrap()];
    let action = catalog(root, &targets).unwrap().remove(0);
    let mut cmd = recheck(root, &action, &targets).unwrap();
    assert!(!captured.exists());
    assert_eq!(cmd.status().unwrap().code(), Some(7));
    let mut expected = vec![];
    for arg in [b"$HOME; 'x'".as_slice(), item.as_os_str().as_bytes()] {
        expected.extend((arg.len() as u32).to_le_bytes());
        expected.extend(arg);
    }
    assert_eq!(fs::read(captured).unwrap(), expected);
    fs::set_permissions(&recorder, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(recheck(root, &action, &targets).is_err());
}

#[test]
#[ignore = "requires ODYSSEY_PACK_BENCH=1"]
fn pack_catalog_benchmark() {
    if std::env::var("ODYSSEY_PACK_BENCH").as_deref() != Ok("1") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root);
    let file = root.join("fixture.action");
    let target = root.join("selected.txt");
    fs::write(&target, []).unwrap();
    let targets = [Target::read(target).unwrap()];
    for i in 0..64 {
        let id = format!("org.example.t{i:02}");
        fs::write(
            &file,
            PACK.replace("org.example.open-text", &id)
                .replace("/usr/bin/kate", "/usr/bin/true"),
        )
        .unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        manifest::import(root, manifest::Incoming::read(&file).unwrap()).unwrap();
        let pack = manifest::list(root).unwrap().pop().unwrap();
        manifest::change(root, &pack, manifest::Change::Enable).unwrap();
    }
    assert_eq!(catalog(root, &targets).unwrap().len(), 64);
    let mut us = [0; 100];
    for value in &mut us {
        let start = std::time::Instant::now();
        let items = catalog(root, &targets).unwrap();
        *value = start.elapsed().as_micros();
        assert_eq!(items.len(), 64);
    }
    us.sort_unstable();
    eprintln!(
        "64 enabled packs, 1 text file, 100 warm catalog reads, median {} us, p95 {} us",
        us[49], us[94]
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn manager_reviews_enables_disables_and_removes_without_executing() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "custom_actions::tests::manager_reviews_enables_disables_and_removes_without_executing",
        |home| {
            gtk::init().unwrap();
            let root = glib::user_config_dir();
            fixture(&root);
            let marker = home.join("no-auto-run");
            let source = home.join("example.action");
            fs::write(
                &source,
                PACK.replace("/usr/bin/kate", "/usr/bin/touch")
                    .replace("--new", marker.to_str().unwrap()),
            )
            .unwrap();
            fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
            manifest::import(&root, manifest::Incoming::read(&source).unwrap()).unwrap();
            let parent = gtk::Window::new();
            parent.present();
            wait_for(|| parent.is_mapped());
            manage(&parent);
            let dialog = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some("Action packs"))
            };
            let current = || {
                wait_for(|| dialog().is_some());
                dialog().unwrap()
            };
            for (enabled, button, response) in [
                (false, "Enable", 1),
                (true, "Disable", 1),
                (false, "Enable", 2),
            ] {
                let d = current();
                assert_eq!(manifest::list(&root).unwrap()[0].enabled, enabled);
                let buffer = find(d.upcast_ref(), &|_: &gtk::TextView| true)
                    .unwrap()
                    .buffer();
                assert!(
                    buffer
                        .text(&buffer.start_iter(), &buffer.end_iter(), false)
                        .contains("no-auto-run")
                );
                assert!(
                    find(d.upcast_ref(), &|b: &gtk::Button| b.label().as_deref()
                        == Some(button))
                    .is_some()
                );
                d.response(gtk::ResponseType::Other(response));
                wait_for(|| !d.is_visible());
            }
            let empty = current();
            assert!(manifest::list(&root).unwrap().is_empty());
            assert!(source.exists() && !marker.exists());
            empty.response(gtk::ResponseType::Close);
            wait_for(|| !empty.is_visible());
            parent.close();
        },
    );
}

#[test]
fn reviewed_import_and_update_keep_the_displayed_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fixture(root);
    let path = root.join("example.action");
    fs::write(&path, PACK).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let original = manifest::Incoming::read(&path).unwrap();
    fs::write(&path, PACK.replace("--new", "--reviewed")).unwrap();
    manifest::import(root, original).unwrap();
    let current = || manifest::list(root).unwrap().remove(0);
    assert_eq!(current().action.args, ["--new"]);
    let update = manifest::Incoming::read(&path).unwrap();
    fs::write(&path, PACK.replace("--new", "--unseen")).unwrap();
    manifest::change(root, &current(), manifest::Change::Update(Box::new(update))).unwrap();
    assert_eq!(current().action.args, ["--reviewed"]);
    assert!(!current().enabled);
}
