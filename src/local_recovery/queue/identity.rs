use super::{Action, Journal, MAX_BYTES, Upcoming};
use crate::local_recovery::{JOB_HEADER, JOB_PREFIX, Record, load_at, store};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

#[test]
fn batch_id_survives_detached_moves_and_stays_in_the_checked_revision() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path();
    let state = base.join("state");
    let output = base.join("out");
    fs::create_dir(&output)?;
    let sources = ["one", "two", "three"].map(|name| base.join(name));
    let mut items = Upcoming::new(sources.iter());
    let mut journal = Journal::new(false, items.len());
    journal.root = Some(state.clone());
    for index in 0..3 {
        let source = items.next(&mut journal, |p| (p, None)).unwrap();
        let target = output.join(source.file_name().unwrap());
        fs::write(source, b"original")?;
        // A changed conflict decision may record the same item twice.
        journal.begin(Action::Move, source, Some(&output.join("other")));
        journal.begin(Action::Move, source, Some(&target));
        if index < 2 {
            fs::write(&target, b"copy")?;
            let mut detached = journal
                .ready_to_publish(
                    &gtk::glib::uuid_string_random(),
                    &File::open(base)?,
                    &source.metadata()?,
                    &File::open(&output)?,
                    &File::open(&target)?,
                )?
                .unwrap();
            if index == 1 {
                detached.cleaning()?;
            }
            journal.outcome(index == 0);
        }
    }
    drop(journal);
    let mut reviews = load_at(&state)?;
    reviews.sort_by_key(|review| review.ordinal);
    assert_eq!(reviews.len(), 3);
    let id = reviews[0].job_id().unwrap();
    for (index, review) in reviews.iter().enumerate() {
        assert_eq!(review.job_id(), Some(id));
        assert_eq!(review.ordinal, index + 1);
        assert_eq!(review.source, sources[index]);
        assert_eq!(review.pending.len(), 2 - index);
        assert!(!review.can_restart());
    }
    assert!(!reviews[0].cross_drive.as_ref().unwrap().cleaning);
    assert!(reviews[1].cross_drive.as_ref().unwrap().cleaning);
    assert!(reviews[2].cross_drive.is_none());

    // Only detached moves have released their locks. Even a change confined
    // to the display ID must invalidate an already open review.
    for (mut handle, mut bytes) in store::load(&state)? {
        bytes[4..JOB_HEADER].copy_from_slice(gtk::glib::uuid_string_random().as_bytes());
        handle.replace(&bytes)?;
    }
    assert!(reviews[0].keep_both().is_err());
    assert!(reviews[1].discard().is_err());
    assert_eq!(fs::read(&sources[0])?, b"original");
    assert_eq!(fs::read(output.join("one"))?, b"copy");
    Ok(())
}

#[test]
fn dropping_an_oversized_queue_retains_identity_and_independent_jobs_differ() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state");
    let long = PathBuf::from(format!("/{}", "x".repeat(MAX_BYTES - 2)));
    for _ in 0..2 {
        let mut journal = Journal::new(false, 2);
        journal.root = Some(state.clone());
        let mut items = Upcoming::new([Path::new("/a"), &long].into_iter());
        let active = items.next(&mut journal, |&path| (path, None)).unwrap();
        let id = journal.data[..JOB_HEADER].to_vec();
        assert!(journal.body_start > JOB_HEADER);
        journal.begin(Action::Move, active, Some(&long));
        assert_eq!(journal.body_start, JOB_HEADER);
        assert_eq!(journal.data[..JOB_HEADER], id);
    }
    let reviews = load_at(&state)?;
    assert_eq!(reviews.len(), 2);
    assert_ne!(reviews[0].job_id(), reviews[1].job_id());
    assert!(
        reviews
            .iter()
            .all(|r| r.job_id().is_some() && r.pending.is_empty())
    );
    Ok(())
}

#[test]
fn malformed_job_headers_are_rejected_and_legacy_items_stay_ungrouped() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let state = temp.path().join("state");
    let mut body = b"ODL1\x01".to_vec();
    for count in [3_u64, 1, 1] {
        body.extend_from_slice(&count.to_le_bytes());
    }
    body.extend_from_slice(b"/src/a\0/out/a");
    drop(Record::create(&state, &body)?);
    let mut data = JOB_PREFIX.to_vec();
    data.extend_from_slice(gtk::glib::uuid_string_random().as_bytes());
    for len in 0..=JOB_HEADER {
        drop(Record::create(&state, &data[..len])?);
    }
    data.extend_from_slice(&body);
    for (index, byte) in [
        (0, b'X'),
        (4, 0),
        (5, 0xff),
        (12, b'_'),
        (18, b'1'),
        (23, b'0'),
    ] {
        let mut malformed = data.clone();
        malformed[index] = byte;
        drop(Record::create(&state, &malformed)?);
    }
    // Neither an ordinal beyond the batch nor an overflowing one is valid.
    for completed in [2, u64::MAX - 1, u64::MAX] {
        let mut malformed = data.clone();
        malformed[JOB_HEADER..][13..21].copy_from_slice(&completed.to_le_bytes());
        drop(Record::create(&state, &malformed)?);
    }
    drop(Record::create(&state, &data)?);
    let reviews = load_at(&state)?;
    assert_eq!(reviews.len(), 2);
    assert_eq!(reviews.iter().filter(|r| r.job_id().is_some()).count(), 1);
    assert!(reviews.iter().all(|r| r.ordinal == 3 && !r.can_restart()));
    Ok(())
}
