//! Single-volume, unencrypted RAR 3/4 and 5 archives. Keep decoding in the
//! library, but never give the decoder a destination path or directory.
use super::{Transfer, validate};
use rars::{
    Archive, ArchiveFamily, ArchiveMember, ArchiveMemberDetail, ArchiveMemberHash,
    ArchiveReadOptions, ArchiveReader, AttrSource, ReadCancellation,
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::Duration,
};

const MIB: u64 = 1024 * 1024;

fn options(token: &ReadCancellation) -> ArchiveReadOptions<'_> {
    ArchiveReadOptions::new()
        .with_cancellation(token)
        .with_max_header_count(10_002)
        .with_max_header_bytes(4 * MIB)
        .with_max_reader_workspace_bytes(32 * MIB)
        .with_max_rar50_dictionary_bytes(16 * MIB)
        .with_max_rar50_buffered_member_bytes(MIB)
        .with_max_total_output_bytes(1 << 40)
        .with_max_member_output_bytes(1 << 40)
        .with_threads(1)
        .with_rar3_vm_programs(false)
        .with_strict_member_sizes(true)
}

fn error(err: rars::Error) -> io::Error {
    use rars::ErrorKind::*;
    match err.kind() {
        Cancelled => io::ErrorKind::Interrupted.into(),
        ResourceLimit => io::Error::other("RAR exceeds header, dictionary or output limits."),
        UnsupportedFeature | UnsupportedFormat | PasswordRequired | BadPassword => unsupported(),
        _ => io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid or damaged RAR archive.",
        ),
    }
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Only complete, unencrypted, single-volume RAR archives with regular files and folders are supported.",
    )
}

fn open(file: &File, token: &ReadCancellation) -> io::Result<Archive> {
    let archive = ArchiveReader::read_reader_with_options(file.try_clone()?, options(token))
        .map_err(error)?;
    let length = file.metadata()?.len();
    // The parser also supports tolerant extraction from partial archives.
    // Require a physical end marker with no next volume and no appended data.
    let complete = match &archive {
        Archive::Rar15To40(a) => matches!(a.blocks.last(),Some(rars::rar15_40::Block::End(end))
            if !end.has_next_volume() && end.block.offset as u64 + u64::from(end.block.head_size)==length),
        Archive::Rar50Plus(a) => matches!(a.blocks.last(),Some(rars::rar50::Block::End(end))
            if !end.has_next_volume() && end.block.data_range.end as u64==length),
        _ => false,
    };
    if !complete
        || archive.sfx_offset() != 0
        || archive.is_volume()
        || archive.has_encrypted_headers()
        || archive.truncation().is_some()
        || !archive.skipped_blocks().is_empty()
        || !archive.header_damage().is_empty()
    {
        return Err(unsupported());
    }
    Ok(archive)
}

struct Entry {
    path: PathBuf,
    dir: bool,
    size: u64,
}

fn checked(member: ArchiveMember) -> io::Result<Entry> {
    let meta = &member.meta;
    let ordinary = match meta.attr_source() {
        AttrSource::Unix => {
            let ty = meta.file_attr & u64::from(libc::S_IFMT);
            let expected = if meta.is_directory {
                libc::S_IFDIR
            } else {
                libc::S_IFREG
            };
            ty == 0 || ty == u64::from(expected)
        }
        // DOS volume labels, devices and reparse points aren't plain files.
        AttrSource::Dos => meta.file_attr & (0x08 | 0x40 | 0x400) == 0,
        _ => false,
    };
    if !ordinary
        || meta.is_redirection
        || meta.is_split_before
        || meta.is_split_after
        || meta.is_encrypted
        || (meta.is_directory && (meta.unpacked_size != 0 || meta.packed_size != 0))
        || (!meta.is_directory
            && member.crc32().is_none()
            && !matches!(
                member.detail,
                ArchiveMemberDetail::Rar50Plus {
                    hash: Some(ArchiveMemberHash::Blake2sp(_)),
                    ..
                }
            ))
    {
        return Err(unsupported());
    }
    let meta = member.meta;
    let mut name = meta.name;
    if meta.family == ArchiveFamily::Rar15To40 {
        // Only legacy RAR uses DOS separators. Normalize before validation.
        for byte in &mut name {
            if *byte == b'\\' {
                *byte = b'/';
            }
        }
    }
    let path = PathBuf::from(std::ffi::OsString::from_vec(name));
    validate(&path)?;
    if path.as_os_str().len() > 4096 || path.components().count() > 256 {
        return Err(unsupported());
    }
    Ok(Entry {
        path,
        dir: meta.is_directory,
        size: meta.unpacked_size,
    })
}

