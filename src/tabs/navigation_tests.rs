use super::*;
use crate::tests::{find, in_private_trash_session, wait_for};
use std::fs;

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn search_reorder_and_reopen_split_tabs() {
    in_private_trash_session(
        "tabs::navigation_tests::search_reorder_and_reopen_split_tabs",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.NavigationTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let home = home.join("year-2026");
            fs::create_dir(&home).unwrap();
            let root = gio::File::for_path(&home);
            let target = root.child("Straße");
            fs::create_dir(target.path().unwrap()).unwrap();
            fs::write(home.join("Straße/.hidden-note"), []).unwrap();
            let tabs = crate::show_browser(&app, Directory::for_folder(&root), &Jobs::default());
            let window = app.active_window().unwrap();
            let run = |name| gtk::prelude::WidgetExt::activate_action(&window, name, None).unwrap();
            let current =
                || tabs.pages.borrow()[tabs.book.current_page().unwrap() as usize].clone();
            let initial = current();
            wait_for(|| initial.active().directory.is_ready() && initial.content.is_mapped());
            for (key, expected) in [
                ("<Alt>1", "win.jump-to-tab(1)"),
                ("<Alt>9", "win.jump-to-tab(9)"),
                ("<Control><Shift>Page_Up", "win.move-tab-left"),
                ("<Control><Shift>Page_Down", "win.move-tab-right"),
                ("<Control><Shift>a", "win.search-tabs"),
            ] {
                let bound = app.actions_for_accel(key);
                assert_eq!(bound.len(), 1, "{key}");
                assert_eq!(bound[0].as_str(), expected);
            }
            // Middle-clicking a bound folder opens it in the background,
            // and closing that tab doesn't steal focus or change selection.
            wait_for(|| initial.active().rows.bound_row(0).is_some());
            let row = initial.active().rows.bound_row(0).unwrap();
            initial.active().directory.selection_model().unselect_all();
            assert!(tabs.middle_click(&row));
            assert!(Rc::ptr_eq(&current(), &initial));
            assert_eq!(
                initial
                    .active()
                    .directory
                    .selection_model()
                    .selection()
                    .size(),
                0
            );
            let background = tabs.pages.borrow()[1].clone();
            assert!(background.active().directory.file().unwrap().equal(&target));
            assert!(tabs.middle_click(background.title.upcast_ref()));
            assert!(Rc::ptr_eq(&current(), &initial));
            assert_eq!(tabs.book.n_pages(), 1);
            drop(background);
            run("win.new-tab");
            let split = current();
            wait_for(|| split.content.is_mapped());
            run("win.split-view");
            let [left, right] = split.split_pages().unwrap();
            right.directory.open(&target);
            wait_for(|| right.directory.is_ready() && left.directory.is_ready());
            left.directory.set_filter_text("Stra");
            run("win.switch-pane");
            run("win.show-hidden");
            right.directory.set_filter_text("note");
            wait_for(|| right.directory.n_items() == 1);
            run("win.new-tab");
            let third = current();
            wait_for(|| third.content.is_mapped());
            // Both this tab and the right pane point at the same folder.
            let dialog = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|w| w.title().as_deref() == Some("Search Open Tabs"))
                    .unwrap()
            };
            run("win.search-tabs");
            let picker = dialog();
            assert!(picker.is_modal());
            run("win.search-tabs");
            assert_eq!(dialog(), picker);
            let list = find(picker.upcast_ref(), &|_: &gtk::ListBox| true).unwrap();
            let search = find(picker.upcast_ref(), &|_: &gtk::SearchEntry| true).unwrap();
            assert_eq!(list.selected_row().unwrap().index(), 3);
            search.set_text("absent-folder");
            assert!(list.selected_row().is_none());
            search.emit_activate();
            assert!(picker.is_visible());
            search.set_text("2");
            // "2026" occurs in every path, but tab two's active pane wins.
            assert_eq!(list.selected_row().unwrap().index(), 2);
            search.set_text("STRASSE");
            assert_eq!(list.selected_row().unwrap().index(), 2);
            assert!(list.row_at_index(3).unwrap().get_visible());
            search.set_text("");
            assert_eq!(list.selected_row().unwrap().index(), 3);
            search.set_text("Left pane");
            search.emit_activate();
            wait_for(|| split.content.is_mapped());
            assert!(Rc::ptr_eq(&current().active(), &left));
            assert_eq!(left.directory.filter_text(), "Stra");
            run("win.search-tabs");
            let picker = dialog();
            picker.response(gtk::ResponseType::Cancel);
            assert!(Rc::ptr_eq(&current().active(), &left));

            run("win.switch-pane");
            let old_left = Rc::downgrade(&left);
            let old_right = Rc::downgrade(&right);
            drop((split, left, right));
            run("win.close-tab");
            assert!(Rc::ptr_eq(&current(), &third));
            wait_for(|| old_left.upgrade().is_none() && old_right.upgrade().is_none());
            run("win.reopen-tab");
            assert_eq!(tabs.book.current_page(), Some(1));
            let restored = current();
            let [left, right] = restored.split_pages().unwrap();
            wait_for(|| left.directory.is_ready() && right.directory.is_ready());
            assert!(Rc::ptr_eq(&restored.active(), &right));
            assert!(right.directory.file().unwrap().equal(&target));
            assert!(right.hidden.is_active() && right.directory.shows_hidden());
            assert_eq!(right.directory.filter_text(), "note");
            assert_eq!(right.directory.n_items(), 1);
            assert!(left.directory.file().unwrap().equal(&root));
            assert!(!left.directory.shows_hidden());
            assert_eq!(left.directory.filter_text(), "Stra");
            run("win.back");
            wait_for(|| {
                right
                    .directory
                    .file()
                    .is_some_and(|folder| folder.equal(&root))
            });
            assert_eq!(left.directory.filter_text(), "Stra");
            // Every path contains '2'. Selecting tab two must still scroll
            // from the last tab even though filtering hides no rows.
            for _ in 0..9 {
                run("win.new-tab");
            }
            run("win.search-tabs");
            let picker = dialog();
            let list = find(picker.upcast_ref(), &|_: &gtk::ListBox| true).unwrap();
            let search = find(picker.upcast_ref(), &|_: &gtk::SearchEntry| true).unwrap();
            let scroll = find(picker.upcast_ref(), &|_: &gtk::ScrolledWindow| true).unwrap();
            let adjustment = scroll.vadjustment();
            let visible = || {
                let row = list.selected_row().unwrap();
                let bounds = row.compute_bounds(&list).unwrap();
                let y = f64::from(bounds.y()) - adjustment.value();
                y >= -1.0 && y + f64::from(bounds.height()) <= adjustment.page_size() + 1.0
            };
            wait_for(|| adjustment.value() > 0.0 && visible());
            search.set_text("2");
            assert_eq!(list.selected_row().unwrap().index(), 2);
            wait_for(visible);
            search.emit_activate();
            assert!(Rc::ptr_eq(&current(), &restored));
            window.close();
        },
    );
}
