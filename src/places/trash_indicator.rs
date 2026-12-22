//! Share one GVfs watch across all sidebars. Read only the root's item count.
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

#[derive(Default)]
struct Indicator {
    icons: RefCell<Vec<glib::WeakRef<gtk::Image>>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    full: Cell<bool>,
    reading: Cell<bool>,
    changed: Cell<bool>,
}

impl Indicator {
    fn update(self: &Rc<Self>) {
        if self.reading.replace(true) {
            self.changed.set(true);
            return;
        }
        let root = gio::File::for_uri("trash:///");
        root.query_info_async(
            "trash::item-count",
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT_IDLE,
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = indicator)]
                self,
                move |result| {
                    indicator.reading.set(false);
                    if indicator.changed.replace(false) {
                        indicator.update();
                        return;
                    }
                    if let Ok(info) = result
                        && info.has_attribute("trash::item-count")
                    {
                        indicator
                            .full
                            .set(info.attribute_uint32("trash::item-count") > 0);
                        indicator.icons.borrow_mut().retain(|weak| {
                            let Some(icon) = weak.upgrade() else {
                                return false;
                            };
                            indicator.render(&icon);
                            true
                        });
                    }
                }
            ),
        );
    }

    fn render(&self, icon: &gtk::Image) {
        icon.set_icon_name(Some(if self.full.get() {
            "user-trash-full-symbolic"
        } else {
            "user-trash-symbolic"
        }));
    }
}

pub(super) fn watch(button: &gtk::Button) {
    thread_local! {
        static CURRENT: RefCell<Weak<Indicator>> = RefCell::default();
    }
    let Some(icon) = button
        .child()
        .and_then(|row| row.first_child())
        .and_downcast::<gtk::Image>()
    else {
        return;
    };
    let indicator = CURRENT.with_borrow_mut(|slot| {
        if let Some(current) = slot.upgrade() {
            return current;
        }
        let indicator = Rc::new(Indicator::default());
        *slot = Rc::downgrade(&indicator);
        // Monitor setup may activate a desktop service. Keep it off the first frame.
        glib::idle_add_local_once(glib::clone!(
            #[weak]
            indicator,
            move || {
                let root = gio::File::for_uri("trash:///");
                if root.path().is_some()
                    || !gio::Vfs::default()
                        .supported_uri_schemes()
                        .iter()
                        .any(|s| s == "trash")
                {
                    return;
                }
                if let Ok(monitor) =
                    root.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
                {
                    monitor.connect_changed(glib::clone!(
                        #[weak]
                        indicator,
                        move |_, _, _, _| indicator.update()
                    ));
                    indicator.monitor.replace(Some(monitor));
                }
                indicator.update();
            }
        ));
        indicator
    });
    indicator.render(&icon);
    indicator.icons.borrow_mut().push(icon.downgrade());
    icon.add_weak_ref_notify_local(move || {
        indicator
            .icons
            .borrow_mut()
            .retain(|icon| icon.upgrade().is_some());
    });
}
