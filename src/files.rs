use crate::accessibility::slider_pixels;
mod fields;
pub(crate) mod grid;
mod launcher;
mod view;
use fields::{FIELDS, Field, Widths};
#[cfg(test)]
pub(crate) use view::verify_display;
pub(super) use view::{
    View, appearance, customize, folder_style, gallery_active, icon_layout, status_bar_action,
    view_modes,
};

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};

use crate::i18n::tr;
use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared, WeakShared},
};
use gtk::{gio, glib, prelude::*};

use crate::{
    Directory,
    scan::{SortKey, SortOrder},
};

const GUTTER: i32 = 12;
const ROW_INSET: i32 = 16;

pub(super) fn is_filmstrip(widget: &gtk::Widget) -> bool {
    widget
        .downcast_ref::<gtk::GridView>()
        .is_some_and(|grid| grid.orientation() == gtk::Orientation::Horizontal)
}

pub(crate) fn bind_folder_icon(icon: &gtk::Image, info: &gio::FileInfo) {
    let file = info
        .attribute_object("standard::file")
        .and_downcast::<gio::File>();
    folder_style::bind(icon, file);
}

pub(crate) fn bind_file_icon(icon: &gtk::Image, mime: &str) {
    icon.remove_css_class("odyssey-folder-icon");
    // Reuse the icon description, not its pixels. GTK still resolves it
    // against the current theme, scale and selection on every widget.
    thread_local! {
        static ICONS: RefCell<std::collections::HashMap<String, gio::ThemedIcon>> = RefCell::default();
    }
    let themed = ICONS.with_borrow_mut(|cache| {
        if let Some(icon) = cache.get(mime) {
            return icon.clone();
        }
        let icon = file_icon(mime);
        if cache.len() == 64 {
            cache.clear();
        }
        cache.insert(mime.to_owned(), icon.clone());
        icon
    });
    if icon.gicon().as_ref() != Some(themed.upcast_ref()) {
        icon.set_from_gicon(&themed);
    }
}

