//! Read one bounded snapshot on the search worker. Delay identity checks
//! until traversal has admitted the parent, filename and file type.
use super::{stars, stars_dir};
use gtk::{gio, glib, prelude::*};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};

pub(crate) struct NoteMatches(HashMap<PathBuf, HashMap<OsString, stars::Item>>);

impl NoteMatches {
    pub(crate) fn load(
        root: &Path,
        tag: &str,
        minimum: u32,
        cancel: &gio::Cancellable,
    ) -> io::Result<Self> {
        Self::read(&stars_dir(), root, tag, minimum, cancel)
    }

    pub(super) fn read(
        dir: &Path,
        root: &Path,
        tag: &str,
        minimum: u32,
        cancel: &gio::Cancellable,
    ) -> io::Result<Self> {
        let mut matches = Self(HashMap::new());
        let tag = glib::casefold(tag.trim());
        let mut records = 0;
        let mut remaining = 16usize << 20;
        stars::visit_records(dir, |item| {
            if cancel.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            records += 1;
            if records > 65_536 {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            if !item.is_bound()
                || u32::from(item.annotation.rating) < minimum
                || (!tag.is_empty()
                    && !item
                        .annotation
                        .tags
                        .split(", ")
                        .any(|value| glib::casefold(value) == tag))
            {
                return Ok(());
            }
            let Some(path) =
                crate::file_manager::local_uri(&item.uri).filter(|p| p.starts_with(root))
            else {
                return Ok(());
            };
            if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
                remaining = remaining
                    .checked_sub(
                        item.uri.len() + item.annotation.tags.len() + path.as_os_str().len(),
                    )
                    .ok_or(io::ErrorKind::FileTooLarge)?;
                matches
                    .0
                    .entry(folder.to_owned())
                    .or_default()
                    .insert(name.to_owned(), item);
            }
            Ok(())
        })?;
        Ok(matches)
    }

    pub(crate) fn contains(&self, folder: &Path, name: &OsStr) -> bool {
        self.0
            .get(folder)
            .and_then(|m| m.get(name))
            .is_some_and(|item| stars::validate(item).is_ok())
    }
}
