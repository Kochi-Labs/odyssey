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

pub(crate) struct NoteMatches {
    rows: HashMap<PathBuf, HashMap<OsString, stars::Item>>,
    overflow: Option<(PathBuf, String, u32)>,
}

impl NoteMatches {
    pub(crate) fn load(
        root: &Path,
        tag: &str,
        minimum: u32,
        cancel: &gio::Cancellable,
    ) -> io::Result<Self> {
        let tag = super::catalog::resolve(tag)?;
        Self::read(&stars_dir(), root, &tag, minimum, cancel)
    }

    pub(super) fn read(
        dir: &Path,
        root: &Path,
        tag: &str,
        minimum: u32,
        cancel: &gio::Cancellable,
    ) -> io::Result<Self> {
        let mut matches = Self {
            rows: HashMap::new(),
            overflow: None,
        };
        let tag = glib::casefold(tag.trim());

        let mut remaining = 16usize << 20;
        stars::visit_records(dir, |item| {
            if cancel.is_cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if matches.overflow.is_some() {
                return Ok(());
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
                // Bound the snapshot even with many short filenames. Once full,
                // check individual candidates during traversal rather than truncating.
                let Some(next) = remaining.checked_sub(
                    256 + item.uri.len() + item.annotation.tags.len() + path.as_os_str().len(),
                ) else {
                    matches.overflow = Some((dir.to_owned(), tag.to_string(), minimum));
                    return Ok(());
                };
                remaining = next;
                matches
                    .rows
                    .entry(folder.to_owned())
                    .or_default()
                    .insert(name.to_owned(), item);
            }
            Ok(())
        })?;
        Ok(matches)
    }

    pub(crate) fn contains(&self, folder: &Path, name: &OsStr) -> bool {
        if let Some(item) = self.rows.get(folder).and_then(|m| m.get(name)) {
            return stars::validate(item).is_ok();
        }
        let Some((dir, tag, minimum)) = &self.overflow else {
            return false;
        };
        let uri = gio::File::for_path(folder.join(name)).uri();
        stars::existing(dir, &uri)
            .ok()
            .flatten()
            .is_some_and(|item| {
                item.is_bound()
                    && u32::from(item.annotation.rating) >= *minimum
                    && (tag.is_empty()
                        || item
                            .annotation
                            .tags
                            .split(", ")
                            .any(|t| glib::casefold(t) == tag.as_str()))
                    && stars::validate(&item).is_ok()
            })
    }
}