// Minimal desktops may lack shared-mime-info. Match the image preview
// formats by suffix when the row has no usable type, without reading files.
pub(crate) fn filename_mime(name: &str) -> glib::GString {
    if let Some((_, ext)) = name.rsplit_once('.') {
        for (suffix, mime) in [
            ("jpg", "image/jpeg"),
            ("jpeg", "image/jpeg"),
            ("png", "image/png"),
            ("gif", "image/gif"),
            ("webp", "image/webp"),
            ("bmp", "image/bmp"),
            ("pdf", "application/pdf"),
            ("doc", "application/msword"),
            (
                "docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            (
                "pptx",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ),
            (
                "xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            ("mkv", "video/x-matroska"),
            ("mp4", "video/mp4"),
            ("ico", "image/vnd.microsoft.icon"),
        ] {
            if ext.eq_ignore_ascii_case(suffix) {
                return mime.into();
            }
        }
    }
    gio::content_type_guess(Some(name), None).0
}

fn file_icon(mime: &str) -> gio::ThemedIcon {
    // Keep every symbolic fallback for photos in the image family. GTK
    // versions differ in which available alternative they resolve first.
    if mime.starts_with("image/") {
        return gio::ThemedIcon::from_names(&[
            "image-x-generic-symbolic",
            "folder-pictures-symbolic",
        ]);
    }
    // Put a recolorable document before GIO's full-color fallbacks.
    let generic = gio::content_type_get_generic_icon_name(mime);
    gio::ThemedIcon::from_names(&[
        &format!("{}-symbolic", mime.replace('/', "-")),
        &format!(
            "{}-symbolic",
            generic.as_deref().unwrap_or("text-x-generic")
        ),
        "text-x-generic-symbolic",
    ])
}

struct Columns {
    row: OnceCell<gtk::Box>,
    heading: OnceCell<gtk::Label>,
    icon: OnceCell<gtk::Image>,
    name: gtk::Label,
    named: Cell<bool>,
    fields: [OnceCell<gtk::Label>; FIELDS.len()],
    widths: Cell<Widths>,
    initial_icon_rows: Cell<u32>,
    item: glib::WeakRef<gtk::ListItem>,
    query: RowQuery,
    details_dirty: Rc<Cell<bool>>,
}

impl Columns {
    fn new(item: &gtk::ListItem, details_dirty: Rc<Cell<bool>>) -> Self {
        let name = gtk::Label::new(None);
        name.set_margin_end(ROW_INSET);
        name.set_xalign(0.);
        name.set_hexpand(true);
        name.set_single_line_mode(true);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        Self {
            row: OnceCell::new(),
            heading: OnceCell::new(),
            icon: OnceCell::new(),
            name,
            named: Cell::default(),
            fields: Default::default(),
            widths: Cell::new(Widths::NONE),
            initial_icon_rows: Cell::new(0),
            item: item.downgrade(),
            query: RowQuery::default(),
            details_dirty,
        }
    }

    fn content(&self) -> &gtk::Widget {
        match self.row.get() {
            Some(row) => row.upcast_ref(),
            None => self.name.upcast_ref(),
        }
    }

    // Keep only the accessible filename in GTK's overscan buffer. Transfer
    // the outer margins to the box when a sibling is first needed, then
    // recycle that box for the lifetime of the list item.
    fn ensure_row(&self, item: &gtk::ListItem) -> &gtk::Box {
        self.row.get_or_init(|| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, GUTTER);
            row.add_css_class("odyssey-file-row");
            row.set_margin_top(self.name.margin_top());
            row.set_margin_bottom(self.name.margin_bottom());
            row.set_margin_start(ROW_INSET);
            row.set_margin_end(ROW_INSET);
            item.set_child(gtk::Widget::NONE);
            self.name.set_margin_top(0);
            self.name.set_margin_bottom(0);
            self.name
                .set_margin_start(self.name.margin_start() - ROW_INSET);
            self.name.set_margin_end(self.name.margin_end() - ROW_INSET);
            row.append(&self.name);
            item.set_child(Some(&row));
            row
        })
    }

    fn apply_layout(self: &Rc<Self>, layout: view::Layout, widths: Widths) {
        let margin = if layout.compact() { 2 } else { 7 };
        // GTK binds rows before the first allocation. The icon and both
        // margins set a minimum height, even with very small system fonts.
        let min_height = layout.icon_size() + 2 * margin;
        self.initial_icon_rows
            .set((crate::INITIAL_WINDOW_HEIGHT as u32).div_ceil(min_height as u32));
        let inset = if self.row.get().is_none() {
            ROW_INSET
        } else {
            0
        };
        self.content().set_margin_top(margin);
        self.content().set_margin_bottom(margin);
        if let Some(icon) = self.icon.get() {
            icon.set_pixel_size(layout.icon_size());
        } else {
            // Reserve both axes so inserting the icon cannot shift the name
            // or change the estimated scroll range.
            self.name.set_height_request(layout.icon_size());
            self.name
                .set_margin_start(inset + layout.icon_size() + GUTTER);
        }
        let previous = self.widths.replace(widths);
        if previous == widths {
            return;
        }
        if self.has_fields() {
            self.layout_fields(widths);
        } else {
            // GTK maps a large buffer of offscreen rows. Reserve the exact
            // column space so the filename does not move on the next paint.
            self.name.set_margin_end(
                inset
                    + widths
                        .0
                        .into_iter()
                        .filter(|&width| width > 0)
                        .map(|width| width + GUTTER)
                        .sum::<i32>(),
            );
        }
        if FIELDS
            .iter()
            .any(|&field| widths.visible(field) != previous.visible(field))
            && let Some(item) = self.item.upgrade()
        {
            // Changing visible fields invalidates the metadata request,
            // but the item, name, tooltip and icon have not changed.
            self.reset_query();
            if self.has_fields()
                && let Some(info) = item.item().and_downcast::<gio::FileInfo>()
            {
                self.bind_fields(&info);
            }
            self.details_dirty.set(true);
        }
    }

    fn has_fields(&self) -> bool {
        self.fields.iter().any(|cell| cell.get().is_some())
    }

    fn layout_fields(&self, widths: Widths) {
        let row = self.row.get().expect("details follow the icon");
        let mut after = &self.name;
        for field in FIELDS {
            let cell = &self.fields[field as usize];
            if !widths.visible(field) {
                if let Some(label) = cell.get() {
                    label.set_visible(false);
                }
                continue;
            }
            let label = cell.get_or_init(|| {
                let label = gtk::Label::builder()
                    .xalign(0.)
                    .single_line_mode(true)
                    .max_width_chars(1)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["odyssey-file-detail"])
                    .build();
                row.insert_child_after(&label, Some(after));
                label
            });
            if !label.get_visible() {
                row.reorder_child_after(label, Some(after));
                label.set_visible(true);
            }
            label.set_width_request(widths.0[field as usize]);
            after = label;
        }
    }

    fn reset_query(&self) {
        self.query.cancel();
        self.query.finished.set(false);
        #[cfg(test)]
        self.query.requests.set(0);
    }

    fn bind_item(self: &Rc<Self>, item: &gtk::ListItem) {
        self.reset_query();
        crate::places::library::badges::bind(&self.name, item);
        let info = item.item().and_downcast::<gio::FileInfo>();
        self.content().set_visible(info.is_some());
        // A heading keeps its vertical wrapper even when the row is recycled.
        group_heading(&self.heading, info.as_ref(), || {
            let row = self.ensure_row(item);
            item.set_child(gtk::Widget::NONE);
            let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
            container.append(row);
            item.set_child(Some(&container));
            container
        });
        let Some(info) = info else { return };
        let name = info.display_name();
        self.name.set_label(&name);
        if self.icon.get().is_some() || item.position() < self.initial_icon_rows.get() {
            self.ensure_icon(item, &name);
        }
        self.bind_details(&info);
        self.details_dirty.set(true);
    }

    fn ensure_icon(self: &Rc<Self>, item: &gtk::ListItem, name: &str) -> &gtk::Image {
        // GTK binds a large buffer of offscreen names. Wait until the row
        // needs an icon before enabling tooltip tracking and copying text.
        // Rebinding an existing icon must also replace any Trash tooltip.
        self.name.set_tooltip_text(Some(name));
        self.icon.get_or_init(|| {
            let icon = gtk::Image::builder()
                .accessible_role(gtk::AccessibleRole::Presentation)
                .css_classes(["odyssey-file-icon"])
                .pixel_size(self.name.height_request())
                .build();
            let row = self.ensure_row(item);
            // Only promoted rows can start metadata reads. Install this once,
            // after reparenting the label, and keep it across row recycling.
            self.name.connect_unmap(glib::clone!(
                #[weak(rename_to = columns)]
                self,
                move |_| columns.query.cancel()
            ));
            self.name.set_margin_start(0);
            self.name.set_height_request(-1);
            row.prepend(&icon);
            icon
        })
    }

    fn bind_details(&self, info: &gio::FileInfo) {
        if let Some(icon) = self.icon.get() {
            Self::bind_icon(icon, info, &self.name);
        }
        if self.has_fields() {
            self.bind_fields(info);
        }
    }

    fn bind_icon(icon: &gtk::Image, info: &gio::FileInfo, name: &gtk::Label) {
        if info.file_type() == gio::FileType::Directory {
            bind_folder_icon(icon, info);
        } else if let Some(app) = launcher::cached(info) {
            icon.remove_css_class("odyssey-folder-icon");
            icon.set_from_gicon(&app);
        } else if let Some(mime) =
            info.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        {
            // Empty files have no useful content type. Use the extension
            // from the bound row. Local metadata queries omit display-name.
            if mime == "application/x-zerosize" || gio::content_type_is_unknown(&mime) {
                bind_file_icon(icon, &filename_mime(&name.text()));
            } else {
                bind_file_icon(icon, &mime);
            }
        } else {
            icon.remove_css_class("odyssey-folder-icon");
            if icon.icon_name().as_deref() != Some("text-x-generic-symbolic") {
                icon.set_icon_name(Some("text-x-generic-symbolic"));
            }
        }
    }

    fn bind_fields(&self, info: &gio::FileInfo) {
        for field in FIELDS.into_iter().filter(|f| self.widths.get().visible(*f)) {
            let label = self.fields[field as usize].get().expect("visible detail");
            let (value, tooltip) = field.format(info);
            label.set_label(value.as_deref().unwrap_or("—"));
            label.set_tooltip_text(Some(&tooltip));
        }
    }
}

