//! The worker owns the plan. GTK only materializes the rows it requests.
use super::Preview;
use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use std::{
    borrow::Cow,
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    ffi::OsStr,
    sync::Arc,
};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Rows {
        pub(super) data: OnceCell<(Arc<Preview>, bool)>,
        objects: RefCell<HashMap<u32, glib::WeakRef<glib::BoxedAnyObject>>>,
        next_sweep: Cell<usize>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Rows {
        const NAME: &'static str = "OdysseyRenameRows";
        type Type = super::Rows;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for Rows {}

    impl ListModelImpl for Rows {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            match self.data.get() {
                Some((plan, true)) => plan.conflicts.len() as u32,
                Some((plan, false)) => plan.rows.len() as u32,
                None => 0,
            }
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let mut objects = self.objects.borrow_mut();
            if let Some(row) = objects.get(&position).and_then(glib::WeakRef::upgrade) {
                return Some(row.upcast());
            }
            let (plan, conflicts_only) = self.data.get()?;
            let index = if *conflicts_only {
                *plan.conflicts.get(position as usize)?
            } else if (position as usize) < plan.rows.len() {
                position as usize
            } else {
                return None;
            };
            // Preserve live row identities without retaining every visited name.
            if objects.len() >= self.next_sweep.get().max(512) {
                objects.retain(|_, weak| weak.upgrade().is_some());
                self.next_sweep.set(objects.len().saturating_mul(2));
            }
            let row = glib::BoxedAnyObject::new((plan.clone(), index));
            objects.insert(position, row.downgrade());
            Some(row.upcast())
        }
    }
}

glib::wrapper! {
    pub struct Rows(ObjectSubclass<imp::Rows>) @implements gio::ListModel;
}

// Quote ambiguous names, including literal escape sequences, so no two
// distinct byte strings are rendered as the same text.
fn display_name(name: &OsStr) -> Cow<'_, str> {
    if let Some(text) = name.to_str()
        && !text.is_empty()
        && text.trim() == text
        && !text
            .chars()
            .any(|c| c != '\'' && c.escape_debug().len() > 1)
    {
        return Cow::Borrowed(text);
    }
    Cow::Owned(format!("{name:?}"))
}

#[derive(Clone, Copy)]
enum Field {
    Current,
    New,
    Status,
}

fn column(title: &str, field: Field) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let label = gtk::Label::builder()
            .xalign(0.)
            .single_line_mode(true)
            .ellipsize(if matches!(field, Field::Status) {
                gtk::pango::EllipsizeMode::End
            } else {
                gtk::pango::EllipsizeMode::Middle
            })
            .max_width_chars(12)
            .build();
        item.set_child(Some(&label));
    });
    factory.connect_bind(move |_, item| {
        let object = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
        let data = object.borrow::<(Arc<Preview>, usize)>();
        let (plan, index) = &*data;
        let current = plan.sources[*index].path.file_name().unwrap();
        let row = &plan.rows[*index];
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        let text = match field {
            Field::Current => display_name(current),
            Field::New => display_name(&row.name),
            Field::Status => {
                if let Some(error) = row.error.as_deref() {
                    label.add_css_class("error");
                    Cow::Borrowed(error)
                } else {
                    label.remove_css_class("error");
                    Cow::Borrowed(if current == row.name {
                        "Unchanged"
                    } else {
                        "Ready"
                    })
                }
            }
        };
        label.set_label(&text);
        label.set_tooltip_text(Some(&text));
    });
    let column = gtk::ColumnViewColumn::new(Some(title), Some(factory));
    column.set_expand(true);
    column.set_resizable(true);
    column
}

pub(super) fn build() -> gtk::Box {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let view = gtk::ColumnView::new(None::<gtk::SelectionModel>);
    view.set_reorderable(false);
    view.set_show_column_separators(true);
    view.append_column(&column("Current name", Field::Current));
    view.append_column(&column("New name", Field::New));
    view.append_column(&column("Status", Field::Status));
    container.append(
        &gtk::ScrolledWindow::builder()
            .child(&view)
            .has_frame(true)
            .vexpand(true)
            .build(),
    );
    container
}

pub(super) fn display(container: &gtk::Box, plan: Option<Arc<Preview>>, conflicts_only: bool) {
    let scroller = container
        .first_child()
        .and_downcast::<gtk::ScrolledWindow>()
        .unwrap();
    let view = scroller.child().and_downcast::<gtk::ColumnView>().unwrap();
    let model = plan.map(|plan| {
        let rows: Rows = glib::Object::new();
        rows.imp().data.get_or_init(|| (plan, conflicts_only));
        gtk::SingleSelection::new(Some(rows))
    });
    view.set_model(model.as_ref());
    scroller.vadjustment().set_value(0.);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn safe_names_are_borrowed_and_ambiguous_names_are_escaped() {
        assert!(matches!(
            display_name(OsStr::new("old-1.txt")),
            Cow::Borrowed("old-1.txt")
        ));
        assert_eq!(display_name(OsStr::new("été 2025.jpg")), "été 2025.jpg");
        let escaped = display_name(OsStr::from_bytes(b"bad-\xff"));
        assert_eq!(escaped, r#""bad-\xFF""#);
        assert_ne!(escaped, display_name(OsStr::new(&*escaped)));
        assert_eq!(display_name(OsStr::new("a\nb")), r#""a\nb""#);
        assert_eq!(display_name(OsStr::new("a\0b")), r#""a\0b""#);
        assert_eq!(display_name(OsStr::new("a\u{202e}b")), r#""a\u{202e}b""#);
        assert_eq!(display_name(OsStr::new(" ")), r#"" ""#);
        assert_eq!(display_name(OsStr::new("")), r#""""#);
    }
}
