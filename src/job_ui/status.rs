//! Translate entire count phrases so translators can place the verb and numbers
//! in the natural order. Only format presentation text, never filesystem paths.
use super::{JobSnapshot, Operation, Phase};
use crate::i18n::{mark, plural, tr};
use gtk::glib;
use std::fmt::{Display, Write};

pub(super) fn title(operation: &Operation) -> String {
    let (message, path) = match operation {
        Operation::CopyTo(path) => (mark("Copy to {path}"), path),
        Operation::MoveTo(path) => (mark("Move to {path}"), path),
        Operation::Compress(path) => (mark("Compress to {path}"), path),
        Operation::Extract(path) => (mark("Extract to {path}"), path),
        Operation::SaveArchive(path) => (mark("Save {path}"), path),
        Operation::TestArchive(path) => (mark("Test {path}"), path),
        Operation::ConvertTo(path) => (mark("Convert image to {path}"), path),
        Operation::Duplicate => return tr("Duplicate").into(),
        Operation::CreateLinks => return tr("Create symbolic links").into(),
        Operation::Trash => return tr("Move to Trash").into(),
        Operation::Restore => return tr("Restore from Trash").into(),
        Operation::DiscardTrash => return tr("Delete from Trash").into(),
        Operation::Rename => return tr("Bulk Rename").into(),
        Operation::Undo => return tr("Undo").into(),
        Operation::Redo => return tr("Redo").into(),
    };
    tr(message).replace("{path}", &glib::filename_display_name(path))
}

// Write numeric values and localized sizes directly to one buffer. Avoid a
// new String per replacement on every byte progress notification.
fn append(out: &mut String, mut template: &str, args: &[(&str, &dyn Display)]) {
    while let Some((before, tail)) = template.split_once('{') {
        let Some((key, rest)) = tail.split_once('}') else {
            break;
        };
        out.push_str(before);
        if let Some((_, value)) = args.iter().find(|(name, _)| *name == key) {
            let _ = write!(out, "{value}");
        } else {
            let _ = write!(out, "{{{key}}}");
        }
        template = rest;
    }
    out.push_str(template);
}

pub(super) fn progress(job: &JobSnapshot) -> String {
    let state = match job.phase {
        Phase::Queued => tr("Queued"),
        Phase::Running => tr("Running"),
        Phase::Cancelling => tr("Cancelling"),
        Phase::Finished if job.cancelled => tr("Cancelled"),
        Phase::Finished => tr("Finished"),
    };
    let count = match job.operation {
        Operation::CopyTo(_) => mark("{completed} of {total} copied"),
        Operation::MoveTo(_) => mark("{completed} of {total} moved"),
        Operation::Duplicate => mark("{completed} of {total} duplicated"),
        Operation::CreateLinks => mark("{completed} of {total} linked"),
        Operation::Compress(_) => mark("{completed} of {total} compressed"),
        Operation::Extract(_) => mark("{completed} of {total} extracted"),
        Operation::SaveArchive(_) => mark("{completed} of {total} saved"),
        Operation::TestArchive(_) => mark("{completed} of {total} tested"),
        Operation::ConvertTo(_) => mark("{completed} of {total} converted"),
        Operation::Trash => mark("{completed} of {total} trashed"),
        Operation::Restore => mark("{completed} of {total} restored"),
        Operation::DiscardTrash => mark("{completed} of {total} deleted"),
        Operation::Rename => mark("{completed} of {total} renamed"),
        Operation::Undo => mark("{completed} of {total} undone"),
        Operation::Redo => mark("{completed} of {total} redone"),
    };
    let mut message = String::with_capacity(96);
    message.push_str(&state);
    message.push_str(" · ");
    append(
        &mut message,
        &tr(count),
        &[("completed", &job.completed), ("total", &job.total)],
    );
    if job.failed > 0 {
        message.push_str(" · ");
        append(
            &mut message,
            &tr("{count} failed"),
            &[("count", &job.failed)],
        );
    }
    if job.skipped > 0 {
        message.push('\n');
        append(
            &mut message,
            &tr("{count} skipped during conflict review"),
            &[("count", &job.skipped)],
        );
    }
    if job.undo_omitted > 0 {
        message.push('\n');
        append(
            &mut message,
            &tr("Excluded from Undo: {count}"),
            &[("count", &job.undo_omitted)],
        );
    }
    if job.recovery_unavailable {
        message.push('\n');
        message.push_str(&tr("Interruption record unavailable"));
    }
    if job.cancelled && matches!(job.operation, Operation::CopyTo(_)) {
        let skipped = job.total.saturating_sub(
            job.completed + job.failed + job.skipped + usize::from(job.interrupted_copy),
        );
        if skipped > 0 {
            message.push('\n');
            append(
                &mut message,
                &tr("{count} skipped · select again to copy"),
                &[("count", &skipped)],
            );
        }
    }
    if let Some(summary) = job.archive_progress {
        message.push('\n');
        let counts = plural(
            "{count} entry · {size} processed",
            "{count} entries · {size} processed",
            summary.members as usize,
        );
        append(
            &mut message,
            &counts,
            &[
                ("count", &summary.members),
                ("size", &glib::format_size(summary.bytes)),
            ],
        );
    } else if let Some((copied, size)) = job.current_bytes {
        message.push('\n');
        append(
            &mut message,
            &tr("Current file: {copied} of {size}"),
            &[
                ("copied", &glib::format_size(copied)),
                ("size", &glib::format_size(size)),
            ],
        );
    }
    message
}
