use super::*;
use crate::tests::{in_private_trash_session, wait_for};
use std::{cell::RefCell, fs};

fn choice(root: &gtk::Widget) -> Option<gtk::CheckButton> {
    if let Some(check) = root.downcast_ref::<gtk::CheckButton>() {
        return Some(check.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(check) = choice(&widget) {
            return Some(check);
        }
        child = widget.next_sibling();
    }
    None
}

#[test]
#[ignore = "requires GTK and a private session"]
fn review_only_submits_the_selected_page() {
    in_private_trash_session(
        "tabs::compare::paging_tests::review_only_submits_the_selected_page",
        |_| {
            gtk::init().unwrap();
            let tmp = tempfile::tempdir_in("/dev/shm").unwrap();
            let paths = ["left", "right"].map(|s| tmp.path().join(s));
            for path in &paths {
                fs::create_dir(path).unwrap();
            }
            for index in 0..101 {
                fs::write(paths[0].join(format!("entry-{index:03}")), [1]).unwrap();
            }
            let plan = Plan::scan(paths.clone(), false, &gio::Cancellable::new()).unwrap();
            assert_eq!(plan.total_choices, 101);
            let dialog = gtk::Dialog::new();
            let status = gtk::Label::new(None);
            dialog.content_area().append(&status);
            let result = Rc::new(RefCell::new(None));
            let done = result.clone();
            let window = dialog.clone();
            glib::spawn_future_local(async move {
                *done.borrow_mut() = review(&window, &status, plan).await.unwrap();
            });
            let first = || choice(dialog.content_area().upcast_ref());
            wait_for(|| first().is_some());
            let next = dialog
                .widget_for_response(gtk::ResponseType::Other(2))
                .unwrap();
            let submit = dialog
                .widget_for_response(gtk::ResponseType::Accept)
                .unwrap();
            assert!(next.is_sensitive() && !submit.is_sensitive());
            first().unwrap().set_active(true);
            assert!(!next.is_sensitive() && submit.is_sensitive());
            first().unwrap().set_active(false);
            assert!(next.is_sensitive());
            dialog.response(gtk::ResponseType::Other(2));
            wait_for(|| {
                first().is_some_and(|c| c.label().is_some_and(|s| s.contains("entry-100")))
            });
            assert!(!next.is_sensitive() && !submit.is_sensitive());
            first().unwrap().set_active(true);
            dialog.response(gtk::ResponseType::Accept);
            wait_for(|| result.borrow().is_some());
            dialog.close();
            let (plan, selected) = result.take().unwrap();
            assert_eq!(plan.page, 1);
            assert_eq!(selected, [true]);
            assert_eq!(fs::read_dir(&paths[1]).unwrap().count(), 0);
        },
    );
}