fn file_size(info: &gio::FileInfo) -> Option<glib::GString> {
    if info.file_type() != gio::FileType::Regular
        || !info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
    {
        return None;
    }
    u64::try_from(info.size()).ok().map(glib::format_size)
}

fn show_sort_order(row: &gtk::Box, order: SortOrder) {
    let (arrow, direction, sort) = if order.descending {
        ("↓", tr("descending"), gtk::AccessibleSort::Descending)
    } else {
        ("↑", tr("ascending"), gtk::AccessibleSort::Ascending)
    };
    let name = tr("Name");
    let mut hidden = None;
    let fields = FIELDS.map(|field| (field.key(), field.title()));
    let children = std::iter::successors(row.first_child(), |child| child.next_sibling());
    for ((key, title), child) in std::iter::once((Some(SortKey::Name), name.as_str()))
        .chain(fields)
        .zip(children)
    {
        let Ok(button) = child.downcast::<gtk::Button>() else {
            continue;
        };
        let label = button
            .child()
            .and_downcast::<gtk::Label>()
            .expect("header label");
        if key == Some(order.key) {
            if !button.get_visible() {
                hidden = Some(title);
            }
            label.set_label(&format!("{title} {arrow}"));
            let full = format!("{title}, {direction}");
            button.set_tooltip_text(Some(&full));
            crate::accessibility::set_sort_accessibility(&button, &full, sort);
        } else {
            label.set_label(title);
            button.set_tooltip_text(Some(title));
            crate::accessibility::set_sort_accessibility(&button, title, gtk::AccessibleSort::None);
        }
    }
    if let Some(title) = hidden {
        let button = row.first_child().and_downcast::<gtk::Button>().unwrap();
        let label = button.child().and_downcast::<gtk::Label>().unwrap();
        label.set_label(&format!("{name}   ·   {title} {arrow}"));
        let full = tr("Name, sorted by {title}, {direction}")
            .replace("{title}", title)
            .replace("{direction}", &direction);
        button.set_tooltip_text(Some(&full));
        crate::accessibility::set_sort_accessibility(&button, &full, gtk::AccessibleSort::None);
    }
}

