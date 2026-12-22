//! Extension options are built on demand. Only Custom Actions can launch a
//! tool, after the existing selection checks and command review.
use crate::Directory;
use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};

pub(super) fn install(actions: &impl IsA<gio::ActionMap>, files: &gtk::Box, directory: &Directory) {
    let action = gio::SimpleAction::new("plugins", None);
    action.connect_activate(glib::clone!(
        #[weak]
        files,
        #[weak]
        directory,
        move |_, _| show(&files, &directory)
    ));
    actions.add_action(&action);
}

fn description(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(44)
        .xalign(0.)
        .build()
}

#[cold]
fn show(files: &gtk::Box, directory: &Directory) {
    let Some(parent) = files.root().and_downcast::<gtk::Window>() else {
        return;
    };
    // Search and library views can hide a previous folder selection.
    let actions = gio::SimpleActionGroup::new();
    if files.is_mapped() {
        crate::custom_actions::offer(
            &actions,
            &gio::Menu::new(),
            files.upcast_ref(),
            directory,
            &directory.selection_model().selection(),
        );
    }
    let eligible = actions.has_action("custom-actions");
    let dialog = gtk::Dialog::builder()
        .title("Plugins")
        .transient_for(&parent)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(430)
        .build();
    let panel = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_start(18)
        .margin_end(18)
        .margin_top(18)
        .margin_bottom(18)
        .build();
    let heading = description("Custom Actions");
    heading.add_css_class("title-3");
    panel.append(&heading);
    panel.append(&description(if eligible {
        "Use a trusted program with the selected items. Review the command and file paths before running it."
    } else {
        "Select 1–64 local files or folders to review custom actions. You can also right-click your selection and choose Quick Actions → Custom Actions."
    }));
    let setup = gtk::Expander::new(Some("Set up custom actions"));
    let instructions = gtk::Box::new(gtk::Orientation::Vertical, 8);
    instructions.set_margin_top(8);
    instructions.append(&description(
        "Add a section for each trusted program in this file.",
    ));
    let path = glib::user_config_dir().join("odyssey/actions.conf");
    let location = description(&path.to_string_lossy());
    location.set_selectable(true);
    location.add_css_class("monospace");
    instructions.append(&location);
    instructions.append(&description(
        "For example, if Kate is installed at /usr/bin/kate, use the following entry.",
    ));
    let example = description("[Open in Kate]\nProgram=/usr/bin/kate\nArg=--new");
    example.set_selectable(true);
    example.add_css_class("monospace");
    instructions.append(&example);
    setup.set_child(Some(&instructions));
    panel.append(&setup);
    panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let packs = gtk::Button::with_label(&tr("Manage Action Packs…"));
    packs.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| dialog.response(gtk::ResponseType::Other(1))
    ));
    panel.append(&packs);
    dialog.content_area().append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(420)
            .child(&panel)
            .build(),
    );
    dialog.add_button("Close", gtk::ResponseType::Close);
    let review = dialog.add_button("Review Actions…", gtk::ResponseType::Accept);
    review.set_sensitive(eligible);
    review.add_css_class("suggested-action");
    dialog.connect_response(move |dialog, response| {
        dialog.destroy();
        if response == gtk::ResponseType::Other(1) {
            crate::custom_actions::manage(&parent);
        } else if response == gtk::ResponseType::Accept && eligible {
            actions.activate_action("custom-actions", None);
        }
    });
    dialog.present();
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn plugins_review_requires_a_selection_and_confirmation() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    use std::fs;

    in_private_trash_session(
        "files::view::plugins::plugins_review_requires_a_selection_and_confirmation",
        |home| {
            gtk::init().unwrap();
            let marker = home.join("marker");
            let config = crate::custom_actions::tests::fixture(&glib::user_config_dir());
            fs::write(
                config,
                format!("[Test]\nProgram=/usr/bin/touch\nArg={}\n", marker.display()),
            )
            .unwrap();
            fs::write(home.join("item.txt"), []).unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.PluginsTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(home));
            let page =
                crate::show_browser(&app, directory.clone(), &Default::default()).initial_page();
            let window = app.active_window().unwrap();
            let dialog = |title: &str| {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some(title))
            };
            wait_for(|| page.list.is_mapped() && directory.n_items() == 1);
            directory.selection_model().unselect_all();
            let menu = find(window.upcast_ref(), &|b: &gtk::MenuButton| {
                b.is_mapped() && b.tooltip_text().as_deref() == Some("View")
            })
            .unwrap();
            menu.popup();
            let popup = menu.popover().unwrap();
            wait_for(|| {
                find(popup.upcast_ref(), &|l: &gtk::Label| {
                    l.is_mapped() && l.text() == "Plugins…"
                })
                .is_some()
            });
            menu.popdown();
            let open = || {
                page.list.activate_action("win.plugins", None).unwrap();
                dialog("Plugins").unwrap()
            };
            let empty = open();
            assert!(
                !empty
                    .widget_for_response(gtk::ResponseType::Accept)
                    .unwrap()
                    .is_sensitive()
            );
            empty.response(gtk::ResponseType::Close);
            directory.selection_model().select_item(0, true);
            let selected = open();
            assert!(
                selected
                    .widget_for_response(gtk::ResponseType::Accept)
                    .unwrap()
                    .is_sensitive()
            );
            selected.response(gtk::ResponseType::Accept);
            wait_for(|| dialog("Custom Actions").is_some());
            dialog("Custom Actions")
                .unwrap()
                .response(gtk::ResponseType::Cancel);
            wait_for(|| dialog("Custom Actions").is_none());
            assert!(!marker.exists());
            window.close();
        },
    );
}
