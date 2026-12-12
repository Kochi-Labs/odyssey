//! ZIP jobs publish one new file or directory only after the whole job succeeds.
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use rustix::fs::{CWD, RenameFlags, renameat_with};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

struct Transfer<'a> {
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(u64, u64),
    buffer: Vec<u8>,
}

impl Transfer<'_> {
    fn checkpoint(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    }

    fn copy(&mut self, mut from: impl Read, mut to: impl Write, size: u64) -> io::Result<()> {
        let mut done = 0;
        loop {
            self.checkpoint()?;
            let n = from.read(&mut self.buffer)?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > size {
                return Err(io::ErrorKind::InvalidData.into());
            }
            to.write_all(&self.buffer[..n])?;
            (self.progress)(done, size);
        }
        if done != size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        to.flush()
    }
}

fn regular(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Choose a regular file"));
    }
    Ok(file)
}

fn validate(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.contains(['\\', '\0'])
        || name.as_bytes().get(1) == Some(&b':')
        || !Path::new(name)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        || name
            .trim_end_matches('/')
            .split('/')
            .any(|p| p == "." || p.is_empty())
    {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid ZIP entry path",
        ))
    } else {
        Ok(())
    }
}

fn compress(
    sources: impl Iterator<Item = PathBuf>,
    output: &Path,
    transfer: &mut Transfer<'_>,
) -> io::Result<()> {
    let parent = output
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .canonicalize()?;
    let mut file = tempfile::NamedTempFile::new_in(&parent)?;
    let mut writer = ZipWriter::new(file.as_file_mut());
    for source in sources {
        transfer.checkpoint()?;
        if parent.starts_with(source.canonicalize()?) {
            return Err(io::Error::other(
                "Choose a destination outside the selected folder",
            ));
        }
        let base = source.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mut pending = vec![source.clone()];
        while let Some(path) = pending.pop() {
            transfer.checkpoint()?;
            let name = path
                .strip_prefix(base)
                .map_err(io::Error::other)?
                .to_str()
                .ok_or_else(|| io::Error::other("ZIP creation requires UTF-8 filenames"))?;
            validate(name)?;
            let metadata = path.symlink_metadata()?;
            if metadata.is_dir() {
                writer.add_directory(name, SimpleFileOptions::default())?;
                for child in fs::read_dir(&path)? {
                    transfer.checkpoint()?;
                    pending.push(child?.path());
                }
            } else if metadata.is_file() {
                let input = regular(&path)?;
                let size = input.metadata()?.len();
                writer.start_file(
                    name,
                    SimpleFileOptions::default().large_file(size >= u32::MAX as u64),
                )?;
                transfer.copy(input, &mut writer, size)?;
            } else {
                return Err(io::Error::other(
                    "Remove links and special files from the selection before compressing.",
                ));
            }
        }
    }
    writer.finish()?.sync_all()?;
    transfer.checkpoint()?;
    file.persist_noclobber(output).map_err(|e| e.error)?;
    Ok(())
}

fn extract(source: &Path, output: &Path, transfer: &mut Transfer<'_>) -> io::Result<()> {
    transfer.checkpoint()?;
    let mut zip = ZipArchive::new(regular(source)?)?;
    let parent = output.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let stage = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    for i in 0..zip.len() {
        transfer.checkpoint()?;
        let mut entry = zip.by_index(i)?;
        let name = entry.name()?;
        validate(&name)?;
        if entry.is_symlink() || entry.enclosed_name().is_none() {
            return Err(io::Error::other(
                "ZIP links and escaping paths are unsupported",
            ));
        }
        let target = stage.path().join(name.as_ref());
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            fs::create_dir_all(target.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            let file = File::create_new(target)?;
            let size = entry.size();
            transfer.copy(&mut entry, file, size)?;
        }
    }
    transfer.checkpoint()?;
    renameat_with(CWD, stage.path(), CWD, output, RenameFlags::NOREPLACE)?;
    let _ = stage.keep();
    Ok(())
}

use crate::{
    Directory, job_ui,
    jobs::{Jobs, Operation},
};
use gtk::{gio, glib, prelude::*};
use std::{cell::Cell, rc::Rc};

fn submit(
    jobs: &Jobs,
    mut paths: crate::directory::SelectedPaths,
    mut output: PathBuf,
    extracting: bool,
) -> io::Result<()> {
    let source = if extracting {
        let source = paths.next().ok_or(io::ErrorKind::InvalidInput)?;
        let stem = source.file_stem().ok_or(io::ErrorKind::InvalidInput)?;
        output.push(stem);
        if output.file_name() != Some(stem) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Some(source)
    } else {
        None
    };
    let operation = if extracting {
        Operation::Extract(output.clone().into())
    } else {
        Operation::Compress(output.clone().into())
    };
    jobs.enqueue_operation(operation, [output], move |output, cancel, progress| {
        if output.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Destination already exists. Choose another name or folder.",
            ));
        }
        let mut transfer = Transfer {
            cancel,
            progress,
            buffer: vec![0; 128 * 1024],
        };
        if let Some(source) = &source {
            extract(source, output, &mut transfer)
        } else {
            compress(&mut paths, output, &mut transfer)
        }
    })?;
    Ok(())
}

