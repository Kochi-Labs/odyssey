//! The same staged editor serves pinned local items and verified remote items.
use gtk::{gio, glib, prelude::*};
use std::{cell::Cell, rc::Rc, sync::Arc};

use super::{ApplyError, Saved, message};

pub(super) fn parse_octal(text: &str) -> Option<u32> {
    if text.len() != 3 || !text.bytes().all(|c| matches!(c, b'0'..=b'7')) {
        return None;
    }
    u32::from_str_radix(text, 8).ok()
}

pub(super) fn symbolic(mode: u32) -> String {
    let mut text = String::with_capacity(9);
    for (shift, special, active, inactive) in [
        (6, 0o4000, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        let bits = mode >> shift;
        text.push(if bits & 4 != 0 { 'r' } else { '-' });
        text.push(if bits & 2 != 0 { 'w' } else { '-' });
        text.push(match (mode & special != 0, bits & 1 != 0) {
            (true, true) => active,
            (true, false) => inactive,
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    text
}

fn warning(before: u32, after: u32, directory: bool) -> &'static str {
    if directory && before & 0o100 != 0 && after & 0o100 == 0 {
        "The owner may no longer be able to enter this folder or reach its contents."
    } else if after & !before & 0o002 != 0 {
        "This gives anyone write access. Check that you trust all users."
    } else if !directory && after & 0o6000 != 0 && after & !before & 0o111 != 0 {
        "Special permissions are set. Running this file may grant additional privileges."
    } else {
        ""
    }
}

struct Editor {
    baseline: Cell<u32>,
    directory: bool,
    syncing: Cell<bool>,
    matrix: gtk::Grid,
    checks: Vec<(gtk::CheckButton, u32)>,
    octal: gtk::Entry,
    preview: gtk::Label,
    status: gtk::Label,
    reset: gtk::Button,
}

impl Editor {
    fn requested(&self) -> Option<u32> {
        parse_octal(&self.octal.text()).map(|bits| bits | (self.baseline.get() & 0o7000))
    }

    fn refresh(&self, apply: &gtk::Button) {
        if !self.matrix.is_sensitive() {
            return;
        }
        let before = self.baseline.get();
        let after = self.requested();
        apply.set_sensitive(after.is_some_and(|mode| mode != before));
        self.reset.set_sensitive(after != Some(before));
        let mut preview = format!("Current  {before:03o}  {}", symbolic(before));
        if let Some(after) = after {
            self.octal.remove_css_class("error");
            self.syncing.set(true);
            for (check, bit) in &self.checks {
                check.set_active(after & bit != 0);
            }
            self.syncing.set(false);
            if before != after {
                preview.push_str(&format!("\nPending  {after:03o}  {}", symbolic(after)));
            }
            self.status
                .set_label(warning(before, after, self.directory));
        } else {
            self.octal.add_css_class("error");
            self.status
                .set_label("Enter exactly three octal digits from 0 to 7.");
        }
        self.preview.set_label(&preview);
    }

    fn connect_inputs(self: &Rc<Self>, apply: &gtk::Button) {
        self.octal.connect_changed(glib::clone!(
            #[weak(rename_to=editor)]
            self,
            #[weak]
            apply,
            move |_| editor.refresh(&apply)
        ));
        for (check, _) in &self.checks {
            check.connect_toggled(glib::clone!(
                #[weak(rename_to=editor)]
                self,
                move |_| {
                    if !editor.syncing.get() {
                        let mode: u32 = editor
                            .checks
                            .iter()
                            .filter(|(check, _)| check.is_active())
                            .map(|(_, bit)| bit)
                            .sum();
                        editor.octal.set_text(&format!("{mode:03o}"));
                    }
                }
            ));
        }
        self.reset.connect_clicked(glib::clone!(
            #[weak(rename_to=editor)]
            self,
            move |_| editor
                .octal
                .set_text(&format!("{:03o}", editor.baseline.get() & 0o777))
        ));
    }
}

pub(in crate::inspect) fn editor(
    grid: &gtk::Grid,
    row: i32,
    directory: bool,
    editable: bool,
    mode: u32,
    change: impl Fn(u32, u32) -> Result<Saved, ApplyError> + Send + Sync + 'static,
    saved: impl Fn() + 'static,
) {
    let title = message("Permissions");
    title.add_css_class("heading");
    title.set_margin_top(8);
    grid.attach(&title, 0, row, 2, 1);
    let matrix = gtk::Grid::builder()
        .column_spacing(12)
        .row_spacing(4)
        .sensitive(editable)
        .build();
    grid.attach(&matrix, 0, row + 1, 2, 1);
    let mut checks = Vec::with_capacity(9);
    for (y, class) in ["Owner", "Group", "Others"].into_iter().enumerate() {
        matrix.attach(&message(class), 0, y as i32, 1, 1);
        for (x, label) in ["Read", "Write", "Execute"].into_iter().enumerate() {
            let bit = 0o400 >> (3 * y + x);
            let check = gtk::CheckButton::builder()
                .label(label)
                .tooltip_text(format!("{class} {label}"))
                .active(mode & bit != 0)
                .build();
            matrix.attach(&check, x as i32 + 1, y as i32, 1, 1);
            checks.push((check, bit));
        }
    }
    let preview = message(&format!("Current  {mode:03o}  {}", symbolic(mode)));
    preview.add_css_class("monospace");
    grid.attach(&preview, 0, row + 2, 2, 1);
    let explanation = if directory {
        "Read lists names. Execute allows entering this folder. Write and execute together allow adding or removing items."
    } else {
        "Execute allows running the file as a program. Only enable it for files you trust."
    };
    grid.attach(&message(explanation), 0, row + 3, 2, 1);
    if !editable {
        grid.attach(
            &message("Only the owner or an administrator can change these permissions."),
            0,
            row + 4,
            2,
            1,
        );
        return;
    }
    // Do not truncate pasted input. A leading zero or extra digit must be
    // rejected instead of silently changing which bits will be applied.
    let octal = gtk::Entry::builder()
        .text(format!("{:03o}", mode & 0o777))
        .input_purpose(gtk::InputPurpose::Digits)
        .width_chars(5)
        .max_width_chars(5)
        .build();
    let label = message("Octal");
    label.set_mnemonic_widget(Some(&octal));
    matrix.attach(&label, 0, 3, 1, 1);
    matrix.attach(&octal, 1, 3, 1, 1);
    if mode & 0o7000 != 0 {
        matrix.attach(&message("Special bits are preserved."), 2, 3, 2, 1);
    }
    let status = message("");
    grid.attach(&status, 0, row + 4, 2, 1);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let apply = gtk::Button::with_label("Apply Permissions");
    let reset = gtk::Button::with_label("Reset");
    buttons.append(&reset);
    buttons.append(&apply);
    grid.attach(&buttons, 0, row + 5, 2, 1);
    let editor = Rc::new(Editor {
        baseline: Cell::new(mode),
        directory,
        syncing: Cell::new(false),
        matrix,
        checks,
        octal,
        preview,
        status,
        reset,
    });
    editor.refresh(&apply);
    editor.connect_inputs(&apply);
    let change = Arc::new(change);
    let saved = Rc::new(saved);
    apply.connect_clicked(move |button| {
        let before = editor.baseline.get();
        let Some(after) = editor.requested() else {
            return;
        };
        if before == after || !button.is_sensitive() {
            return;
        }
        button.set_sensitive(false);
        editor.matrix.set_sensitive(false);
        editor.reset.set_sensitive(false);
        editor.status.set_label("Applying permissions…");
        let change = change.clone();
        let saved = saved.clone();
        glib::spawn_future_local(glib::clone!(
            #[weak]
            button,
            #[weak]
            editor,
            async move {
                let result = gio::spawn_blocking(move || change(before, after)).await;
                match result {
                    Ok(Ok(Saved { mode, reversible })) => {
                        editor.matrix.set_sensitive(true);
                        editor.baseline.set(mode);
                        editor.refresh(&button);
                        editor.status.set_label(if reversible {
                            "Permissions saved. Review Undo in Operations."
                        } else {
                            "Permissions saved. Undo is unavailable for this change."
                        });
                        saved();
                    }
                    Ok(Err(ApplyError::Retry(error))) => {
                        editor.matrix.set_sensitive(true);
                        editor.refresh(&button);
                        editor
                            .status
                            .set_label(&format!("Could not save permissions. {error}"));
                    }
                    failure => {
                        // No trustworthy baseline remains, including if the
                        // worker stopped after submitting the write.
                        editor.matrix.set_visible(false);
                        editor.preview.set_label("");
                        editor.status.set_label(match failure {
                            Ok(Err(ApplyError::Stale)) => {
                                "The item or its permissions changed. Reopen Properties."
                            }
                            _ => "Permissions may have changed. Reopen Properties to verify them.",
                        });
                    }
                }
            }
        ));
    });
}
