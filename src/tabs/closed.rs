//! Remember navigation state without keeping GTK pages, selections, monitors
//! or outstanding directory reads alive.
use super::*;

struct Pane {
    folder: gio::File,
    history: FolderHistory,
    filter: String,
    options: crate::directory::SearchOptions,
    hidden: bool,
}

impl Pane {
    fn capture(page: &Page) -> Option<Self> {
        Some(Self {
            folder: page.directory.file()?,
            history: page.history.borrow().clone(),
            filter: page.directory.filter_text(),
            options: page.directory.filter_options(),
            hidden: page.directory.shows_hidden(),
        })
    }
}

struct ClosedTab {
    index: u32,
    left: Pane,
    right: Option<Pane>,
    focus_right: bool,
}

#[derive(Default)]
pub(super) struct Closed(VecDeque<ClosedTab>);

impl Closed {
    pub(super) fn remember(&mut self, index: u32, tab: &Tab) {
        let current = tab.active();
        let (left, right, focus_right) = match tab.split_pages() {
            Some([left, right]) => (left, Pane::capture(&right), Rc::ptr_eq(&current, &right)),
            None => (current, None, false),
        };
        let Some(left) = Pane::capture(&left) else {
            return;
        };
        if self.0.len() == CLOSED_LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(ClosedTab {
            index,
            left,
            right,
            focus_right,
        });
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

fn preferences(
    page: &Page,
    filter: String,
    options: crate::directory::SearchOptions,
    hidden: bool,
) {
    page.hidden.set_active(hidden);
    page.directory.set_filter(&filter, options);
}

impl Tabs {
    pub(super) fn reopen(self: &Rc<Self>) {
        let Some(saved) = self.closed.borrow_mut().0.pop_back() else {
            return;
        };
        self.update_reopen();
        // Read current contents from the original GFiles, including non-UTF-8
        // paths. A missing location gets the usual recoverable error page.
        let left = saved.left;
        let Some(tab) = self.insert(
            Directory::for_folder(&left.folder),
            left.history,
            saved.index,
            true,
        ) else {
            return;
        };
        preferences(&tab.active(), left.filter, left.options, left.hidden);
        if let Some(right) = saved.right
            && let Some(page) = tab.restore_split(&right.folder, right.history)
        {
            preferences(&page, right.filter, right.options, right.hidden);
            if saved.focus_right {
                tab.focus(&page);
            }
        }
    }
}
