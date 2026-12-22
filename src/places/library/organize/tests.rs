use super::*;
use std::{
    fs,
    os::unix::fs::{MetadataExt, symlink},
};

#[test]
fn exact_tag_with_spaces_is_one_term_after_filename_words() {
    let mut item = Item::recent("file:///folder/Report.pdf".into());
    item.annotation = Annotation::parse(4, "Straße West, New").unwrap();
    let row = Row {
        item: glib::BoxedAnyObject::new(item),
        terms: OnceCell::new(),
    };
    for query in ["#strasse west", "report pdf #strasse west", "#new", "#"] {
        assert!(row.matches(&words(query), 4), "{query}");
    }
    for query in ["#strasse", "#west", "report #new west", "notes #new"] {
        assert!(!row.matches(&words(query), 4), "{query}");
    }
    assert!(!row.matches(&words("#strasse west"), 5));
}

#[test]
fn explicit_filter_roundtrip_is_private_bounded_and_detects_stale_edits() {
    use saved::{Criterion, Edit, load, update};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let path = base.join("odyssey/filters/starred");
    assert_eq!(load(base).unwrap(), vec![]);
    assert!(!path.parent().unwrap().exists());
    let filter = Criterion::new("Invoices", "Straße West", 4, true).unwrap();
    assert_eq!(filter.query(), "#Straße West");
    assert_eq!(Criterion::new("Top", "", 5, false).unwrap().query(), "");
    update(base, Edit::Add(filter.clone())).unwrap();
    assert_eq!(load(base).unwrap(), vec![filter.clone()]);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(path.parent().unwrap()).unwrap().mode() & 0o777,
        0o700
    );
    let duplicate = Criterion::new("INVOICES", "Other", 1, false).unwrap();
    assert!(update(base, Edit::Add(duplicate.clone())).is_err());
    assert!(update(base, Edit::Remove(duplicate)).is_err());
    assert_eq!(load(base).unwrap(), vec![filter.clone()]);
    update(base, Edit::Remove(filter)).unwrap();
    assert!(load(base).unwrap().is_empty());
    for text in [
        "",
        "abc\n",
        "user:secret@host",
        "sftp://a:b@host",
        &"x".repeat(65),
    ] {
        assert!(Criterion::new(text, "work", 4, false).is_none());
    }
    assert!(Criterion::new("test", "one, two", 0, true).is_none());
    assert!(Criterion::new("test", "work", 6, true).is_none());
}

