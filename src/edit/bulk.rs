//! Preview exact local basenames before queuing any rename.
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fmt::Write,
    fs, io,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use crate::{Directory, directory::SelectedPaths, job_ui, jobs::Jobs, undo::RenameSource};
use gtk::{gio, glib, prelude::*};

enum Pattern {
    Replace { find: String, replace: String },
    Number { prefix: String, start: usize },
}

impl Pattern {
    fn name(&self, source: &RenameSource, index: usize) -> OsString {
        let original = source.path.file_name().unwrap();
        match self {
            Self::Number { prefix, start } => {
                let mut name = OsString::from(format!("{prefix}{}", start + index));
                if !source.directory
                    && let Some(ext) = source.path.extension()
                {
                    name.push(".");
                    name.push(ext);
                }
                name
            }
            Self::Replace { find, replace } => {
                if find.is_empty() {
                    return original.to_owned();
                }
                // Match UTF-8 literals, retaining all other bytes, even in names
                // that cannot be displayed as UTF-8.
                let mut rest = original.as_bytes();
                let mut out = Vec::new();
                while let Some(start) = rest.windows(find.len()).position(|s| s == find.as_bytes())
                {
                    out.extend_from_slice(&rest[..start]);
                    out.extend_from_slice(replace.as_bytes());
                    if out.len() > 255 {
                        return OsString::from_vec(out);
                    }
                    rest = &rest[start + find.len()..];
                }
                out.extend_from_slice(rest);
                OsString::from_vec(out)
            }
        }
    }
}

#[derive(Default)]
struct Preview {
    text: String,
    items: Vec<(RenameSource, PathBuf)>,
    invalid: usize,
}

// All entries come from one folder. Probe an existing name without creating
// any files. If the lookup is ambiguous, keep case-only pairs out of the job.
fn distinguishes_case(sources: &[RenameSource]) -> bool {
    use std::os::unix::fs::MetadataExt;

    for source in sources {
        let mut spelling = source.path.file_name().unwrap().as_bytes().to_vec();
        let Some(letter) = spelling.iter_mut().find(|b| b.is_ascii_alphabetic()) else {
            continue;
        };
        *letter ^= 0x20;
        let other = source.path.with_file_name(OsString::from_vec(spelling));
        return match fs::symlink_metadata(other) {
            Err(e) => e.kind() == io::ErrorKind::NotFound,
            Ok(b) => fs::symlink_metadata(&source.path)
                .is_ok_and(|a| (a.dev(), a.ino()) != (b.dev(), b.ino())),
        };
    }
    false
}

