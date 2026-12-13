// One atomic record per URI lets independent windows star different documents
// without a read/modify/write race on a shared list.
use gtk::glib;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::Path,
};

fn key(uri: &str) -> String {
    glib::compute_checksum_for_string(glib::ChecksumType::Sha256, uri)
        .unwrap()
        .into()
}

pub(super) fn add(dir: &Path, uri: &str) -> io::Result<()> {
    if !super::can_save(uri) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "This private file location cannot be saved.",
        ));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(uri.as_bytes())?;
    match tmp.persist_noclobber(dir.join(key(uri))) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.error),
    }
}

pub(super) fn remove(dir: &Path, uri: &str) -> io::Result<()> {
    match fs::remove_file(dir.join(key(uri))) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) fn list(dir: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut uris = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name.len() != 64 || !entry.file_type()?.is_file() {
            continue;
        }
        let uri = match fs::read_to_string(entry.path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        if key(&uri).as_str() == name && glib::Uri::parse_scheme(&uri).is_some() {
            uris.push(uri);
        }
    }
    uris.sort_unstable();
    Ok(uris)
}