#[test]
fn rejects_corrupt_oversized_and_linked_filter_stores() {
    use saved::{Criterion, Edit, load, update};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let filters = base.join("odyssey/filters");
    let path = filters.join("starred");
    let external = base.join("external");
    fs::create_dir(base.join("odyssey")).unwrap();
    fs::create_dir(&external).unwrap();
    symlink(&external, &filters).unwrap();
    let add = || {
        update(
            base,
            Edit::Add(Criterion::new("Work", "Travel", 4, false).unwrap()),
        )
    };
    assert!(add().is_err());
    assert_eq!(fs::read_dir(&external).unwrap().count(), 0);
    fs::remove_file(&filters).unwrap();
    add().unwrap();
    fs::write(&path, b"bad version").unwrap();
    assert!(load(base).is_err());
    assert!(add().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"bad version");
    fs::write(&path, vec![b'a'; 65537]).unwrap();
    assert!(load(base).is_err());
    fs::remove_file(&path).unwrap();
    fs::write(external.join("copy"), "protected").unwrap();
    symlink(external.join("copy"), &path).unwrap();
    assert!(load(base).is_err());
    assert!(add().is_err());
    assert_eq!(fs::read(external.join("copy")).unwrap(), b"protected");
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn saved_filters_apply_and_remove_only_explicit_criteria() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "places::library::organize::tests::saved_filters_apply_and_remove_only_explicit_criteria",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.SavedFiltersTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            let _tabs = crate::show_browser(&app, dir, &crate::jobs::Jobs::default());
            let main = app.active_window().unwrap();
            wait_for(|| main.is_mapped());
            gtk::prelude::WidgetExt::activate_action(&main, "win.starred-files", None).unwrap();
            let saved_menu = || {
                find(main.upcast_ref(), &|b: &gtk::MenuButton| {
                    b.is_mapped() && b.label().as_deref() == Some("Saved filters")
                })
            };
            wait_for(|| saved_menu().is_some());
            let menu = saved_menu().unwrap();
            let pop = menu.popover().unwrap();
            let fields = |s: &str| {
                find(pop.upcast_ref(), &|e: &gtk::Entry| {
                    e.placeholder_text().as_deref() == Some(s)
                })
            };
            let action = |s: &str| {
                let button = || {
                    find(pop.upcast_ref(), &|b: &gtk::Button| {
                        b.label().as_deref() == Some(s)
                    })
                };
                wait_for(|| button().is_some());
                button().unwrap().emit_clicked();
                wait_for(|| !pop.is_visible());
            };
            let query = find(main.upcast_ref(), &|e: &gtk::SearchEntry| {
                e.widget_name() == "odyssey-star-search"
            })
            .unwrap();
            let minimum = find(main.upcast_ref(), &|e: &gtk::DropDown| {
                e.widget_name() == "odyssey-star-minimum"
            })
            .unwrap();
            let include = find(main.upcast_ref(), &|b: &gtk::CheckButton| {
                b.label().as_deref() == Some("Include unstarred items")
            })
            .unwrap();
            let base = glib::user_config_dir();
            query.set_text("private words");
            minimum.set_selected(4);
            include.set_active(true);
            menu.popup();
            wait_for(|| fields("Filter name").is_some());
            assert!(!base.join("odyssey/filters").exists());
            fields("Filter name").unwrap().set_text("Top work");
            fields("Exact tag").unwrap().set_text("Red Team");
            action("Save");
            assert_eq!(
                saved::load(&base).unwrap(),
                [saved::Criterion::new("Top work", "Red Team", 4, true).unwrap()]
            );
            minimum.set_selected(0);
            include.set_active(false);
            menu.popup();
            action("Apply");
            assert_eq!(query.text(), "#Red Team");
            assert_eq!(minimum.selected(), 4);
            assert!(include.is_active());
            menu.popup();
            action("Remove");
            assert!(saved::load(&base).unwrap().is_empty());
            main.close();
        },
    );
}

#[test]
#[ignore = "requires a private D-Bus session"]
fn saved_filters_follow_a_rename_and_confirmed_merge_across_reloads() {
    use super::super::catalog;
    use saved::{Criterion, Edit, load, update};
    crate::tests::in_private_trash_session(
        "places::library::organize::tests::saved_filters_follow_a_rename_and_confirmed_merge_across_reloads",
        |_| {
            let base = glib::user_config_dir();
            let filter = Criterion::new("Late projects", "Blue", 4, true).unwrap();
            update(&base, Edit::Add(filter.clone())).unwrap();
            let defaults = catalog::load().unwrap();
            let blue = defaults.iter().find(|t| t.name == "Blue").unwrap();
            let red = defaults.iter().find(|t| t.name == "Red").unwrap();
            let next = catalog::save(Some(blue), "In Review", [3, 5, 7], None).unwrap();
            assert_eq!(load(&base).unwrap()[0].query(), "#In Review");
            assert!(catalog::save(Some(&next), "Red", [0; 3], None).is_err());
            assert_eq!(load(&base).unwrap()[0].query(), "#In Review");
            catalog::save(Some(&next), "Red", [0; 3], Some(red)).unwrap();
            catalog::save(None, "Blue", [22; 3], None).unwrap();
            let mut expected = filter;
            expected.tag = "Red".to_owned();
            assert_eq!(load(&base).unwrap(), [expected.clone()]);
            update(&base, Edit::Remove(expected)).unwrap();
            assert!(load(&base).unwrap().is_empty());
        },
    );
}