impl Preview {
    fn build(sources: &[RenameSource], pattern: &Pattern) -> Self {
        // Plan the whole set before allowing any edits. A target that
        // belongs to another selected row would depend on execution order.
        let exact = distinguishes_case(sources);
        let key = |name: &OsStr| {
            if exact {
                name.to_owned()
            } else if let Some(text) = name.to_str().filter(|s| !s.contains('\0')) {
                OsString::from(glib::casefold(text).as_str())
            } else {
                name.to_ascii_lowercase()
            }
        };
        let mut result = Self::default();
        let mut originals = HashSet::new();
        let mut counts = HashMap::new();
        let mut names = Vec::with_capacity(sources.len());
        for (index, source) in sources.iter().enumerate() {
            originals.insert(source.path.file_name().unwrap());
            let name = pattern.name(source, index);
            *counts.entry(key(&name)).or_insert(0usize) += 1;
            names.push(name);
        }
        for (source, name) in sources.iter().zip(names) {
            let old = source.path.file_name().unwrap();
            write!(result.text, "{old:?}  →  {name:?}").unwrap();
            let check = source.check().and_then(|_| {
                if old == name {
                    result.text.push_str("  —  unchanged");
                } else if matches!(name.as_bytes(), b"" | b"." | b"..")
                    || name.as_bytes().iter().any(|&b| b == b'/' || b == 0)
                {
                    return Err(io::Error::other(
                        "Enter a name without a slash, other than . or ..",
                    ));
                } else if name.len() > 255 {
                    return Err(io::Error::other("Name exceeds 255 bytes"));
                } else if originals.contains(name.as_os_str()) {
                    return Err(io::Error::other(
                        "Another selected item uses this name. Use separate batches for swaps or chains.",
                    ));
                } else if counts[&key(&name)] > 1 {
                    return Err(io::Error::other(if exact {
                        "Duplicate target name"
                    } else {
                        "Duplicate target name. Choose names that differ by more than case."
                    }));
                } else {
                    let target = source.path.with_file_name(&name);
                    match fs::symlink_metadata(&target) {
                        Ok(_) => return Err(io::Error::other("Name already exists")),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                    result.items.push((source.clone(), target));
                }
                Ok(())
            });
            if let Err(error) = check {
                write!(result.text, "  —  {error}").unwrap();
                result.invalid += 1;
            }
            result.text.push('\n');
        }
        result
    }
}

fn entry(row: &gtk::Box, title: &str) -> gtk::Entry {
    let field = gtk::Entry::builder()
        .placeholder_text(title)
        .hexpand(true)
        .max_length(255)
        .build();
    let label = gtk::Label::new(Some(title));
    label.set_mnemonic_widget(Some(&field));
    row.append(&label);
    row.append(&field);
    field
}

pub(super) async fn show(
    window: gtk::ApplicationWindow,
    directory: Directory,
    paths: SelectedPaths,
    jobs: Jobs,
) {
    let dialog = gtk::Dialog::builder()
        .title("Bulk Rename")
        .transient_for(&window)
        .modal(true)
        .destroy_with_parent(true)
        .default_width(580)
        .default_height(400)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    let preview = dialog.add_button("Preview", gtk::ResponseType::Apply);
    let apply = dialog.add_button("Rename", gtk::ResponseType::Accept);
    let content = dialog.content_area();
    content.set_spacing(12);
    for margin in ["margin-top", "margin-start", "margin-end", "margin-bottom"] {
        content.set_property(margin, 16);
    }
    let fields = gtk::Box::new(gtk::Orientation::Vertical, 10);
    let mode = gtk::DropDown::from_strings(&["Find and replace", "Number in list order"]);
    fields.append(&mode);
    let replacements = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let find = entry(&replacements, "Find");
    let replace = entry(&replacements, "Replace with");
    fields.append(&replacements);
    let numbering = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let prefix = entry(&numbering, "Prefix");
    let start = gtk::SpinButton::with_range(0., 999999999., 1.);
    start.set_value(1.);
    let label = gtk::Label::new(Some("Start at"));
    label.set_mnemonic_widget(Some(&start));
    numbering.append(&label);
    numbering.append(&start);
    numbering.hide();
    fields.append(&numbering);
    content.append(&fields);

    let view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .left_margin(10)
        .right_margin(10)
        .top_margin(8)
        .bottom_margin(8)
        .wrap_mode(gtk::WrapMode::WordChar)
        .build();
    content.append(
        &gtk::ScrolledWindow::builder()
            .child(&view)
            .has_frame(true)
            .vexpand(true)
            .build(),
    );
    let summary = gtk::Label::builder()
        .xalign(0.)
        .wrap(true)
        .accessible_role(gtk::AccessibleRole::Status)
        .build();
    content.append(&summary);
    let reset = glib::clone!(
        #[weak]
        apply,
        #[weak]
        summary,
        #[weak]
        view,
        move || {
            apply.set_sensitive(false);
            view.buffer().set_text("");
            summary.set_label("Preview the new names before renaming.");
        }
    );
    mode.connect_selected_notify(glib::clone!(
        #[strong]
        reset,
        move |m| {
            numbering.set_visible(m.selected() == 1);
            replacements.set_visible(m.selected() == 0);
            reset();
        }
    ));
    start.connect_changed(glib::clone!(
        #[strong]
        reset,
        move |_| reset()
    ));
    for field in [&find, &replace, &prefix] {
        let reset = reset.clone();
        field.connect_changed(move |_| reset());
    }
    reset();
    preview.set_sensitive(false);
    summary.set_label("Checking selected items…");
    // Cancel stays responsive even during the asynchronous preflight.
    dialog.connect_response(|d, response| {
        if !matches!(
            response,
            gtk::ResponseType::Apply | gtk::ResponseType::Accept
        ) {
            d.hide();
        }
    });
    dialog.present();
    let sources =
        gio::spawn_blocking(move || RenameSource::selection(paths.map(RenameSource::read)))
            .await
            .expect("bulk selection worker panicked");
    let sources = match sources {
        Ok(sources) => Arc::new(sources),
        Err(error) => {
            summary.set_label(&format!("Cannot rename this selection. {error}"));
            if dialog.is_visible() {
                dialog.run_future().await;
            }
            dialog.close();
            return;
        }
    };
    reset();
    preview.set_sensitive(true);
    while dialog.is_visible() {
        let response = dialog.run_future().await;
        let commit = match response {
            gtk::ResponseType::Accept if apply.is_sensitive() => true,
            gtk::ResponseType::Apply => false,
            _ => break,
        };
        let rule = if mode.selected() == 1 {
            start.update();
            Pattern::Number {
                prefix: prefix.text().into(),
                start: start.value_as_int() as usize,
            }
        } else {
            Pattern::Replace {
                find: find.text().into(),
                replace: replace.text().into(),
            }
        };
        fields.set_sensitive(false);
        preview.set_sensitive(false);
        apply.set_sensitive(false);
        summary.set_label("Checking names…");
        // Recheck the same frozen selection on confirmation. A rename,
        // replacement or new occupant invalidates the entire preview.
        let selected = sources.clone();
        let result = gio::spawn_blocking(move || Preview::build(&selected, &rule))
            .await
            .expect("bulk preview worker panicked");
        if !dialog.is_visible() {
            break;
        }
        fields.set_sensitive(true);
        preview.set_sensitive(true);
        view.buffer().set_text(&result.text);
        if result.invalid > 0 {
            summary.set_label(&format!(
                "Selection changed or names conflict in {} of {} rows. No items renamed.",
                result.invalid,
                sources.len()
            ));
        } else if result.items.is_empty() {
            summary.set_label("No names would change.");
        } else if !commit {
            summary.set_label(&format!(
                "{} of {} names will change.",
                result.items.len(),
                sources.len()
            ));
            apply.set_sensitive(true);
        } else {
            match jobs.enqueue_renames(result.items.into_iter()) {
                Err(error) => summary.set_label(&format!("Could not start Bulk Rename. {error}")),
                Ok(_) => {
                    dialog.close();
                    if let Some(app) = window.application() {
                        job_ui::track(&app, &jobs, &Rc::new(Cell::new(false)));
                    }
                    let _ = WidgetExt::activate_action(&window, "win.operations", None);
                    let folder = directory.file();
                    let directory = directory.downgrade();
                    glib::spawn_future_local(async move {
                        let mut updates = jobs.subscribe();
                        while !jobs.is_idle() && updates.next().await.is_some() {}
                        if let Some(dir) = directory.upgrade()
                            && dir.file() == folder
                        {
                            dir.refresh_if_unmonitored();
                        }
                    });
                    return;
                }
            }
        }
    }
    dialog.close();
}

#[cfg(test)]
mod tests;
