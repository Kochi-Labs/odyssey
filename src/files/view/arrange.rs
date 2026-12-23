//! One menu model for the active folder's toolbar and View menu.
use super::{Directory, View, tr};
use crate::{
    directory::{ItemKind, NameMode},
    i18n::mark,
    scan::{SortKey, SortOrder},
    search::SearchBar,
};
use gtk::{gio, glib, prelude::*};
use std::rc::Rc;

// Direction is part of the choice. Re-selecting the checked row must not
// invert the order or restart a metadata scan.
const ORDERS: [(SortKey, bool, &str, &str); 8] = [
    (SortKey::Name, false, "name-asc", mark("Name (A–Z)")),
    (SortKey::Name, true, "name-desc", mark("Name (Z–A)")),
    (
        SortKey::Size,
        true,
        "size-desc",
        mark("Size (largest first)"),
    ),
    (
        SortKey::Size,
        false,
        "size-asc",
        mark("Size (smallest first)"),
    ),
    (
        SortKey::Modified,
        true,
        "modified-desc",
        mark("Modified (newest first)"),
    ),
    (
        SortKey::Modified,
        false,
        "modified-asc",
        mark("Modified (oldest first)"),
    ),
    (
        SortKey::Deleted,
        true,
        "deleted-desc",
        mark("Deleted (newest first)"),
    ),
    (
        SortKey::Deleted,
        false,
        "deleted-asc",
        mark("Deleted (oldest first)"),
    ),
];
const KINDS: [(ItemKind, &str, &str); 4] = [
    (ItemKind::Any, "any", mark("All items")),
    (ItemKind::Files, "files", mark("Files")),
    (ItemKind::Folders, "folders", mark("Folders")),
    (ItemKind::Links, "links", mark("Symbolic links")),
];

fn order_id(order: SortOrder) -> &'static str {
    ORDERS
        .iter()
        .find(|(key, desc, ..)| *key == order.key && *desc == order.descending)
        .unwrap()
        .2
}

fn sort_menu(directory: &Directory, actions: &gio::SimpleActionGroup) -> gio::Menu {
    let menu = gio::Menu::new();
    let sort = gio::SimpleAction::new_stateful(
        "sort-order",
        Some(glib::VariantTy::STRING),
        &order_id(directory.sort_order()).to_variant(),
    );
    sort.connect_activate(glib::clone!(
        #[weak]
        directory,
        move |_, target| {
            if let Some(id) = target.and_then(|v| v.str())
                && let Some(&(key, descending, ..)) = ORDERS.iter().find(|(_, _, v, _)| *v == id)
            {
                directory.set_sort_order(SortOrder { key, descending });
            }
        }
    ));
    actions.add_action(&sort);
    directory.connect_local(
        "sort-changed",
        false,
        glib::clone!(
            #[weak]
            sort,
            #[weak]
            directory,
            #[upgrade_or]
            None,
            move |_| {
                sort.set_state(&order_id(directory.sort_order()).to_variant());
                None
            }
        ),
    );
    directory.watch_folder(glib::clone!(
        #[weak]
        sort,
        #[weak]
        menu,
        move |dir| {
            sort.set_state(&order_id(dir.sort_order()).to_variant());
            let len = if dir.is_trash() {
                ORDERS.len()
            } else {
                ORDERS.len() - 2
            };
            while menu.n_items() as usize > len {
                menu.remove(menu.n_items() - 1);
            }
            for (_, _, id, label) in &ORDERS[menu.n_items() as usize..len] {
                menu.append(Some(&tr(label)), Some(&format!("win.sort-order::{id}")));
            }
        }
    ));
    menu
}

impl View {
    pub(crate) fn arrange_button(
        &self,
        directory: &Directory,
        search: &Rc<SearchBar>,
        actions: &gio::SimpleActionGroup,
    ) -> gtk::MenuButton {
        let menu = gio::Menu::new();
        menu.append_section(Some(&tr("Sort By")), &sort_menu(directory, actions));
        let kinds = gio::Menu::new();
        for (_, id, label) in KINDS {
            kinds.append(Some(&tr(label)), Some(&format!("win.filter-kind::{id}")));
        }
        menu.append_section(Some(&tr("Filter By")), &kinds);
        let filters = gio::Menu::new();
        filters.append(Some(&tr("Filter by Name…")), Some("win.filter-mode::name"));
        filters.append(
            Some(&tr("Filter by Extension…")),
            Some("win.filter-mode::extension"),
        );
        filters.append(Some(&tr("Clear Filters")), Some("win.clear-filters"));
        menu.append_section(None, &filters);

        let kind = gio::SimpleAction::new_stateful(
            "filter-kind",
            Some(glib::VariantTy::STRING),
            &"any".to_variant(),
        );
        kind.connect_activate(glib::clone!(
            #[weak]
            search,
            move |_, target| {
                if let Some(id) = target.and_then(|v| v.str())
                    && let Some(&(kind, ..)) = KINDS.iter().find(|(_, v, _)| *v == id)
                {
                    search.filter_kind(kind);
                }
            }
        ));
        actions.add_action(&kind);
        let mode = gio::SimpleAction::new("filter-mode", Some(glib::VariantTy::STRING));
        mode.connect_activate(glib::clone!(
            #[weak]
            search,
            move |_, target| match target.and_then(|v| v.str()) {
                Some("name") => search.filter_mode(NameMode::Contains),
                Some("extension") => search.filter_mode(NameMode::Extension),
                _ => (),
            }
        ));
        actions.add_action(&mode);
        let clear = gio::SimpleAction::new("clear-filters", None);
        clear.connect_activate(glib::clone!(
            #[weak]
            search,
            move |_, _| search.reset()
        ));
        actions.add_action(&clear);

        let title = tr("Sort & Filter");
        self.menu.append_submenu(Some(&title), &menu);
        let button = gtk::MenuButton::builder()
            .icon_name("view-sort-ascending-symbolic")
            .tooltip_text(title.as_str())
            .build();
        crate::accessibility::set_label(button.upcast_ref(), &title);
        let update = glib::clone!(
            #[weak]
            kind,
            #[weak]
            clear,
            #[weak]
            button,
            move |dir: &Directory| {
                let options = dir.filter_options();
                let id = KINDS.iter().find(|(k, ..)| *k == options.kind).unwrap().1;
                kind.set_state(&id.to_variant());
                clear.set_enabled(dir.is_filtered() || options != Default::default());
                if dir.is_filtered() {
                    button.add_css_class("suggested-action");
                } else {
                    button.remove_css_class("suggested-action");
                }
            }
        );
        update(directory);
        directory.connect_filter_text_notify(update);
        crate::menu_on_open(button, move || menu.clone())
    }
}
