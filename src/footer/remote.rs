//! Selection changes consume the existing listing only. A user-requested
//! walk runs on one worker, with a bounded stack and no file-content reads.
use super::Sizes;
use crate::{Directory, i18n::plural};
use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::{gio, prelude::*};
use std::path::{Path, PathBuf};

const MAX_FOLDERS: usize = 512;
const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 32;
const ATTRIBUTES: &str = "standard::name,standard::type,standard::size,standard::is-symlink,access::can-read,unix::is-mountpoint,id::filesystem";

fn component(name: &Path) -> bool {
    name.file_name()
        .is_some_and(|base| base == name.as_os_str())
}

fn include(total: &mut Sizes, size: Option<u64>) {
    if let Some(size) = size {
        total.bytes += u128::from(size);
        total.files += 1;
    } else {
        total.unavailable = true;
    }
}

pub(super) async fn measure(
    dir: &Directory,
    folder: gio::File,
    recursive: bool,
    cancel: gio::Cancellable,
    label: &gtk::Label,
) -> Option<Sizes> {
    let selected = dir.selection_model().selection();
    let mut total = Sizes::default();
    let mut roots = Vec::new();
    dir.visit_selected(&selected, |name, kind, size| match kind {
        gio::FileType::Regular => include(&mut total, size),
        gio::FileType::Directory => {
            total.folders = true;
            if recursive && roots.len() < MAX_FOLDERS && component(name) {
                roots.push(name.to_owned());
            } else {
                total.skipped = true;
            }
        }
        _ => total.skipped = true,
    });
    if roots.is_empty() {
        return Some(total);
    }
    let (mut progress, mut events) = mpsc::channel(1);
    let worker = gio::spawn_blocking(move || {
        walk(&folder, roots, total, &cancel, |count| {
            let _ = progress.try_send(count);
        })
    });
    while let Some(count) = events.next().await {
        let progress = plural("Counting… {count} item", "Counting… {count} items", count);
        label.set_label(&progress.replace("{count}", &count.to_string()));
    }
    worker.await.ok().flatten()
}

fn walk(
    folder: &gio::File,
    roots: Vec<PathBuf>,
    mut total: Sizes,
    cancel: &gio::Cancellable,
    mut progress: impl FnMut(usize),
) -> Option<Sizes> {
    let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    let query = |file: &gio::File| file.query_info(ATTRIBUTES, flags, Some(cancel));
    let Ok(root) = query(folder) else {
        total.unavailable = true;
        return (!cancel.is_cancelled()).then_some(total);
    };
    let filesystem = root.attribute_string("id::filesystem");
    let safe = |info: &gio::FileInfo| {
        !info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
            && !info.boolean("unix::is-mountpoint")
            && info.attribute_string("id::filesystem") == filesystem
    };
    let mut count: usize = 0;
    let mut folders = 0;
    let mut stack = Vec::new();
    for name in roots {
        if cancel.is_cancelled() {
            return None;
        }
        let child = folder.child(name);
        if !query(&child).is_ok_and(|info| {
            safe(&info)
                && info.file_type() == gio::FileType::Directory
                && !crate::read_denied(&info)
        }) {
            total.unavailable = true;
            continue;
        }
        let mut next = Some(child);
        loop {
            if cancel.is_cancelled() {
                return None;
            }
            if let Some(dir) = next.take() {
                if folders == MAX_FOLDERS {
                    total.unavailable = true;
                    return Some(total);
                }
                folders += 1;
                match dir.enumerate_children(ATTRIBUTES, flags, Some(cancel)) {
                    Ok(entries) => stack.push((dir, entries)),
                    Err(_) => total.unavailable = true,
                }
            }
            let Some((dir, entries)) = stack.last() else {
                break;
            };
            let info = match entries.next_file(Some(cancel)) {
                Ok(Some(info)) => info,
                end => {
                    total.unavailable |= end.is_err();
                    stack.pop();
                    continue;
                }
            };
            count += 1;
            if count > MAX_ENTRIES {
                total.unavailable = true;
                return Some(total);
            }
            if count == 1 || count.is_multiple_of(256) {
                progress(count);
            }
            if !safe(&info) {
                total.skipped = true;
                continue;
            }
            match info.file_type() {
                gio::FileType::Regular => include(
                    &mut total,
                    info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SIZE)
                        .then(|| info.size())
                        .and_then(|n| n.try_into().ok()),
                ),
                gio::FileType::Directory
                    if stack.len() < MAX_DEPTH
                        && !crate::read_denied(&info)
                        && component(&info.name()) =>
                {
                    next = Some(dir.child(info.name()));
                }
                gio::FileType::Directory => total.unavailable = true,
                _ => total.skipped = true,
            }
        }
    }
    (!cancel.is_cancelled()).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn gio_folder_totals_include_hidden_files_skip_links_and_stop_on_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = gio::File::for_path(tmp.path());
        fs::create_dir_all(tmp.path().join("root/sub")).unwrap();
        fs::write(tmp.path().join("root/sub/.file"), b"sample").unwrap();
        fs::write(tmp.path().join("root/zero"), b"").unwrap();
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("root/loop")).unwrap();
        let cancel = gio::Cancellable::new();
        let measure = |stop| {
            walk(
                &folder,
                vec!["root".into()],
                Sizes::default(),
                &cancel,
                |_| {
                    if stop {
                        cancel.cancel();
                    }
                },
            )
        };
        let totals = measure(false).unwrap();
        assert_eq!((totals.files, totals.bytes), (2, 6));
        assert!(totals.skipped);
        assert!(measure(true).is_none());
    }

    #[test]
    fn partial_totals_keep_known_zero_and_distinguish_absent_sizes() {
        let mut total = Sizes::default();
        include(&mut total, None);
        assert_eq!(total.summary(false), "Size unknown");
        include(&mut total, Some(0));
        assert!(total.summary(false).contains("partial"));
        for bad in [".", "..", "/server", "path/child", "path/", ""] {
            assert!(!component(Path::new(bad)));
        }
    }
}
