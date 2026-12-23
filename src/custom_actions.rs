//! Opt-in local tools. Snapshot the selection at menu creation and the command
//! at review time. Never discover executables or configuration in the selection.
mod config;
mod manage;
mod manifest;
use crate::i18n::tr;
pub(crate) use manage::manage;

use std::{
    fmt::Write,
    fs, io,
    os::unix::{fs::MetadataExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    rc::Rc,
};

use gtk::{gio, glib, prelude::*};

use crate::Directory;
use config::Action;

pub(super) fn offer(
    actions: &gio::SimpleActionGroup,
    menu: &gio::Menu,
    list: &gtk::Widget,
    directory: &Directory,
    selected: &gtk::Bitset,
) {
    if !directory.is_local() || selected.size() > 64 {
        return;
    }
    let Some((iter, first)) = gtk::BitsetIter::init_first(selected) else {
        return;
    };
    if !std::iter::once(first).chain(iter).all(|i| {
        directory.may_open(i)
            && (directory.is_regular_file_at(i) || directory.child_folder(i).is_some())
    }) {
        return;
    }
    let Some(paths) = directory.selected_paths(selected) else {
        return;
    };
    let action = gio::SimpleAction::new("custom-actions", None);
    let snapshot = std::cell::RefCell::new(Some(paths));
    action.connect_activate(glib::clone!(
        #[weak]
        list,
        move |_, _| {
            let Some(window) = list.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let Some(paths) = snapshot.take() else { return };
            glib::spawn_future_local(async move {
                if let Err(message) = run(&window, paths).await {
                    alert(&window, "Custom action unavailable", &message);
                }
            });
        }
    ));
    actions.add_action(&action);
    menu.append(Some("Custom Actions…"), Some("files.custom-actions"));
}

fn alert(parent: &gtk::Window, title: &str, message: &str) {
    if !parent.is_visible() {
        return;
    }
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .text(title)
        .secondary_text(message)
        .buttons(gtk::ButtonsType::Close)
        .build();
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

#[derive(PartialEq, Eq)]
struct Target {
    path: PathBuf,
    folder: bool,
    dev: u64,
    ino: u64,
    changed: (i64, i64),
}

impl Target {
    fn read(path: PathBuf) -> io::Result<Self> {
        let meta = fs::symlink_metadata(&path)?;
        if !path.is_absolute() || !(meta.is_file() || meta.is_dir()) {
            return Err(io::Error::other(
                "Select local files or folders without symbolic links.",
            ));
        }
        Ok(Self {
            path,
            folder: meta.is_dir(),
            dev: meta.dev(),
            ino: meta.ino(),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

fn command(action: &Action, targets: &[Target]) -> io::Result<Command> {
    let mut cmd = Command::new(&action.program);
    // Use a neutral working directory. Tools receive absolute filenames even
    // when the name begins with '-' or contains invalid UTF-8.
    cmd.current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args(&action.args);
    for target in targets {
        if Target::read(target.path.clone())? != *target {
            return Err(io::Error::other(
                "A selected item changed. Review the selection again.",
            ));
        }
        cmd.arg(&target.path);
    }
    Ok(cmd)
}

#[derive(Clone, PartialEq, Eq)]
struct Candidate {
    action: Action,
    pack: Option<manifest::Pack>,
    executable: Option<(u64, u64, i64, i64)>,
}

impl Candidate {
    fn new(action: Action, pack: Option<manifest::Pack>) -> Self {
        let executable = fs::metadata(&action.program)
            .ok()
            .filter(|m| m.is_file() && m.mode() & 0o111 != 0)
            .map(|m| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()));
        Self {
            action,
            pack,
            executable,
        }
    }
}

fn catalog(root: &Path, targets: &[Target]) -> Result<Vec<Candidate>, String> {
    let mut items: Vec<_> = config::load(root)?
        .into_iter()
        .map(|a| Candidate::new(a, None))
        .collect();
    let packs = match manifest::commands(root) {
        Ok(p) => p,
        Err(e) if items.is_empty() => return Err(e.to_string()),
        Err(_) => return Ok(items),
    };
    for pack in packs {
        if items.len() == config::MAX_ACTIONS {
            break;
        }
        if pack.enabled && pack.matches(targets) {
            items.push(Candidate::new(pack.action.clone(), Some(pack)));
        }
    }
    Ok(items)
}

fn recheck(root: &Path, reviewed: &Candidate, targets: &[Target]) -> io::Result<Command> {
    if reviewed.executable.is_none() {
        return Err(io::Error::other(
            "Program unavailable. Check its path and execute permissions.",
        ));
    }
    if !catalog(root, targets)
        .map_err(io::Error::other)?
        .contains(reviewed)
    {
        return Err(io::Error::other(
            "The program or action changed. Review it again.",
        ));
    }
    command(&reviewed.action, targets)
}

async fn run(parent: &gtk::Window, paths: crate::directory::SelectedPaths) -> Result<(), String> {
    let root = glib::user_config_dir();
    let config_path = root.join("odyssey/actions.conf");
    let (items, targets) = gio::spawn_blocking(move || {
        let targets = paths
            .map(Target::read)
            .collect::<io::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((catalog(&root, &targets)?, targets))
    })
    .await
    .map_err(|_| "Could not read the action settings.")??;
    if !parent.is_visible() {
        return Ok(());
    }
    if items.is_empty() {
        alert(
            parent,
            "Set up Custom Actions",
            &format!(
                "Create {} with a section for each trusted program. For example\n\n[Open in Editor]\nProgram=/usr/bin/gedit\nArg=--new-window\n\nUse an installed program’s absolute path and one optional Arg= line per literal argument. Odyssey appends the selected paths separately. Reopen Custom Actions to review and run.",
                config_path.display()
            ),
        );
        return Ok(());
    }
    let Some(action) = review(parent, items, &targets, &config_path).await else {
        return Ok(());
    };
    if !parent.is_visible() {
        return Ok(());
    }
    let child =
        gio::spawn_blocking(move || recheck(&glib::user_config_dir(), &action, &targets)?.spawn())
            .await
            .map_err(|_| "Could not launch the program.")?
            .map_err(|e| e.to_string())?;
    watch(parent, child);
    Ok(())
}

fn watch(parent: &gtk::Window, child: Child) {
    // GLib reaps the child. A long-lived editor must not occupy a worker.
    let parent = parent.downgrade();
    glib::child_watch_add_local(glib::Pid(child.id() as libc::pid_t), move |_, status| {
        let status = ExitStatus::from_raw(status);
        if !status.success()
            && let Some(window) = parent.upgrade()
        {
            alert(
                &window,
                "Custom action failed",
                &format!("The program returned {status}."),
            );
        }
    });
}

fn describe(action: &Action, paths: &str) -> String {
    // Debug formatting quotes each value and escapes control characters and
    // undecodable bytes, keeping filenames with newlines unambiguous.
    let mut text = format!("Program\n{:?}\n", action.program);
    if !action.args.is_empty() {
        text.push_str("\nFixed arguments\n");
        for arg in &action.args {
            writeln!(text, "{arg:?}").unwrap();
        }
    }
    text.push_str(paths);
    text
}

fn selector(names: &[String]) -> gtk::DropDown {
    let choices =
        gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
    if names.len() > 1 {
        choices.set_expression(Some(gtk::PropertyExpression::new(
            gtk::StringObject::static_type(),
            gtk::Expression::NONE,
            "string",
        )));
        choices.set_enable_search(true);
    }
    choices
}

async fn review(
    parent: &gtk::Window,
    items: Vec<Candidate>,
    targets: &[Target],
    file: &Path,
) -> Option<Candidate> {
    let dialog = gtk::Dialog::builder()
        .title("Custom Actions")
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(520)
        .default_height(390)
        .build();
    let content = dialog.content_area();
    content.set_spacing(10);
    for edge in ["margin-start", "margin-end", "margin-top", "margin-bottom"] {
        content.set_property(edge, 12);
    }
    let caption = gtk::Label::with_mnemonic("_Action");
    caption.set_xalign(0.);
    let names: Vec<_> = items
        .iter()
        .map(|a| {
            a.pack
                .as_ref()
                .map_or_else(|| a.action.label.clone(), manifest::Pack::label)
        })
        .collect();
    let choices = selector(&names);
    caption.set_mnemonic_widget(Some(&choices));
    content.append(&caption);
    content.append(&choices);
    let hint = gtk::Label::builder()
        .label(tr("Review the command carefully. External programs run with your permissions. Odyssey cannot undo their changes."))
        .wrap(true)
        .xalign(0.)
        .build();
    content.append(&hint);
    let text = gtk::TextView::builder()
        .monospace(true)
        .editable(false)
        .wrap_mode(gtk::WrapMode::Char)
        .build();
    content.append(
        &gtk::ScrolledWindow::builder()
            .vexpand(true)
            .child(&text)
            .build(),
    );
    let source = gtk::Label::builder()
        .label(file.to_string_lossy().as_ref())
        .selectable(true)
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .xalign(0.)
        .build();
    source.add_css_class("dim-label");
    content.append(&source);

    let mut paths = format!("\nSelected paths ({})\n", targets.len());
    for target in targets {
        writeln!(paths, "{:?}", target.path).unwrap();
    }
    let file = file.to_owned();
    let items = Rc::new(items);
    let refresh = glib::clone!(
        #[strong]
        items,
        move |choices: &gtk::DropDown| {
            if let Some(action) = items.get(choices.selected() as usize) {
                let location = action.pack.as_ref().map_or_else(
                    || file.clone(),
                    |p| {
                        file.with_file_name("actions.d")
                            .join(format!("{}.action", p.id))
                    },
                );
                source.set_label(&location.to_string_lossy());
                text.buffer().set_text(&describe(&action.action, &paths));
                text.scroll_to_iter(&mut text.buffer().start_iter(), 0., true, 0., 0.);
            }
        }
    );
    refresh(&choices);
    choices.connect_selected_notify(refresh);
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Run", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let response = dialog.run_future().await;
    let index = choices.selected() as usize;
    dialog.close();
    if response == gtk::ResponseType::Accept {
        items.get(index).cloned()
    } else {
        None
    }
}

#[cfg(test)]
pub(crate) mod tests;