async fn choose(
    window: gtk::ApplicationWindow,
    chooser: gtk::FileChooserNative,
    jobs: Jobs,
    holding: Rc<Cell<bool>>,
    paths: crate::directory::SelectedPaths,
    extracting: bool,
) {
    let response = chooser.run_future().await;
    let chosen = chooser.file().and_then(|f| f.path());
    chooser.destroy();
    if response != gtk::ResponseType::Accept {
        return;
    }
    match chosen
        .ok_or_else(|| io::Error::other("Choose a local destination"))
        .and_then(|output| submit(&jobs, paths, output, extracting))
    {
        Ok(()) => {
            if let Some(app) = window.application() {
                job_ui::track(&app, &jobs, &holding);
            }
            let _ = gtk::prelude::WidgetExt::activate_action(&window, "win.operations", None);
        }
        Err(error) => {
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&window)
                .modal(true)
                .text("Could not start ZIP operation")
                .secondary_text(error.to_string())
                .buttons(gtk::ButtonsType::Close)
                .build();
            dialog.connect_response(|d, _| d.close());
            dialog.present();
        }
    }
}

pub(super) fn install(
    window: &gtk::ApplicationWindow,
    list: &gtk::ListView,
    directory: &Directory,
    jobs: &Jobs,
    holding: Rc<Cell<bool>>,
) {
    let actions = gio::SimpleActionGroup::new();
    for (name, extracting) in [("compress", false), ("extract", true)] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(
            #[weak]
            window,
            #[weak]
            list,
            #[weak]
            directory,
            #[strong]
            jobs,
            #[strong]
            holding,
            move |_, _| {
                let Some(model) = list.model() else { return };
                let Some(paths) = directory.selected_paths(&model.selection()) else {
                    return;
                };
                if paths.len() == 0 || (extracting && paths.len() != 1) {
                    return;
                }
                let (title, mode, verb) = if extracting {
                    (
                        "Extract into a new folder here",
                        gtk::FileChooserAction::SelectFolder,
                        "Extract",
                    )
                } else {
                    (
                        "Compress selection to a new ZIP file",
                        gtk::FileChooserAction::Save,
                        "Compress",
                    )
                };
                let chooser = gtk::FileChooserNative::new(
                    Some(title),
                    Some(&window),
                    mode,
                    Some(verb),
                    Some("Cancel"),
                );
                chooser.set_modal(true);
                let _ = chooser.set_current_folder(directory.file().as_ref());
                if !extracting {
                    chooser.set_current_name("Archive.zip");
                }
                glib::spawn_future_local(choose(
                    window,
                    chooser,
                    jobs.clone(),
                    holding.clone(),
                    paths,
                    extracting,
                ));
            }
        ));
        actions.add_action(&action);
    }
    list.insert_action_group("archive", Some(&actions));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_round_trip_collision_and_cancel_are_atomic() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let folder = root.join("Bücher");
        fs::create_dir_all(folder.join("空")).unwrap();
        fs::write(folder.join("π.md"), [42; 4096]).unwrap();
        let output = root.join("books.zip");
        let destination = root.join("unpacked");
        let cancel = AtomicBool::new(false);
        let mut progress = |_, _| {};
        let mut t = Transfer {
            cancel: &cancel,
            progress: &mut progress,
            buffer: vec![0; 64],
        };
        let create = |t: &mut Transfer<'_>| compress(std::iter::once(folder.clone()), &output, t);
        create(&mut t).unwrap();
        assert_eq!(
            create(&mut t).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        extract(&output, &destination, &mut t).unwrap();
        assert!(destination.join("Bücher/空").is_dir());
        assert_eq!(
            fs::read(destination.join("Bücher/π.md")).unwrap(),
            [42; 4096]
        );
        fs::write(destination.join("Bücher/π.md"), "keep").unwrap();
        assert!(extract(&output, &destination, &mut t).is_err());
        assert_eq!(fs::read(destination.join("Bücher/π.md")).unwrap(), b"keep");
        let mut stop = |_, _| cancel.store(true, Ordering::Relaxed);
        t.progress = &mut stop;
        let target = root.join("cancelled");
        assert_eq!(
            extract(&output, &target, &mut t).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(!target.exists());
        assert_eq!(fs::read_dir(root).unwrap().count(), 3);
    }

    #[test]
    fn corrupt_zip_traversal_and_links_leave_no_output() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("input.zip");
        let output = root.path().join("out");
        let mut t = Transfer {
            cancel: &AtomicBool::new(false),
            progress: &mut |_, _| {},
            buffer: vec![0; 128],
        };
        fs::write(&source, b"bad zip").unwrap();
        assert!(extract(&source, &output, &mut t).is_err());
        for bad in [
            "/absolute",
            "../escape",
            "sub/../x",
            "C:/bad",
            r"..\bad",
            "link",
        ] {
            let mut writer = ZipWriter::new(File::create(&source).unwrap());
            writer
                .start_file("ok", SimpleFileOptions::default())
                .unwrap();
            if bad == "link" {
                writer
                    .add_symlink("link", "../escape", SimpleFileOptions::default())
                    .unwrap();
            } else {
                writer
                    .start_file(bad, SimpleFileOptions::default())
                    .unwrap();
            }
            writer.finish().unwrap();
            assert!(extract(&source, &output, &mut t).is_err(), "{bad}");
            assert!(!output.exists());
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }
    }
}
