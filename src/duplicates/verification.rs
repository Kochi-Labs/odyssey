use super::{Comparison, Entry, Stamp, compare};
use gtk::gio;
use std::{fs::Metadata, io, path::PathBuf};

pub(crate) fn verify_pair(
    pair: [(PathBuf, &Metadata); 2],
    buffers: &mut [Vec<u8>; 2],
    cancel: &gio::Cancellable,
) -> io::Result<bool> {
    let [a, b] = pair.map(|(path, meta)| Entry {
        path,
        stamp: Stamp::from(meta),
    });
    if a.stamp.size != b.stamp.size {
        return Ok(false);
    }
    match compare(&a, &b, buffers, cancel)? {
        Comparison::Equal => Ok(true),
        Comparison::Different => Ok(false),
        _ => Err(io::Error::other("A file changed or could not be read.")),
    }
}
