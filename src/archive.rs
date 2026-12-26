//! Archive jobs publish one new file or directory only after the whole job succeeds.
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

mod browse;
mod capabilities;
mod codec;
mod create;
mod edit;
mod extract;
mod rar;
mod request;
mod seven;
pub(super) use browse::{can_browse, install as install_browser};

use create::compress;
use extract::extract;

struct Transfer<'a> {
    creation: Option<create::Settings<'a>>,
    reviewed: Option<request::Version>,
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

    fn read_chunk(&mut self, from: &mut impl Read) -> io::Result<usize> {
        self.checkpoint()?;
        // TAR creation streams through the builder and needs no second buffer.
        if self.buffer.is_empty() {
            self.buffer.resize(128 * 1024, 0);
        }
        from.read(&mut self.buffer)
    }

    fn copy(&mut self, mut from: impl Read, mut to: impl Write, size: u64) -> io::Result<()> {
        let mut done = 0;
        loop {
            let n = self.read_chunk(&mut from)?;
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

// The chooser may point through a symlink. Use the same directory handle
// throughout staging, publication and cleanup even if that link changes.
fn destination(path: &Path) -> io::Result<(File, &OsStr)> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let folder = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
        .open(parent)?;
    Ok((folder, path.file_name().ok_or(io::ErrorKind::InvalidInput)?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Zip,
    Tar,
    TarGz,
    TarXz,
    TarZst,
    Seven,
    Rar,
}

impl Format {
    // Keep suffix handling independent of the locale and preserve raw filename bytes.
    fn suffix(path: &Path) -> io::Result<(Self, &OsStr)> {
        let name = path
            .file_name()
            .ok_or(io::ErrorKind::InvalidInput)?
            .as_bytes();
        for (kind, suffix) in [
            (Self::TarGz, ".tar.gz"),
            (Self::TarGz, ".tgz"),
            (Self::TarXz, ".tar.xz"),
            (Self::TarXz, ".txz"),
            (Self::TarZst, ".tar.zst"),
            (Self::Tar, ".tar"),
            (Self::Zip, ".zip"),
            (Self::Seven, ".7z.001"),
            (Self::Seven, ".7z"),
            (Self::Rar, ".rar"),
        ] {
            let (stem, end) = name.split_at(name.len().saturating_sub(suffix.len()));
            if end.eq_ignore_ascii_case(suffix.as_bytes()) {
                return Ok((kind, OsStr::from_bytes(stem)));
            }
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Choose a ZIP, 7z, RAR, TAR, TAR.GZ, TAR.XZ or TAR.ZST archive.",
        ))
    }

    fn of(path: &Path) -> io::Result<Self> {
        Self::suffix(path).map(|(kind, _)| kind)
    }
}

fn folder_name(path: &Path) -> io::Result<&OsStr> {
    let (_, stem) = Format::suffix(path)?;
    if Path::new(stem).file_name() != Some(stem) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose an archive with a name before the extension.",
        ));
    }
    Ok(stem)
}

fn archive_name(mut path: PathBuf) -> io::Result<PathBuf> {
    if path.extension().is_none() && Format::of(&path).is_err() {
        path.set_extension("zip");
    }
    if !Format::of(&path)?.can_create(&path) {
        return Err(io::Error::other(
            "Read-only format. Choose ZIP, 7z, TAR, TAR.XZ or TAR.GZ.",
        ));
    }
    folder_name(&path)?;
    Ok(path)
}

fn validate(path: &Path) -> io::Result<()> {
    // Accept one trailing slash for an explicit directory.
    let bytes = path.as_os_str().as_bytes();
    let bytes = bytes.strip_suffix(b"/").unwrap_or(bytes);
    if bytes.get(1) == Some(&b':')
        || bytes.contains(&b'\\')
        || bytes.contains(&0)
        || bytes
            .split(|&b| b == b'/')
            .any(|part| matches!(part, b"" | b"." | b".."))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsafe archive entry path",
        ));
    }
    Ok(())
}

use crate::{
    Directory, job_ui,
    jobs::{Jobs, Operation},
};
use gtk::{gio, glib, prelude::*};
use std::{cell::Cell, rc::Rc};

async fn choose(
    window: gtk::ApplicationWindow,
    chooser: Option<gtk::FileChooserNative>,
    jobs: Jobs,
    holding: Rc<Cell<bool>>,
    paths: crate::directory::SelectedPaths,
    extracting: bool,
) {
    let mut level = create::Level::Default;
    let chosen = if let Some(chooser) = chooser {
        let response = chooser.run_future().await;
        let chosen = chooser
            .file()
            .filter(|f| f.is_native())
            .and_then(|f| f.path());
        if !extracting {
            level = match chooser.choice("compression").as_deref() {
                Some("fast") => create::Level::Fast,
                Some("balanced") => create::Level::Balanced,
                _ => create::Level::Default,
            };
        }
        chooser.destroy();
        if response != gtk::ResponseType::Accept {
            return;
        }
        chosen
    } else {
        Some(paths.basenames().0.to_path_buf())
    };
    let result = match chosen {
        Some(output) => request::prepare(&jobs, paths, output, extracting, level).await,
        None => Err(io::Error::other("Choose a local destination")),
    };
    match result {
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
                .text("Could not start archive operation")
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
    actions: &gio::SimpleActionGroup,
    directory: &Directory,
    jobs: &Jobs,
    holding: Rc<Cell<bool>>,
) {
    for (name, extracting) in [
        ("compress", false),
        ("extract", true),
        ("extract-here", true),
    ] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(
            #[weak]
            window,
            #[weak]
            directory,
            #[strong]
            jobs,
            #[strong]
            holding,
            move |_, _| {
                let model = directory.selection_model();
                let Some(paths) = directory.selected_paths(&model.selection()) else {
                    return;
                };
                if paths.len() == 0 {
                    return;
                }
                if name == "extract-here" {
                    glib::spawn_future_local(choose(
                        window,
                        None,
                        jobs.clone(),
                        holding.clone(),
                        paths,
                        true,
                    ));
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
                        "Save as .zip, .7z, .tar, .tar.xz, .tar.gz or .tgz",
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
                if extracting {
                    crate::style::dialog::folders_only(&chooser);
                }
                let _ = chooser.set_current_folder(directory.file().as_ref());
                if !extracting {
                    chooser.set_current_name("Archive.zip");
                    chooser.add_choice(
                        "compression",
                        "Compression (except plain TAR)",
                        &[
                            ("default", "Format default"),
                            ("fast", "Fast"),
                            ("balanced", "Balanced"),
                        ],
                    );
                    chooser.set_choice("compression", "default");
                }
                glib::spawn_future_local(choose(
                    window,
                    Some(chooser),
                    jobs.clone(),
                    holding.clone(),
                    paths,
                    extracting,
                ));
            }
        ));
        actions.add_action(&action);
    }
}

#[cfg(all(test, feature = "content-index"))]
pub(crate) fn benchmark_zip(source: PathBuf, output: &Path, cancel: &AtomicBool) -> io::Result<()> {
    compress(
        std::iter::once(source),
        output,
        &mut Transfer {
            creation: None,
            reviewed: None,
            cancel,
            progress: &mut |_, _| {},
            buffer: Vec::new(),
        },
    )
}

#[cfg(test)]
mod tests;
