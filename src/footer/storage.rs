//! The sidebar and status bar share a single filesystem snapshot.
use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};

fn amounts(info: Option<&gio::FileInfo>) -> [Option<u64>; 3] {
    let read = |key: &str| {
        info.filter(|i| i.has_attribute(key))
            .map(|i| i.attribute_uint64(key))
    };
    let total = read(gio::FILE_ATTRIBUTE_FILESYSTEM_SIZE);
    let free = read(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE);
    // Reserved space can make the provider's used value differ from total - free.
    let used = read(gio::FILE_ATTRIBUTE_FILESYSTEM_USED).or_else(|| total?.checked_sub(free?));
    [total, used, free]
}

pub(super) struct Storage {
    pub(super) grid: gtk::Grid,
    values: [gtk::Label; 3],
    bar: gtk::ProgressBar,
}

impl Storage {
    pub(super) fn new(sidebar: &gtk::Box) -> Self {
        // Keep the user's visibility preference independent of virtual locations.
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        crate::customize::sidebar_item(&panel, "storage");
        sidebar.append(&panel);
        let grid = gtk::Grid::builder()
            .css_classes(["odyssey-storage"])
            .visible(false)
            .column_spacing(8)
            .row_spacing(3)
            .tooltip_text(tr("Drive Storage"))
            .build();
        panel.append(&grid);
        let titles = [tr("Total"), tr("Used"), tr("Free")];
        let values = std::array::from_fn(|i| {
            let title = gtk::Label::builder()
                .label(titles[i].as_str())
                .xalign(0.)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let value = gtk::Label::builder()
                .xalign(1.)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            grid.attach(&title, 0, i as i32, 1, 1);
            grid.attach(&value, 1, i as i32, 1, 1);
            value
        });
        let bar = gtk::ProgressBar::new();
        crate::accessibility::set_label(bar.upcast_ref(), &titles[1]);
        grid.attach(&bar, 0, 3, 2, 1);
        Self { grid, values, bar }
    }

    pub(super) fn update(&self, info: Option<&gio::FileInfo>) {
        let bytes = amounts(info);
        for (value, amount) in self.values.iter().zip(bytes) {
            let text = amount.map(glib::format_size);
            value.set_label(text.as_deref().unwrap_or("—"));
            value.set_tooltip_text(text.as_deref());
        }
        if let [Some(total), Some(used), _] = bytes
            && total > 0
            && used <= total
        {
            self.bar.set_fraction(used as f64 / total as f64);
            self.bar.set_visible(true);
        } else {
            self.bar.set_visible(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_storage_handles_missing_reserved_and_full_space() {
        let info = gio::FileInfo::new();
        assert_eq!(amounts(None), [None; 3]);
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE, 0);
        assert_eq!(amounts(Some(&info)), [None, None, Some(0)]);
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_SIZE, 100);
        assert_eq!(amounts(Some(&info)), [Some(100), Some(100), Some(0)]);
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE, 110);
        assert_eq!(amounts(Some(&info))[1], None);
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE, 30);
        assert_eq!(amounts(Some(&info))[1], Some(70));
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_USED, 60);
        assert_eq!(amounts(Some(&info))[1], Some(60));
    }
}