// rars decodes solid archives by pushing contiguous members into writers.
// Bridge that single pass to Odyssey's pull visitor with bounded backpressure.
// This avoids restarting a solid stream for every member.
enum Event {
    Start(Entry),
    Chunk(Vec<u8>),
    End,
}

struct Sink(SyncSender<Event>);
impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = data.len().min(64 * 1024);
        if n > 0 {
            self.0
                .send(Event::Chunk(data[..n].to_vec()))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Drop for Sink {
    fn drop(&mut self) {
        let _ = self.0.send(Event::End);
    }
}

fn produce(
    file: &File,
    token: &ReadCancellation,
    tx: SyncSender<Event>,
    listing: bool,
) -> io::Result<()> {
    let archive = open(file, token)?;
    for member in archive.members() {
        if token.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let entry = checked(member)?;
        if listing {
            tx.send(Event::Start(entry))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
    }
    if listing {
        return Ok(());
    }
    let mut headers = archive.members();
    archive
        .extract_to_with_options(options(token), |meta| {
            let member = headers.next().ok_or_else(unsupported)?;
            if member.meta.name != meta.name || member.meta.is_directory != meta.is_directory {
                return Err(unsupported().into());
            }
            tx.send(Event::Start(checked(member)?))
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            Ok(Box::new(Sink(tx.clone())))
        })
        .map_err(error)?;
    if headers.next().is_some() {
        return Err(unsupported());
    }
    Ok(())
}

struct Stream<'a> {
    receiver: Receiver<Event>,
    cancel: &'a AtomicBool,
    data: io::Cursor<Vec<u8>>,
    end: bool,
}
impl Stream<'_> {
    fn next(&self) -> io::Result<Option<Event>> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(io::Error::other("RAR operation cancelled."));
            }
            match self.receiver.recv_timeout(Duration::from_millis(25)) {
                Ok(event) => return Ok(Some(event)),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }
}
impl Read for Stream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.end {
            return Ok(0);
        }
        let n = self.data.read(buf)?;
        if n > 0 {
            return Ok(n);
        }
        match self.next()? {
            Some(Event::Chunk(chunk)) => {
                self.data = io::Cursor::new(chunk);
                self.data.read(buf)
            }
            Some(Event::End) => {
                self.end = true;
                Ok(0)
            }
            _ => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }
}

