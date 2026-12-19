//! A local-only editor cannot signal when saving is complete. Keep the
//! document until explicit cleanup and never automatically publish changes.
use gtk::{gio, glib, prelude::*};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

fn error(message: &str) -> glib::Error {
    glib::Error::new(gio::IOErrorEnum::Failed, message)
}

fn location(root: &Path, uri: &str) -> Option<PathBuf> {
    // A backend may hide the login it chose for an unqualified address.
    // Never automatically recover a different account's edits in that case.
    let parsed = glib::Uri::parse(uri, glib::UriFlags::HAS_PASSWORD).ok()?;
    if parsed.user().is_none_or(|name| name.is_empty()) || parsed.password().is_some() {
        return None;
    }
    let mut digest = glib::Checksum::new(glib::ChecksumType::Sha256)?;
    digest.update(uri.as_bytes());
    Some(root.join(digest.string()?))
}

#[derive(Clone)]
pub(super) struct Copy {
    path: PathBuf,
    revision: String,
    size: u64,
}

impl Copy {
    pub(super) fn new(file: &gio::File, info: &gio::FileInfo) -> Option<Self> {
        let folder = location(
            &glib::user_data_dir().join("odyssey/working-copies"),
            &file.uri(),
        )?;
        let name = file.basename()?;
        let name = name.to_str()?;
        if !info.has_attribute("standard::size")
            || name.len() > 248
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
        {
            return None;
        }
        Some(Self {
            path: folder.join(format!("edited-{name}")),
            revision: crate::network::revision(info)?,
            size: info.size().try_into().ok()?,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn folder(&self) -> &Path {
        self.path.parent().expect("private copy directory")
    }

    fn verify(&self) -> io::Result<String> {
        let dir = fs::symlink_metadata(self.folder())?;
        let file = fs::symlink_metadata(&self.path)?;
        let marker = self.folder().join(".revision");
        let meta = fs::symlink_metadata(&marker)?;
        // SAFETY: geteuid has no preconditions.
        let owner = unsafe { libc::geteuid() };
        if !dir.is_dir()
            || dir.mode() & 0o077 != 0
            || dir.uid() != owner
            || !file.is_file()
            || file.uid() != owner
            || file.nlink() != 1
            || !meta.is_file()
            || meta.uid() != owner
            || meta.nlink() != 1
            || meta.mode() & 0o077 != 0
            || meta.len() != 64
        {
            return Err(io::Error::other("Unable to verify this private copy."));
        }
        fs::read_to_string(marker)
    }

    fn prepare(&self, source: &gio::File, cancel: &gio::Cancellable) -> io::Result<String> {
        if self.folder().try_exists()? {
            return self.verify();
        }
        let root = self.folder().parent().expect("working copy root");
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(root)?;
        let stage = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root)?;
        let create = |path| {
            File::options()
                .mode(0o600)
                .create_new(true)
                .write(true)
                .open(path)
        };
        let mut output = create(stage.path().join(self.path.file_name().unwrap()))?;
        let recheck = || {
            let info = source
                .query_info(
                    super::ATTRIBUTES,
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    Some(cancel),
                )
                .map_err(io::Error::other)?;
            if info.file_type() != gio::FileType::Regular
                || info.boolean("standard::is-symlink")
                || crate::read_denied(&info)
                || crate::network::revision(&info).as_ref() != Some(&self.revision)
            {
                return Err(io::Error::other("The remote document changed."));
            }
            Ok(())
        };
        recheck()?;
        let stream = source.read(Some(cancel)).map_err(io::Error::other)?;
        let mut buffer = [0; 64 * 1024];
        let mut remaining = self.size;
        loop {
            let count = stream
                .read(&mut buffer, Some(cancel))
                .map_err(io::Error::other)?;
            if count == 0 {
                break;
            }
            remaining = remaining
                .checked_sub(count as u64)
                .ok_or(io::ErrorKind::InvalidData)?;
            output.write_all(&buffer[..count])?;
        }
        stream.close(Some(cancel)).map_err(io::Error::other)?;
        if remaining != 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        recheck()?;
        output.sync_all()?;
        let mut marker = create(stage.path().join(".revision"))?;
        marker.write_all(self.revision.as_bytes())?;
        marker.sync_all()?;
        // A second window may already have opened this file for editing.
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(
            CWD,
            stage.path(),
            CWD,
            self.folder(),
            RenameFlags::NOREPLACE,
        )?;
        let _ = stage.keep();
        Ok(self.revision.clone())
    }

    fn can_upload(&self, baseline: &str, current: Option<&str>) -> bool {
        current == Some(baseline) && self.verify().as_deref().ok() == Some(baseline)
    }

    fn remove(&self, baseline: &str) -> io::Result<()> {
        if self.verify()? != baseline {
            return Err(io::Error::other("The working copy was replaced."));
        }
        // Editors can leave swap files and backups here. Refuse cleanup
        // before unlinking anything, so the document can still be reopened.
        for entry in fs::read_dir(self.folder())? {
            let path = entry?.path();
            if path != self.path && path.file_name() != Some(std::ffi::OsStr::new(".revision")) {
                return Err(io::Error::other(
                    "Close the editor and check for backup files.",
                ));
            }
        }
        // Never recursively remove other files an editor may have created.
        fs::remove_file(&self.path)?;
        fs::remove_file(self.folder().join(".revision"))?;
        fs::remove_dir(self.folder())
    }
}

pub(super) async fn manage(
    parent: &gtk::Window,
    remote: &gio::File,
    app: &gio::AppInfo,
    copy: Copy,
) -> Result<(), glib::Error> {
    let progress = gtk::MessageDialog::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .text("Preparing private working copy…")
        .buttons(gtk::ButtonsType::Cancel)
        .build();
    let cancel = gio::Cancellable::new();
    let request = cancel.clone();
    progress.connect_response(move |dialog, _| {
        request.cancel();
        dialog.destroy();
    });
    progress.present();
    let source = remote.clone();
    let worker = copy.clone();
    let request = cancel.clone();
    let result = gio::spawn_blocking(move || worker.prepare(&source, &request)).await;
    progress.destroy();
    if cancel.is_cancelled() || !parent.is_visible() {
        return Ok(());
    }
    let baseline = result.ok().and_then(Result::ok)
        .ok_or_else(|| error("Could not prepare a private copy. Check your connection, file revision and local storage."))?;
    let local = gio::File::for_path(copy.path());
    let context = gtk::prelude::WidgetExt::display(parent).app_launch_context();
    // Do not add the private document to the desktop's recent file list.
    app.launch_uris_future(&[&local.uri()], Some(&context))
        .await?;
    if !parent.is_visible() {
        return Ok(());
    }
    let changed = baseline != copy.revision;
    let note = if changed {
        "The original changed. Upload is disabled. Keep your local edits or remove the copy."
    } else {
        "Save and close the editor before uploading. Upload creates a new file beside the original. Keep the local copy until the transfer finishes."
    };
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .text("Private working copy")
        .secondary_text(format!(
            "{}\n\n{note}\n\nOpen the original with this application again to recover your edits.",
            copy.path().display()
        ))
        .build();
    dialog.add_button("Keep Local", gtk::ResponseType::Close);
    dialog.add_button("Remove…", gtk::ResponseType::Reject);
    if !changed {
        dialog.add_button("Upload as New File", gtk::ResponseType::Accept);
    }
    dialog.set_default_response(gtk::ResponseType::Close);
    let response = dialog.run_future().await;
    dialog.close();
    if !parent.is_visible() {
        return Ok(());
    }
    match response {
        gtk::ResponseType::Accept if !changed => {
            let current = super::regular_file(remote)
                .await
                .map_err(|_| error("Could not reach the original. Your local edits are safe."))?;
            let current = crate::network::revision(&current);
            if !gio::spawn_blocking(move || copy.can_upload(&baseline, current.as_deref()))
                .await
                .unwrap_or(false)
            {
                return Err(error("The document changed. Your local edits are safe."));
            }
            let folder = remote
                .parent()
                .ok_or_else(|| error("Missing destination folder."))?;
            if parent.is_visible() && !crate::network::submit(parent, vec![local], folder, false) {
                return Err(error(
                    "Could not queue the upload. Your local edits are safe.",
                ));
            }
        }
        gtk::ResponseType::Reject => {
            let confirm = gtk::MessageDialog::builder()
                .transient_for(parent)
                .destroy_with_parent(true)
                .modal(true)
                .text("Permanently remove your local edits?")
                .secondary_text(copy.path().display().to_string())
                .build();
            confirm.add_button("Cancel", gtk::ResponseType::Cancel);
            confirm.add_button("Remove", gtk::ResponseType::Accept);
            confirm.set_default_response(gtk::ResponseType::Cancel);
            let answer = confirm.run_future().await;
            confirm.close();
            if answer == gtk::ResponseType::Accept {
                if crate::network::needs_source(&local) {
                    return Err(error(
                        "Finish or discard the pending upload before removing this copy.",
                    ));
                }
                if !matches!(
                    gio::spawn_blocking(move || copy.remove(&baseline)).await,
                    Ok(Ok(()))
                ) {
                    return Err(error(
                        "Could not finish cleanup. Check the working copy folder.",
                    ));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

// Invoked only in the private, authenticated SFTP fixture.
#[cfg(test)]
pub(crate) fn check_remote_edits(share: &gio::File) {
    let source = share.child("working copy #1.txt");
    let cancel = gio::Cancellable::new();
    let query = || {
        source
            .query_info(
                super::ATTRIBUTES,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(&cancel),
            )
            .unwrap()
    };
    // Go through SFTP for both writes so the fixture's directory cache
    // observes the change even when its local backend is not polling.
    let write = |bytes: &[u8]| {
        let stream = source
            .create(gio::FileCreateFlags::NONE, Some(&cancel))
            .unwrap();
        let (written, error) = stream.write_all(bytes, Some(&cancel)).unwrap();
        assert!(error.is_none());
        assert_eq!(written, bytes.len());
        stream.close(Some(&cancel)).unwrap();
    };
    write(b"original");
    let copy = Copy::new(&source, &query()).unwrap();
    let baseline = copy.prepare(&source, &cancel).unwrap();
    assert_eq!(fs::read(copy.path()).unwrap(), b"original");
    fs::write(copy.path(), b"unsent edits").unwrap();
    assert!(copy.can_upload(&baseline, crate::network::revision(&query()).as_deref()));
    source
        .move_(
            &share.child("previous working document"),
            gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
            Some(&cancel),
            None,
        )
        .unwrap();
    write(b"other client");
    let current = query();
    let reopened = Copy::new(&source, &current).unwrap();
    assert_eq!(reopened.prepare(&source, &cancel).unwrap(), baseline);
    assert!(!reopened.can_upload(&baseline, crate::network::revision(&current).as_deref()));
    assert_eq!(fs::read(reopened.path()).unwrap(), b"unsent edits");
    reopened.remove(&baseline).unwrap();
    assert_eq!(
        source.load_contents(Some(&cancel)).unwrap().0.as_ref(),
        b"other client"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_paths_separate_accounts_and_documents_without_storing_login_names() {
        let locate = |uri| location(Path::new("/copies"), uri);
        let first = locate("sftp://alice@server/home/draft").unwrap();
        assert_ne!(
            Some(&first),
            locate("sftp://bob@server/home/draft").as_ref()
        );
        assert_ne!(
            Some(&first),
            locate("sftp://alice@server/tmp/draft").as_ref()
        );
        assert!(!first.to_string_lossy().contains("alice"));
        assert!(locate("sftp://server/home/draft").is_none());
        assert!(locate("sftp://alice:password@server/home/draft").is_none());
    }

    fn info(file: &gio::File) -> gio::FileInfo {
        file.query_info(
            super::super::ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .unwrap()
    }

    fn document(root: &Path, file: &gio::File) -> Copy {
        let info = info(file);
        Copy {
            path: root.join("copies/account/edited-draft"),
            revision: crate::network::revision(&info).unwrap(),
            size: info.size() as u64,
        }
    }

    #[test]
    fn copy_survives_restart_offline_edits_and_a_concurrent_server_change() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("draft");
        let payload: Vec<_> = (0u8..=255).cycle().take(150_001).collect();
        fs::write(&path, &payload).unwrap();
        let source = gio::File::for_path(&path);
        let copy = document(tmp.path(), &source);
        let cancel = gio::Cancellable::new();
        let baseline = copy.prepare(&source, &cancel).unwrap();
        assert_eq!(fs::read(&copy.path).unwrap(), payload);
        assert_eq!(fs::metadata(&copy.path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(copy.folder()).unwrap().mode() & 0o777, 0o700);
        assert!(copy.can_upload(
            &baseline,
            crate::network::revision(&info(&source)).as_deref()
        ));
        fs::remove_file(&path).unwrap();
        fs::write(&copy.path, b"offline edits").unwrap();
        assert_eq!(copy.prepare(&source, &cancel).unwrap(), baseline);
        fs::write(&path, b"new server revision").unwrap();
        let recovered = document(tmp.path(), &source);
        assert_eq!(recovered.prepare(&source, &cancel).unwrap(), baseline);
        assert!(!recovered.can_upload(
            &baseline,
            crate::network::revision(&info(&source)).as_deref()
        ));
        assert_eq!(fs::read(&recovered.path).unwrap(), b"offline edits");
        let backup = recovered.folder().join("edited-draft~");
        fs::write(&backup, b"backup").unwrap();
        assert!(recovered.remove(&baseline).is_err());
        assert_eq!(recovered.verify().unwrap(), baseline);
        fs::remove_file(backup).unwrap();
        assert!(recovered.remove(&"b".repeat(64)).is_err());
        assert_eq!(fs::read(&recovered.path).unwrap(), b"offline edits");
        recovered.remove(&baseline).unwrap();
        assert!(!recovered.folder().exists());
        assert_eq!(fs::read(path).unwrap(), b"new server revision");
    }

    #[test]
    fn cancellation_and_failed_revalidation_never_publish_partial_working_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("draft");
        fs::write(&path, b"original").unwrap();
        let source = gio::File::for_path(&path);
        let copy = document(tmp.path(), &source);
        let cancel = gio::Cancellable::new();
        cancel.cancel();
        assert!(copy.prepare(&source, &cancel).is_err());
        fs::write(&path, b"changed on server").unwrap();
        assert!(copy.prepare(&source, &gio::Cancellable::new()).is_err());
        assert!(!copy.folder().exists());
    }
}