fn column_headings(directory: &Directory) -> (gtk::Box, gtk::Label) {
    let row = gtk::Box::builder()
        .spacing(GUTTER)
        .margin_start(16)
        .margin_end(16)
        .height_request(30)
        .css_classes(["odyssey-file-headings"])
        .build();
    let mut name = None;
    let fields = FIELDS.map(|field| (field.key(), field.title()));
    for (key, title) in std::iter::once((Some(SortKey::Name), tr("Name").as_str())).chain(fields) {
        let label = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .max_width_chars(1)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let Some(key) = key else {
            label.set_focusable(true);
            label.set_tooltip_text(Some(title));
            row.append(&label);
            continue;
        };
        if key == SortKey::Name {
            name = Some(label.clone());
        }
        let button = gtk::Button::builder()
            .child(&label)
            .hexpand(key == SortKey::Name)
            .has_frame(false)
            .build();
        button.connect_clicked(glib::clone!(
            #[weak]
            directory,
            move |_| {
                directory.sort_by(key);
            }
        ));
        row.append(&button);
    }
    directory.connect_local(
        "sort-changed",
        false,
        glib::clone!(
            #[weak]
            row,
            #[weak]
            directory,
            #[upgrade_or]
            None,
            move |_| {
                show_sort_order(&row, directory.sort_order());
                None
            }
        ),
    );
    (row, name.expect("name heading"))
}

const MAX_REMOTE_READS: u8 = 16;
const REMOTE_HISTORY: usize = 128;

const MAX_LOCAL_READS: u8 = 3;
type LocalRead = (gio::Cancellable, LocalBoxFuture<'static, ()>);

// Run a few native metadata reads together instead of asking GIO for a
// worker per row. A cancelled read yields its slot even if a mount stalls.
#[derive(Default)]
struct LocalReads {
    active: Cell<u8>,
    waiting: RefCell<std::collections::VecDeque<LocalRead>>,
}

impl LocalReads {
    fn submit(
        self: &Rc<Self>,
        cancel: gio::Cancellable,
        query: impl Future<Output = ()> + 'static,
    ) {
        let mut next = (cancel, query.boxed_local());
        if self.active.get() == MAX_LOCAL_READS {
            let mut waiting = self.waiting.borrow_mut();
            waiting.retain(|(token, _)| !token.is_cancelled());
            waiting.push_back(next);
            return;
        }
        self.active.set(self.active.get() + 1);
        let owner = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            loop {
                let (cancel, query) = next;
                if !cancel.is_cancelled() {
                    let _ = gio::CancellableFuture::new(query, cancel).await;
                }
                let Some(reads) = owner.upgrade() else { return };
                let Some(queued) = reads.waiting.borrow_mut().pop_front() else {
                    reads.active.set(reads.active.get() - 1);
                    return;
                };
                next = queued;
            }
        });
    }
}

type DetailRead = LocalBoxFuture<'static, Result<gio::FileInfo, glib::Error>>;

// Remote reads revisit the view's bounded set of mapped rows when a slot
// opens. Native reads use the separate, shorter queue above.
#[derive(Default)]
struct DetailReads {
    local: Rc<LocalReads>,
    // Use the model object as the key. Refresh replaces it, so a late
    // response cannot satisfy a request for a new file at the same URI.
    pending: RefCell<std::collections::HashMap<(gio::FileInfo, String), WeakShared<DetailRead>>>,
    active: Cell<u8>,
    waiting: Cell<bool>,
    // Directory stores weak row identities. Keep a few pages alive, never
    // an extra attribute vector proportional to the entire remote folder.
    recent: RefCell<std::collections::VecDeque<gio::FileInfo>>,
}

impl DetailReads {
    fn query(
        &self,
        info: &gio::FileInfo,
        file: &gio::File,
        attributes: &str,
    ) -> Shared<DetailRead> {
        let mut pending = self.pending.borrow_mut();
        let key = (info.clone(), attributes.to_owned());
        if let Some(read) = pending.get(&key).and_then(WeakShared::upgrade) {
            return read;
        }
        pending.retain(|_, read| read.upgrade().is_some());
        let query = file
            .query_info_future(
                attributes,
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT,
            )
            .shared();
        pending.insert(key, query.downgrade().unwrap());
        query
    }