fn run(
    file: &File,
    cancel: &AtomicBool,
    listing: bool,
    mut visit: impl FnMut(Entry, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    thread::scope(|scope| {
        let (tx, receiver) = mpsc::sync_channel(2);
        let token = ReadCancellation::new();
        let worker_token = token.clone();
        let worker = thread::Builder::new()
            .name("rar-reader".into())
            .spawn_scoped(scope, move || produce(file, &worker_token, tx, listing))?;
        let mut stream = Stream {
            receiver,
            cancel,
            data: io::Cursor::new(Vec::new()),
            end: true,
        };
        let result = (|| {
            while let Some(event) = stream.next()? {
                let Event::Start(entry) = event else {
                    return Err(unsupported());
                };
                stream.end = listing;
                visit(entry, &mut stream)?;
                if !listing && stream.read(&mut [0])? != 0 {
                    return Err(io::Error::other("RAR member length mismatch."));
                }
            }
            Ok(())
        })();
        // Unblock a stalled send before joining a cancelled producer.
        drop(stream);
        if result.is_err() {
            token.cancel();
        }
        let decoded = worker
            .join()
            .map_err(|_| io::Error::other("RAR decoder stopped unexpectedly."))?;
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        result.and(decoded)
    })
}

pub(super) fn list(
    file: &File,
    _password: Option<&str>,
    cancel: &AtomicBool,
    mut visit: impl FnMut(&Path, bool, u64) -> io::Result<()>,
) -> io::Result<()> {
    run(file, cancel, true, |entry, _| {
        visit(&entry.path, entry.dir, entry.size)
    })
}

pub(super) fn visit(
    file: &File,
    _password: Option<&str>,
    transfer: &mut Transfer<'_>,
    mut visit: impl FnMut(PathBuf, bool, u64, &mut Transfer<'_>, &mut dyn Read) -> io::Result<()>,
) -> io::Result<()> {
    run(file, transfer.cancel, false, |entry, reader| {
        visit(entry.path, entry.dir, entry.size, transfer, reader)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tiny independent stored archives. No encoder dependency or installed
    // archive program is needed, including for the malformed variants.
    fn legacy(name: &[u8], mode: u32, flags: u16) -> Vec<u8> {
        fn block(out: &mut Vec<u8>, ty: u8, flags: u16, fields: &[u8]) {
            let mut header = vec![ty];
            header.extend(flags.to_le_bytes());
            header.extend((7 + fields.len() as u16).to_le_bytes());
            header.extend(fields);
            out.extend((crc32fast::hash(&header) as u16).to_le_bytes());
            out.extend(header);
        }
        let mut bytes = b"Rar!\x1a\x07\x00".to_vec();
        block(&mut bytes, 0x73, 0, &[0; 6]);
        let mut fields = vec![3, 0, 0, 0, 3, 0, 0, 0, 3];
        fields.extend(crc32fast::hash(b"abc").to_le_bytes());
        fields.extend([0, 0, 0, 0, 29, 0x30]);
        fields.extend((name.len() as u16).to_le_bytes());
        fields.extend(mode.to_le_bytes());
        fields.extend(name);
        block(&mut bytes, 0x74, 0x8000 | flags, &fields);
        bytes.extend(b"abc");
        block(&mut bytes, 0x7b, 0, &[]);
        bytes
    }

    fn modern() -> Vec<u8> {
        fn block(out: &mut Vec<u8>, body: &[u8]) {
            let mut header = vec![body.len() as u8];
            header.extend(body);
            out.extend(crc32fast::hash(&header).to_le_bytes());
            out.extend(header);
        }
        let mut bytes = b"Rar!\x1a\x07\x01\0".to_vec();
        block(&mut bytes, &[1, 0, 0]);
        let mut fields = vec![2, 2, 3, 4, 3, 32];
        fields.extend(crc32fast::hash(b"abc").to_le_bytes());
        fields.extend([0, 0, 3]);
        fields.extend(b"a/b");
        block(&mut bytes, &fields);
        bytes.extend(b"abc");
        block(&mut bytes, &[5, 4, 0]);
        bytes
    }

    fn opened(input: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(input).unwrap();
        file
    }

    #[test]
    fn lists_and_decodes_both_families_and_checks_integrity() {
        let cancel = AtomicBool::new(false);
        let mut transfer = Transfer {
            creation: None,
            reviewed: None,
            cancel: &cancel,
            progress: &mut |_, _| {},
            buffer: Vec::new(),
        };
        for mut bytes in [legacy(b"a\\b", 0o100644, 0), modern()] {
            let file = opened(&bytes);
            let mut count = 0;
            list(&file, None, &cancel, |name, dir, size| {
                assert_eq!((name, dir, size), (Path::new("a/b"), false, 3));
                count += 1;
                Ok(())
            })
            .unwrap();
            assert_eq!(count, 1);
            let mut data = Vec::new();
            visit(&file, None, &mut transfer, |name, _, size, t, input| {
                assert_eq!(name, Path::new("a/b"));
                t.copy(input, &mut data, size)
            })
            .unwrap();
            assert_eq!(data, b"abc");
            let pos = bytes.windows(3).position(|b| b == b"abc").unwrap();
            bytes[pos] ^= 1;
            assert!(
                visit(
                    &opened(&bytes),
                    None,
                    &mut transfer,
                    |_, _, size, t, input| t.copy(input, io::sink(), size)
                )
                .is_err()
            );
            bytes.pop();
            assert!(list(&opened(&bytes), None, &cancel, |_, _, _| Ok(())).is_err());
        }
    }

    #[test]
    fn rejects_unsafe_partial_and_cancelled_archives() {
        let cancel = AtomicBool::new(false);
        for bytes in [
            legacy(b"..\\evil", 0o100644, 0),
            legacy(b"link", 0o120777, 0),
            legacy(b"split", 0o100644, 2),
            legacy(b"secret", 0o100644, 4),
        ] {
            assert!(
                list(&opened(&bytes), None, &cancel, |_, _, _| panic!(
                    "unsafe listing"
                ))
                .is_err()
            );
        }
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            list(&opened(&modern()), None, &cancel, |_, _, _| Ok(()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }
}
