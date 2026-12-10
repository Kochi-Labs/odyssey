//! Optional frame timestamps for the private GUI benchmark.
use std::{cell::Cell, env, fs::OpenOptions, io::Write, rc::Rc};

use gtk::{glib, prelude::*};

use crate::Directory;

pub(super) fn install(window: &gtk::ApplicationWindow, directory: &Directory) {
    let Some(path) = env::var_os("ODYSSEY_FRAME_LOG") else {
        return;
    };
    let Ok(log) = OpenOptions::new().append(true).open(path) else {
        return;
    };

    let log = Rc::new(log);
    window.connect_realize(glib::clone!(
        #[weak]
        directory,
        move |window| {
            let Some(clock) = window.frame_clock() else {
                return;
            };
            let pending = Rc::new(Cell::new(true));
            directory.connect_file_notify(glib::clone!(
                #[strong]
                pending,
                move |_| pending.set(true)
            ));
            let populated = Rc::new(Cell::new(false));
            clock.connect_before_paint(glib::clone!(
                #[strong]
                populated,
                #[strong]
                pending,
                #[weak]
                directory,
                move |_| {
                    populated.set(pending.get() && directory.n_items() > 0);
                }
            ));
            clock.connect_after_paint(glib::clone!(
                #[strong]
                log,
                #[weak]
                directory,
                move |_| {
                    if populated.replace(false)
                        && let Some(folder) = directory.file()
                    {
                        pending.set(false);
                        let _ = writeln!(&*log, "{}\t{}", glib::monotonic_time(), folder.uri());
                    }
                }
            ));
        }
    ));
}
