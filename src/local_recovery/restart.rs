//! Only a verified open regular file and the pinned destination may upgrade
//! a review hint. Older records and unverified attempts stay review-only.
use super::{Journal, Review, store};
use crate::{job_copy::CopyIdentity, transfer::DestinationGuard};
use std::{
    fs::{File, Metadata},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

pub(super) const SIZE: usize = 13 * 8;
pub(super) struct Restart {
    source: CopyIdentity,
    destination: DestinationGuard,
}

pub(crate) fn supported(file: &File) -> bool {
    // Exclude virtual files and network mounts even when GIO treats a
    // mounted location as native. Require birth timestamps separately.
    let Ok(info) = rustix::fs::fstatfs(file) else {
        return false;
    };
    let kind = info.f_type as u32;
    kind == libc::EXT4_SUPER_MAGIC as u32
        || kind == libc::BTRFS_SUPER_MAGIC as u32
        || kind == libc::TMPFS_MAGIC as u32
}

pub(super) fn valid_paths(source: &Path, target: &Path) -> bool {
    let clean = |path: &Path| {
        path.is_absolute()
            && path.as_os_str().as_bytes()[1..]
                .split(|&b| b == b'/')
                .all(|piece| !matches!(piece, b"" | b"." | b".."))
    };
    clean(source) && clean(target) && source.file_name() == target.file_name() && source != target
}

fn stamp(file: &Metadata, dest: &Metadata) -> Option<[u64; 13]> {
    let created = |m: &Metadata| m.created().ok()?.duration_since(UNIX_EPOCH).ok();
    let start = created(file)?;
    let folder = created(dest)?;
    Some([
        file.dev(),
        file.ino(),
        start.as_secs(),
        start.subsec_nanos() as u64,
        file.ctime() as u64,
        file.ctime_nsec() as u64,
        file.mtime() as u64,
        file.mtime_nsec() as u64,
        file.len(),
        dest.dev(),
        dest.ino(),
        folder.as_secs(),
        folder.subsec_nanos() as u64,
    ])
}

impl Restart {
    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let (words, tail) = bytes.as_chunks::<8>();
        if !tail.is_empty() {
            return None;
        }
        let raw: &[[u8; 8]; 13] = words.try_into().ok()?;
        let [dev, ino, sec, ns, ct, cn, mt, mn, len, dd, di, ds, dn] = raw.map(u64::from_le_bytes);
        if ino == 0 || di == 0 || [ns, dn, cn, mn].iter().any(|&n| n >= 1_000_000_000) {
            return None;
        }
        let born = |sec, ns| UNIX_EPOCH.checked_add(Duration::new(sec, ns as u32));
        Some(Self {
            source: CopyIdentity::from_checkpoint(
                dev,
                ino,
                born(sec, ns)?,
                (ct as i64, cn as i64),
                (mt as i64, mn as i64),
                len,
            ),
            destination: DestinationGuard::from_checkpoint(dd, di, born(ds, dn)?),
        })
    }
}

impl Review {
    pub(crate) fn can_restart(&self) -> bool {
        self.restart.is_some()
    }

    pub(crate) fn restart(&self) -> Option<(&Path, DestinationGuard, CopyIdentity)> {
        let proof = self.restart.as_ref()?;
        Some((
            self.target.as_deref()?.parent()?,
            proof.destination.clone(),
            proof.source,
        ))
    }
}

impl Journal {
    pub(crate) fn allow_restart(&mut self, input: &File, source: &Metadata, folder: &File) {
        let Some(record) = self.record.as_mut() else {
            return;
        };
        if !self.data[self.body_start..].starts_with(b"ODL1\x01")
            || self.data.len() + SIZE > store::MAX_BYTES
            || !source.is_file()
            || !supported(input)
            || !supported(folder)
        {
            return;
        }
        let Some(fields) = folder
            .metadata()
            .ok()
            .as_ref()
            .and_then(|dest| stamp(source, dest))
        else {
            return;
        };
        self.data[self.body_start..][..4].copy_from_slice(b"ODL2");
        for field in fields {
            self.data.extend_from_slice(&field.to_le_bytes());
        }
        // A rejected upgrade retains the valid review-only slot.
        let _ = record.replace(&self.data);
    }
}

#[test]
fn malformed_restart_stamps_and_redirected_basenames_are_rejected() {
    assert!(Restart::decode(&[0; SIZE]).is_none());
    assert!(Restart::decode(&[1; SIZE - 1]).is_none());
    let mut invalid = [0_u8; SIZE];
    invalid[8] = 1;
    invalid[80] = 1;
    invalid[24..32].copy_from_slice(&1_000_000_000_u64.to_le_bytes());
    assert!(Restart::decode(&invalid).is_none());
    let source = Path::new("/from/name");
    assert!(valid_paths(source, Path::new("/to/name")));
    for path in [
        "/to/other",
        "/to/../name",
        "/to/./name",
        "/to//name",
        "/from/name",
        "relative/name",
    ] {
        assert!(!valid_paths(source, Path::new(path)));
    }
}

#[test]
fn malformed_record_for_a_directory_cannot_restart_a_tree_copy() {
    use super::{Action, load_at};
    use crate::jobs::Jobs;
    use std::{fs, time::Instant};
    let fixture = tempfile::tempdir_in("/dev/shm").unwrap();
    let root = fixture.path();
    let src = root.join("tree");
    let out = root.join("dest");
    let target = out.join("tree");
    let state = root.join("state");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("unselected"), b"private").unwrap();
    fs::create_dir(&out).unwrap();
    let Some(fields) = stamp(&src.metadata().unwrap(), &out.metadata().unwrap()) else {
        return;
    };
    let mut journal = Journal::new(false, 1);
    journal.root = Some(state.clone());
    journal.begin(Action::Copy, &src, Some(&target));
    journal.data[journal.body_start..][..4].copy_from_slice(b"ODL2");
    for field in fields {
        journal.data.extend_from_slice(&field.to_le_bytes());
    }
    journal
        .record
        .as_mut()
        .unwrap()
        .replace(&journal.data)
        .unwrap();
    drop(journal);
    let record = load_at(&state).unwrap().pop().unwrap();
    let jobs = Jobs::default();
    let id = jobs.restart_copy(&record).unwrap();
    for attempt in 0..2 {
        if attempt == 1 {
            jobs.retry_copy(id).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !jobs.is_idle() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!target.exists());
        assert_eq!(jobs.snapshots().pop().unwrap().failed, 1);
    }
}
