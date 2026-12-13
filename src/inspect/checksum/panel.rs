use super::{Digest, Target};
use gtk::{gio, glib, prelude::*};
use std::{cell::RefCell, io, rc::Rc, sync::Arc};

#[derive(Clone, Copy)]
enum Action {
    Calculate,
    Copy,
    Compare,
}

struct Panel {
    target: Target,
    digest: RefCell<Option<Arc<Digest>>>,
    request: RefCell<Option<gio::Cancellable>>,
    calculate: gtk::Button,
    copy: gtk::Button,
    compare: gtk::Button,
    cancel: gtk::Button,
    output: gtk::Label,
    expected: gtk::Entry,
    status: gtk::Label,
}

impl Panel {
    fn refresh(&self) {
        let busy = self.request.borrow().is_some();
        let ready = self.digest.borrow().is_some() && !busy;
        self.calculate.set_sensitive(!busy);
        self.cancel.set_visible(busy);
        self.copy.set_sensitive(ready);
        self.compare.set_sensitive(ready);
        self.expected.set_sensitive(!busy);
    }

    fn cancel(&self) {
        if let Some(request) = self.request.borrow().as_ref() {
            request.cancel();
        }
    }

    fn run(self: &Rc<Self>, action: Action) {
        if self.request.borrow().is_some() {
            return;
        }
        if matches!(action, Action::Calculate) {
            self.digest.take();
            self.output.set_label("");
        }
        let current = self.digest.borrow().clone();
        let request = gio::Cancellable::new();
        self.request.replace(Some(request.clone()));
        self.refresh();
        self.status
            .set_label(if matches!(action, Action::Calculate) {
                "Calculating SHA-256…"
            } else {
                "Checking file version…"
            });
        let target = self.target.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let worker = request.clone();
            let result = gio::spawn_blocking(move || match current {
                Some(digest) => {
                    digest.check(&target, &worker)?;
                    Ok(digest)
                }
                None => target.calculate(&worker).map(Arc::new),
            })
            .await;
            let Some(panel) = weak.upgrade() else { return };
            panel.request.take();
            if request.is_cancelled() {
                panel.status.set_label("Cancelled.");
            } else {
                match result.unwrap_or_else(|_| Err(io::Error::other("Checksum worker stopped."))) {
                    Ok(digest) => {
                        panel.output.set_label(&digest.text);
                        match action {
                            Action::Calculate => panel.status.set_label(""),
                            Action::Copy => {
                                panel.copy.clipboard().set_text(&digest.text);
                                panel.status.set_label("Digest copied.");
                            }
                            Action::Compare => panel
                                .status
                                .set_label(digest.compare(&panel.expected.text())),
                        }
                        panel.digest.replace(Some(digest));
                    }
                    Err(err) => {
                        panel.digest.take();
                        panel.output.set_label("");
                        panel
                            .status
                            .set_label(&format!("Could not verify SHA-256: {err}"));
                    }
                }
            }
            panel.refresh();
        });
    }
}

pub(in crate::inspect) fn install(
    grid: &gtk::Grid,
    row: i32,
    file: &gio::File,
    info: &gio::FileInfo,
) -> i32 {
    let Some(target) = Target::from_info(file, info) else {
        return row;
    };
    let section = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let check = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let label = gtk::Label::builder().label("SHA-256").xalign(0.).build();
    let panel = Rc::new(Panel {
        target,
        digest: Default::default(),
        request: Default::default(),
        calculate: gtk::Button::with_label("Calculate"),
        cancel: gtk::Button::with_label("Cancel"),
        copy: gtk::Button::with_label("Copy Digest"),
        compare: gtk::Button::with_label("Compare"),
        output: gtk::Label::builder()
            .selectable(true)
            .xalign(0.)
            .wrap(true)
            .max_width_chars(48)
            .wrap_mode(gtk::pango::WrapMode::Char)
            .build(),
        expected: gtk::Entry::builder()
            .placeholder_text("64 hex digits")
            .hexpand(true)
            .build(),
        status: gtk::Label::builder().xalign(0.).wrap(true).build(),
    });
    let expected = gtk::Label::new(Some("Expected digest"));
    expected.set_mnemonic_widget(Some(&panel.expected));
    for (button, action) in [
        (&panel.calculate, Action::Calculate),
        (&panel.copy, Action::Copy),
        (&panel.compare, Action::Compare),
    ] {
        let weak = Rc::downgrade(&panel);
        button.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.run(action);
            }
        });
    }
    panel.cancel.connect_clicked(glib::clone!(
        #[weak]
        panel,
        move |_| panel.cancel()
    ));
    panel.expected.connect_changed(glib::clone!(
        #[weak]
        panel,
        move |_| panel.status.set_label("")
    ));
    panel.refresh();
    controls.append(&panel.calculate);
    controls.append(&panel.cancel);
    controls.append(&panel.copy);
    check.append(&expected);
    check.append(&panel.expected);
    check.append(&panel.compare);
    section.append(&label);
    section.append(&controls);
    section.append(&panel.output);
    section.append(&check);
    section.append(&panel.status);
    section.connect_unmap(move |_| panel.cancel());
    grid.attach(&section, 0, row, 2, 1);
    row + 1
}
