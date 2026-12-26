use super::*;
use std::fs;

#[test]
fn batch_changes_preserve_mixed_fields_and_never_overwrite_invalid_settings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let keys = ["1".repeat(64), "2".repeat(64)];
    let write = |keys: &[String], color, symbol| {
        store::save(
            root,
            keys,
            Choice {
                color,
                symbol,
                background: None,
            },
        )
        .unwrap()
    };
    write(&keys[..1], Some(3), Some(2));
    let styles = write(&keys[1..], Some(3), Some(5));
    assert_eq!(
        Choice::common(styles.values().copied()),
        Choice {
            color: Some(3),
            symbol: None,
            background: Some(0),
        }
    );
    let next = write(&keys, Some(8), None);
    assert_eq!(
        next[&keys[0]],
        Decoration {
            color: 8,
            symbol: 2,
            background: 0,
        }
    );
    assert_eq!(
        next[&keys[1]],
        Decoration {
            color: 8,
            symbol: 5,
            background: 0,
        }
    );
    assert_eq!(store::read(root).unwrap(), next);
    assert_eq!(write(&keys[..1], Some(0), Some(0)).len(), 1);
    assert!(write(&keys, Some(0), Some(0)).is_empty());
    fs::write(root.join("folder-styles"), format!("v1\n{} 2 1\n", keys[0])).unwrap();
    assert_eq!(
        store::read(root).unwrap()[&keys[0]],
        Decoration {
            color: 2,
            symbol: 1,
            background: 0
        }
    );
    for invalid in [
        "v3\n".to_owned(),
        format!(
            "v2\n{} 1 2 {}\n",
            keys[0],
            crate::style::BACKGROUNDS.len() + 1
        ),
        format!("v1\n{} {} 1\n", keys[0], COLORS.len() + 1),
        format!("v1\n{} 0 10\n", keys[0]),
        "v1\nunhashed-path 2 1\n".to_owned(),
        "v1\n".to_owned() + &"x".repeat(2 * 1024 * 1024),
    ] {
        let path = root.join("folder-styles");
        fs::write(&path, &invalid).unwrap();
        assert!(store::save(root, &keys, Choice::default()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn folder_edits_refresh_existing_icons_and_preserve_selection() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "files::view::preferences::folder_style::tests::folder_edits_refresh_existing_icons_and_preserve_selection",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.FoldersTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let parent = home.join("parent");
            for name in ["Alpha", "Beta"] {
                fs::create_dir_all(parent.join(name)).unwrap();
            }
            let directory = Directory::for_folder(&gio::File::for_path(&parent));
            let _tabs = crate::show_browser(&app, directory.clone(), &Default::default());
            let main = app.active_window().unwrap();
            let root = main.upcast_ref::<gtk::Widget>();
            let model = directory.selection_model();
            wait_for(|| {
                directory.is_ready()
                    && main.is_mapped()
                    && model.n_items() == 2
                    && main.has_css_class("od-loaded")
            });
            let dialog = || {
                let active = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                        .find(|d| d.is_mapped())
                };
                wait_for(|| active().is_some());
                active().unwrap()
            };
            let choose = |editor: &gtk::Dialog, name: &str| {
                let toggle = find(editor.upcast_ref(), &|b: &gtk::ToggleButton| {
                    b.tooltip_text().as_deref() == Some(name)
                })
                .unwrap();
                toggle.set_active(true);
            };
            let apply = |editor: gtk::Dialog| {
                editor.response(gtk::ResponseType::Accept);
                wait_for(|| !editor.is_visible());
            };
            let visible = |color, symbol| {
                find(root, &|image: &gtk::Image| {
                    image.is_mapped()
                        && image.has_css_class("odyssey-folder-icon")
                        && image.paintable() == Some(preview(color, symbol))
                })
                .is_some()
            };
            wait_for(|| visible(0, 0));
            root.activate_action("win.customize-folder", None).unwrap();
            let editor = dialog();
            choose(&editor, "Orange");
            editor.response(gtk::ResponseType::Cancel);
            wait_for(|| !editor.is_visible());
            assert!(store::read(&config()).unwrap().is_empty());
            let has_aurora = || find(root, &|b: &gtk::Box| b.has_css_class("od-pane-3")).is_some();
            root.activate_action("win.customize-folder", None).unwrap();
            let editor = dialog();
            let picker = find(editor.upcast_ref(), &|_: &gtk::DropDown| true).unwrap();
            picker.set_selected(4);
            assert!(!has_aurora());
            apply(editor);
            wait_for(has_aurora);
            root.activate_action("win.customize-folder", None).unwrap();
            let editor = dialog();
            editor.response(gtk::ResponseType::Other(1));
            apply(editor);
            wait_for(|| !has_aurora());
            model.select_item(0, true);
            let folders = || selection(&directory, &model.selection()).unwrap();
            let key = folder_key(&folders()[0]).unwrap();
            show(root, &folders());
            let editor = dialog();
            choose(&editor, "Green");
            choose(&editor, "Heart");
            assert!(!visible(2, 2));
            apply(editor);
            wait_for(|| visible(2, 2) && visible(0, 0));
            assert!(model.is_selected(0));
            assert_eq!(
                store::read(&config()).unwrap()[&key],
                Decoration {
                    color: 3,
                    symbol: 2,
                    background: 0,
                }
            );
            let data = fs::read_to_string(config().join("folder-styles")).unwrap();
            assert!(!data.contains("Alpha"));
            for mode in ["icons", "gallery", "compact", "details"] {
                root.activate_action("win.view", Some(&mode.to_variant()))
                    .unwrap();
                wait_for(|| visible(2, 2) && visible(0, 0));
            }
            set_default_color(4);
            wait_for(|| visible(2, 2) && visible(4, 0));
            model.select_all();
            show(root, &folders());
            let editor = dialog();
            choose(&editor, "Purple");
            apply(editor);
            wait_for(|| visible(7, 2) && visible(7, 0));
            assert_eq!(model.selection().size(), 2);
            show(root, &folders());
            let editor = dialog();
            editor.response(gtk::ResponseType::Other(1));
            apply(editor);
            wait_for(|| visible(4, 0) && !visible(7, 2));
            assert!(store::read(&config()).unwrap().is_empty());
            // Simulate another Odyssey process updating the file while this
            // window still has its in-memory defaults.
            store::save(
                &config(),
                &[key],
                Choice {
                    symbol: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
            model.select_item(0, true);
            show(root, &folders());
            let editor = dialog();
            let heart = find(editor.upcast_ref(), &|b: &gtk::ToggleButton| {
                b.tooltip_text().as_deref() == Some("Heart")
            })
            .unwrap();
            assert!(heart.is_active(), "editor missed the external folder style");
            editor.response(gtk::ResponseType::Other(1));
            apply(editor);
            assert!(store::read(&config()).unwrap().is_empty());
            assert!(fs::read_dir(parent.join("Alpha")).unwrap().next().is_none());
            main.close();
        },
    );
}