    fn remember(&self, info: &gio::FileInfo) {
        let mut recent = self.recent.borrow_mut();
        if recent.len() == REMOTE_HISTORY {
            recent.pop_front();
        }
        recent.push_back(info.clone());
    }

    fn acquire(&self) -> bool {
        if self.active.get() >= MAX_REMOTE_READS {
            self.waiting.set(true);
            return false;
        }
        self.active.set(self.active.get() + 1);
        true
    }

    fn release(&self) -> bool {
        self.active.set(self.active.get() - 1);
        if self.active.get() == 0 {
            self.pending.borrow_mut().clear();
        }
        self.waiting.take()
    }
}

fn merge_details(listed: &gio::FileInfo, details: &gio::FileInfo) -> gio::FileInfo {
    // The model uses the listed type as part of item identity. If only
    // the fallback knows the type, resolve it for display on a private copy.
    let listed = if listed.file_type() == gio::FileType::Unknown
        && details.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_TYPE)
    {
        let copy = listed.dup();
        copy.set_file_type(details.file_type());
        copy
    } else {
        listed.clone()
    };
    if !listed.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
        && details.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
        && details.size() >= 0
    {
        listed.set_size(details.size());
    }
    if !listed.has_attribute(gio::FILE_ATTRIBUTE_TIME_MODIFIED)
        && details.has_attribute(gio::FILE_ATTRIBUTE_TIME_MODIFIED)
    {
        listed.set_attribute_uint64(
            gio::FILE_ATTRIBUTE_TIME_MODIFIED,
            details.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED),
        );
        for key in [
            "time::modified-nsec",
            gio::FILE_ATTRIBUTE_TIME_MODIFIED_USEC.as_str(),
        ] {
            if details.has_attribute(key) {
                listed.set_attribute_uint32(key, details.attribute_uint32(key));
            }
        }
    }
    if !listed.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        && let Some(kind) = details.attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
    {
        listed.set_attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE, &kind);
    }
    listed
}

fn listed_details_cover(info: &gio::FileInfo, widths: Widths) -> bool {
    let kind = info.file_type();
    kind != gio::FileType::Unknown
        && (kind == gio::FileType::Directory
            || info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE))
        && (!widths.visible(Field::Size)
            || kind != gio::FileType::Regular
            || info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE))
        && (!widths.visible(Field::Modified)
            || info.has_attribute(gio::FILE_ATTRIBUTE_TIME_MODIFIED))
}

#[derive(Default)]
struct RowQuery {
    request: RefCell<Option<gio::Cancellable>>,
    finished: Cell<bool>,
    #[cfg(test)]
    requests: Cell<usize>,
}

impl Drop for RowQuery {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl RowQuery {
    fn cancel(&self) {
        if let Some(previous) = self.request.take() {
            previous.cancel();
        }
    }

