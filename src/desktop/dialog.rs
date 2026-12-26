use super::*;
use std::{cell::Cell, env, rc::Rc};

// The next action is explicit. If a preference changes while the dialog is
// open, a restore click can never turn into an enable click.
type Status = io::Result<(String, Option<bool>)>;

fn folders(change: Option<bool>) -> Status {
    let pref = Preference::Folders;
    let config = glib::user_config_dir();
    if let Some(false) = change {
        pref.change(&config, false)?;
    }
    let installed = gio::AppInfo::all().iter().any(|app| {
        app.id().as_deref() == Some(DESKTOP_ID)
            && app.supported_types().iter().any(|mime| mime == MIME)
    });
    if change == Some(true) && installed {
        pref.change(&config, true)?;
    }
    let selected = pref.selected(pref.current(&config)?.as_deref());
    let managed = selected && pref.backup(&config).is_file();
    let mut default = gio::AppInfo::default_for_type(MIME, false);
    let is_odyssey = |app: &gio::AppInfo| app.id().as_deref() == Some(DESKTOP_ID);
    // GIO invalidates its MIME cache asynchronously after mimeapps.list is
    // replaced. Give it time on this worker, while allowing desktop overrides.
    if change.is_some() {
        for delay in [5, 10, 20, 40, 80, 100] {
            if default.as_ref().is_some_and(is_odyssey) == selected {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(delay));
            default = gio::AppInfo::default_for_type(MIME, false);
        }
    }
    let mut status = format!(
        "Current folder handler: {}.",
        default
            .as_ref()
            .map(|app| app.display_name().to_string())
            .unwrap_or_else(|| "none".into())
    );
    let effective = default.as_ref().is_some_and(is_odyssey);
    if !installed {
        status.push_str(" Install the Odyssey desktop launcher first.");
    } else if selected && !effective {
        status.push_str(" Odyssey is selected in mimeapps.list. Check your desktop’s preferred applications for overrides.");
    } else if effective && !managed {
        status.push_str(" Change this in your desktop’s preferred applications.");
    }
    let action = if managed {
        Some(false)
    } else if installed && !effective && !selected {
        Some(true)
    } else {
        None
    };
    Ok((status, action))
}

fn xfce(change: Option<bool>) -> Status {
    let pref = Preference::Xfce;
    let config = glib::user_config_dir();
    let installed = std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .any(|dir| dir.join("xfce4/helpers/odyssey.desktop").is_file());
    if let Some(enable) = change
        && (!enable || installed)
    {
        pref.change(&config, enable)?;
    }
    let current = pref.current(&config)?;
    let selected = current.as_deref() == Some(pref.value());
    let mut status = format!(
        "Xfce file manager: {}.",
        current.as_deref().unwrap_or("system default")
    );
    if !installed {
        status.push_str(" Install the Odyssey Xfce helper first.");
    }
    let action = if selected {
        pref.backup(&config).is_file().then_some(false)
    } else {
        installed.then_some(true)
    };
    Ok((status, action))
}

fn activation(change: Option<bool>) -> Status {
    let data = glib::user_data_dir();
    if let Some(false) = change {
        disable_service(&data)?;
    }
    if service::managed(&data)? {
        return Ok(("Odyssey is configured for Show in Folder. A running provider keeps control until it exits. Disabling activation takes effect on the next start.".into(), Some(false)));
    }
    let exe = env::current_exe()?;
    let active = service::active()?;
    if active {
        return Ok(("A running file manager handles Show in Folder. Quit it and reopen this dialog to change activation.".into(), None));
    }
    service::service_contents(&exe)?;
    service::check_available(&data)?;
    if change == Some(true) {
        install_service(&data, &exe, service::active()?)?;
        return activation(None);
    }
    Ok(("Let other apps start Odyssey for Show in Folder. This user service takes priority over system FileManager1 services.".into(), Some(true)))
}

fn label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(55)
        .build()
}

// Keep the default button labels (and their accessibility relations) while
// allowing them to reflow at larger font sizes on narrow displays.
fn wrap_caption(button: &impl IsA<gtk::Widget>) {
    if let Some(label) = std::iter::successors(button.first_child(), |w| w.next_sibling())
        .find_map(|child| child.downcast::<gtk::Label>().ok())
    {
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    }
}

fn row(
    area: &gtk::Box,
    enable: &'static str,
    disable: &'static str,
    update: fn(Option<bool>) -> Status,
) {
    let info = label("Checking desktop settings…");
    area.append(&info);
    let button = gtk::Button::with_label(enable);
    wrap_caption(&button);
    button.set_halign(gtk::Align::Start);
    area.append(&button);
    area.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

    let next = Rc::new(Cell::new(None));
    let run = move |button: &gtk::Button| {
        button.set_sensitive(false);
        let button = button.clone();
        let info = info.clone();
        let next = next.clone();
        let action = next.get();
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(move || update(action))
                .await
                .unwrap_or_else(|_| Err(io::Error::other("Could not check settings.")))
            {
                Ok((status, target)) => {
                    info.set_text(&status);
                    next.set(target);
                    button.set_label(if target == Some(false) {
                        disable
                    } else {
                        enable
                    });
                    wrap_caption(&button);
                    button.set_sensitive(target.is_some());
                }
                Err(error) => {
                    info.set_text(&error.to_string());
                    button.set_sensitive(action.is_some());
                }
            }
        });
    };
    run(&button);
    button.connect_clicked(run);
}

pub(crate) fn show(parent: &gtk::Window) {
    let dialog = gtk::Dialog::builder()
        .title("Desktop Integration")
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(460)
        .build();
    // Service details and errors arrive asynchronously. Allow the content
    // to scroll while the dialog's Close action stays visible.
    let area = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&area)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(410)
        .vexpand(true)
        .build();
    dialog.content_area().append(&scroll);
    area.set_margin_start(18);
    area.set_margin_end(18);
    area.set_margin_top(18);
    area.set_margin_bottom(18);
    if Path::new("/.flatpak-info").exists() {
        area.append(&label(FLATPAK_NOTE));
    } else {
        row(
            &area,
            "Use Odyssey for Folders",
            "Restore Previous Default",
            folders,
        );
        if env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .any(|s| s.eq_ignore_ascii_case("xfce"))
        {
            row(
                &area,
                "Use Odyssey in Xfce",
                "Restore Previous Xfce Helper",
                xfce,
            );
        }
        row(&area, "Enable Activation", "Disable Activation", activation);
    }

    let notify = gtk::CheckButton::with_label("Notify me about background file operations");
    wrap_caption(&notify);
    notify.set_active(notifications_enabled());
    area.append(&notify);
    let message = label("Your desktop’s notification settings still apply.");
    area.append(&message);
    notify.connect_toggled(move |button| {
        if !button.is_sensitive() {
            return;
        }
        let path = notification_path();
        let result = if button.is_active() {
            fs::remove_file(&path)
        } else {
            write(&path, None, "v1\n")
        };
        if let Err(error) = result {
            message.set_text(&format!("Could not save notification preference: {error}"));
            button.set_sensitive(false);
            button.set_active(notifications_enabled());
            button.set_sensitive(true);
        } else {
            message.set_text("Your desktop’s notification settings still apply.");
        }
    });
    dialog.add_button("Close", gtk::ResponseType::Close);
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}
