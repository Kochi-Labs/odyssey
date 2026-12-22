//! Explicit opt-in because interruption records contain local paths and add
//! writes to the job. Check once per supported job, never per listed file.
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
};

fn path() -> PathBuf {
    gtk::glib::user_config_dir().join("odyssey/local-recovery")
}

pub(crate) fn enabled() -> bool {
    let Ok(mut file) = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path())
    else {
        return false;
    };
    let mut bytes = [0; 4];
    file.metadata().is_ok_and(|meta| {
        // SAFETY: geteuid takes no arguments.
        meta.is_file()
            && meta.len() == 4
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0
    }) && file.read_exact(&mut bytes).is_ok()
        && &bytes == b"v1 1"
}

pub(crate) fn set_enabled(enable: bool) -> io::Result<()> {
    let path = path();
    let parent = path.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(if enable { b"v1 1" } else { b"v1 0" })?;
    temp.persist(path)?;
    Ok(())
}