    fn load(
        &self,
        list: &gtk::ListView,
        columns: &Rc<Columns>,
        reads: &Rc<DetailReads>,
        rapid_scroll: bool,
        prefetch: bool,
    ) {
        if self.finished.get() {
            return;
        }
        let busy = self.request.borrow().is_some();
        // When paging locally the next paint will retry metadata reads.
        // Only new icons and cancellation still need geometry this frame.
        if (rapid_scroll && !busy && columns.icon.get().is_some()) || !columns.content().is_mapped()
        {
            return;
        }
        let Some(bounds) = columns.content().compute_bounds(list) else {
            return;
        };
        let height = list.height() as f32;
        let bottom = bounds.y() + bounds.height();
        let visible = bounds.y() < height && bottom > 0.;
        if !visible {
            // GTK keeps some offscreen rows mapped. Drop their queued work
            // so a new page can make progress.
            if busy {
                self.cancel();
            }
            // The initial bind already covers the first viewport. Avoid
            // reparenting offscreen rows until the user starts scrolling.
            if !prefetch
                || columns.icon.get().is_some()
                || bounds.height() <= 0.
                || bounds.y() >= height * 2.
                || bottom <= -height
            {
                return;
            }
        }
        if busy {
            return;
        }
        let Some(item) = columns.item.upgrade() else {
            return;
        };
        let Some(info) = item.item().and_downcast::<gio::FileInfo>() else {
            return;
        };
        if columns.icon.get().is_none() {
            Columns::bind_icon(
                columns.ensure_icon(&item, &info.display_name()),
                &info,
                &columns.name,
            );
        }
        if !visible || rapid_scroll {
            return;
        }
        // The row wrapper can still be floating during the initial bind.
        // Attach the relation once GTK has parented and allocated it.
        if !columns.named.get()
            && let Some(wrapper) = item.child().and_then(|child| child.parent())
        {
            crate::accessibility::file_row(&wrapper, &columns.name);
            columns.named.set(true);
        }
        let Some(file) = info
            .attribute_object("standard::file")
            .and_downcast::<gio::File>()
        else {
            return;
        };
        let widths = columns.widths.get();
        let had_fields = columns.has_fields();
        if widths != Widths::NONE && !had_fields {
            columns.name.set_margin_end(0);
            columns.layout_fields(widths);
            columns.bind_fields(&info);
        }
        let launcher = (columns.name.text().ends_with(".desktop")
            && launcher::candidate(&info, &file))
        .then(|| info.clone());
        let remote = if info.has_attribute(crate::directory::REMOTE_DETAILS) {
            if !info.boolean(crate::directory::REMOTE_DETAILS) {
                info.set_attribute_boolean(crate::directory::REMOTE_DETAILS, true);
                // A sort may have filled a field after this row was bound.
                if had_fields
                    && (info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
                        || info.has_attribute(gio::FILE_ATTRIBUTE_TIME_MODIFIED))
                {
                    columns.bind_fields(&info);
                }
            }
            if listed_details_cover(&info, widths) {
                self.finished.set(true);
                return;
            }
            if !reads.acquire() {
                return;
            }
            Some((
                reads.clone(),
                list.downgrade(),
                columns.details_dirty.clone(),
                info,
            ))
        } else {
            None
        };
        let request = gio::Cancellable::new();
        self.request.replace(Some(request.clone()));
        // The stored name is an opaque key. Show the original location for
        // visible Trash rows so identical display names can be distinguished.
        let in_trash = file.has_uri_scheme("trash");
        let mut attributes = widths.attributes(in_trash);
        if remote.is_some() && widths.visible(Field::Modified) {
            // Match the precision of the sort and grouping keys.
            attributes.push_str(",time::modified-nsec,time::modified-usec");
        }
        let flags = if in_trash {
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS
        } else {
            gio::FileQueryInfoFlags::NONE
        };
        #[cfg(test)]
        self.requests.set(self.requests.get() + 1);
        let shared = remote
            .as_ref()
            .map(|(reads, _, _, info)| reads.query(info, &file, &attributes));
        let finish = {
            let columns = Rc::downgrade(columns);
            let request = request.clone();
            move |result: Result<gio::FileInfo, glib::Error>| {
                if let Some((reads, list, dirty, _)) = &remote
                    && reads.release()
                    && let Some(list) = list.upgrade()
                {
                    dirty.set(true);
                    list.queue_draw();
                }
                let Some(columns) = columns.upgrade() else {
                    return;
                };
                if request.is_cancelled() {
                    return;
                }
                columns.query.request.take();
                // A failed read must not retry on every scroll. A fresh
                // binding (including refresh) permits another attempt.
                columns.query.finished.set(true);
                if let Ok(details) = result {
                    if let Some((reads, _, _, listed)) = remote {
                        // A partial response must not erase values that
                        // were present in the directory listing.
                        columns.bind_details(&merge_details(&listed, &details));
                        reads.remember(&listed);
                    } else {
                        columns.bind_details(&details);
                    }
                    if in_trash && let Some(path) = crate::trash::original_path(&details) {
                        columns
                            .name
                            .set_tooltip_text(Some(&glib::filename_display_name(path)));
                    }
                }
            }
        };
        if let Some(shared) = shared {
            // Cancelling one recycled row detaches only that waiter. GIO
            // cancels the underlying query when its last waiter leaves.
            glib::spawn_future_local(async move {
                let result = gio::CancellableFuture::new(shared, request).await;
                finish(result.unwrap_or_else(|e| Err(e.into())));
            });
        } else if file.is_native() {
            reads.local.submit(request, async move {
                let result = file
                    .query_info_future(&attributes, flags, glib::Priority::DEFAULT)
                    .await;
                // GIO's metadata reply omits the identity carried by the listing.
                if let Ok(details) = &result
                    && details.file_type() == gio::FileType::Directory
                {
                    details.set_attribute_object("standard::file", &file);
                }
                if let (Some(launcher), Ok(details)) = (launcher, &result)
                    && let Some(icon) = launcher::resolve(&launcher, &file).await
                {
                    details.set_attribute_object(launcher::ICON, &icon);
                }
                finish(result);
            });
        } else {
            file.query_info_async(
                &attributes,
                flags,
                glib::Priority::DEFAULT,
                Some(&request),
                finish,
            );
        }
    }
}

// A heading belongs to the first visible file in a section. GTK recycles
// that file as a unit, keeping arrows, ranges and context menus file-only.
fn group_heading(
    label: &OnceCell<gtk::Label>,
    info: Option<&gio::FileInfo>,
    container: impl FnOnce() -> gtk::Box,
) {
    let title = info.and_then(|info| info.attribute_string(crate::directory::GROUP_HEADING));
    if let Some(title) = title {
        let heading = label.get_or_init(|| {
            let heading = gtk::Label::builder()
                .accessible_role(gtk::AccessibleRole::Heading)
                .xalign(0.)
                .single_line_mode(true)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(1)
                .css_classes(["odyssey-group-heading"])
                .build();
            container().prepend(&heading);
            heading
        });
        heading.set_label(&title);
        heading.set_tooltip_text(Some(&title));
        heading.set_visible(true);
    } else if let Some(heading) = label.get() {
        heading.set_visible(false);
    }
}

pub(super) fn entry_rows(view: &Rc<View>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let view = view.clone();
    factory.connect_setup(move |_, item| {
        let columns = Rc::new(Columns::new(item, view.details_dirty.clone()));
        view.track(&columns);
        columns.name.add_css_class("odyssey-file-name");
        item.set_child(Some(&columns.name));
        let dirty = view.details_dirty.clone();
        columns.name.connect_map(move |_| dirty.set(true));
        item.connect_item_notify(move |item| columns.bind_item(item));
    });
    factory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_recycled_row_cancels_its_current_read() {
        let query = RowQuery::default();
        let first = gio::Cancellable::new();
        query.request.replace(Some(first.clone()));
        query.cancel();
        assert!(first.is_cancelled());

        let next = gio::Cancellable::new();
        query.request.replace(Some(next.clone()));
        assert!(!next.is_cancelled());
        drop(query);
        assert!(next.is_cancelled());
    }

    #[test]
    #[ignore = "requires GTK and a private session bus"]
    fn empty_files_resolve_to_symbolic_type_icons() {
        crate::tests::in_private_trash_session(
            "files::tests::empty_files_resolve_to_symbolic_type_icons",
            |home| {
                gtk::init().unwrap();
                // Adwaita's MIME icon set varies across distributions. Exercise
                // GTK lookup with both fallbacks present and no JPEG-specific icon.
                let root = home.join("TestIcons");
                let icons = root.join("16x16");
                std::fs::create_dir_all(&icons).unwrap();
                std::fs::write(
                    root.join("index.theme"),
                    "[Icon Theme]\nName=TestIcons\nDirectories=16x16\n\n[16x16]\nSize=16\nType=Fixed\nContext=MimeTypes\n",
                )
                .unwrap();
                for kind in ["image", "text"] {
                    std::fs::write(
                        icons.join(format!("{kind}-x-generic-symbolic.svg")),
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16"/></svg>"#,
                    )
                    .unwrap();
                }
                let theme = gtk::IconTheme::new();
                theme.set_search_path(&[home]);
                theme.set_theme_name(Some("TestIcons"));
                let icon = gtk::Image::new();
                let info = gio::FileInfo::new();
                info.set_file_type(gio::FileType::Regular);
                info.set_attribute_string(
                    gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE,
                    "application/x-zerosize",
                );
                for (name, expected) in [
                    ("photo.jpg", "image-x-generic-symbolic"),
                    ("photo.JPEG", "image-x-generic-symbolic"),
                    ("photo.PnG", "image-x-generic-symbolic"),
                    ("unknown", "text-x-generic-symbolic"),
                ] {
                    Columns::bind_icon(&icon, &info, &gtk::Label::new(Some(name)));
                    let requested = icon.gicon().and_downcast::<gio::ThemedIcon>().unwrap();
                    let names = requested.names();
                    assert!(names.iter().any(|n| n == expected), "{name}: {names:?}");
                    let resolved = theme.lookup_by_gicon(
                        &requested,
                        20,
                        1,
                        gtk::TextDirection::Ltr,
                        gtk::IconLookupFlags::empty(),
                    );
                    assert!(resolved.is_symbolic(), "{name}: {:?}", resolved.icon_name());
                    let chosen = resolved.icon_name().unwrap();
                    let chosen = chosen.to_string_lossy();
                    if expected == "image-x-generic-symbolic" {
                        // The toolkit's resource icons can precede the test
                        // theme on GTK 4.14. Both choices must depict pictures.
                        assert_eq!(names[0].as_str(), expected);
                        assert!(names.iter().any(|n| n == "folder-pictures-symbolic"));
                        assert!(
                            chosen == expected || chosen == "folder-pictures-symbolic",
                            "{name}: {chosen} from {names:?}"
                        );
                    } else {
                        assert_eq!(chosen, expected, "{name}: {names:?}");
                    }
                }
            },
        );
    }

    #[test]
    fn native_reads_skip_recycled_rows_and_fill_each_free_slot() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let reads = Rc::new(LocalReads::default());
                let started = Rc::new(RefCell::new(Vec::new()));
                let enqueue = |id| {
                    let cancel = gio::Cancellable::new();
                    let log = started.clone();
                    reads.submit(cancel.clone(), async move {
                        log.borrow_mut().push(id);
                        // No underlying I/O completion, even after cancellation.
                        std::future::pending::<()>().await;
                    });
                    cancel
                };
                let drain = || while context.iteration(false) {};
                let pending = [enqueue(0), enqueue(1), enqueue(2)];
                let recycled = enqueue(3);
                let next = enqueue(4);
                drain();
                assert_eq!(*started.borrow(), [0, 1, 2]);
                recycled.cancel();
                pending[0].cancel();
                drain();
                assert_eq!(*started.borrow(), [0, 1, 2, 4]);
                for id in 5..100 {
                    enqueue(id).cancel();
                }
                let last = enqueue(100);
                assert_eq!(reads.waiting.borrow().len(), 1);
                pending[1].cancel();
                drain();
                assert_eq!(*started.borrow(), [0, 1, 2, 4, 100]);
                for token in [last, next, pending[2].clone()] {
                    token.cancel();
                }
                drain();
                assert_eq!(reads.active.get(), 0);
            })
            .unwrap();
    }

    #[test]
    fn partial_remote_fields_preserve_known_values_and_limit_requests() {
        let reads = DetailReads::default();
        for _ in 0..MAX_REMOTE_READS {
            assert!(reads.acquire());
        }
        assert!(!reads.acquire());
        assert!(reads.release());
        assert!(!reads.release());
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Regular);
        info.set_size(0);
        info.set_attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE, "text/plain");
        assert!(listed_details_cover(&info, Widths::NONE));
        assert!(!listed_details_cover(&info, Widths::defaults(false)));
        let partial = gio::FileInfo::new();
        partial.set_attribute_uint64("time::modified", 42);
        partial.set_attribute_uint32("time::modified-usec", 123);
        merge_details(&info, &partial);
        assert!(listed_details_cover(&info, Widths::defaults(false)));
        assert_eq!(info.size(), 0);
        assert_eq!(info.attribute_uint64("time::modified"), 42);
        assert_eq!(
            crate::scan::SortKey::Modified.value_from_info(&info, info.file_type()),
            Some((42, 123_000))
        );
    }

    #[test]
    fn concurrent_detail_reads_follow_the_row_and_requested_attributes() {
        let reads = DetailReads::default();
        let row = gio::FileInfo::new();
        let file = gio::File::for_path(".");
        let first = reads.query(&row, &file, "standard::size");
        let second = reads.query(&row, &file, "standard::size");
        assert!(first.ptr_eq(&second));
        drop(first);
        assert!(second.ptr_eq(&reads.query(&row, &file, "standard::size")));
        assert!(!second.ptr_eq(&reads.query(&row, &file, "time::modified")));
        assert!(!second.ptr_eq(&reads.query(&row.dup(), &file, "standard::size")));
    }

    #[test]
    fn remote_history_keeps_only_recent_row_objects_alive() {
        let reads = DetailReads::default();
        let first = gio::FileInfo::new();
        let weak = first.downgrade();
        reads.remember(&first);
        drop(first);
        assert!(weak.upgrade().is_some());
        for _ in 0..REMOTE_HISTORY {
            reads.remember(&gio::FileInfo::new());
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(reads.recent.borrow().len(), REMOTE_HISTORY);
    }

    #[test]
    fn missing_remote_kind_can_be_resolved_without_changing_the_model() {
        let row = gio::FileInfo::new();
        row.set_file_type(gio::FileType::Unknown);
        let details = gio::FileInfo::new();
        details.set_file_type(gio::FileType::Regular);
        details.set_size(13);
        let resolved = merge_details(&row, &details);
        assert_eq!(file_size(&resolved), Some(glib::format_size(13)));
        assert_eq!(row.file_type(), gio::FileType::Unknown);
    }

    #[test]
    fn sizes_require_a_regular_file_and_known_metadata() {
        let file = gio::FileInfo::new();
        file.set_file_type(gio::FileType::Regular);
        assert!(file_size(&file).is_none());
        file.set_size(0);
        assert_eq!(file_size(&file), Some(glib::format_size(0)));
        file.set_file_type(gio::FileType::Directory);
        assert!(file_size(&file).is_none());
    }
}
