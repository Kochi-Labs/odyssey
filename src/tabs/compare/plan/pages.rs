//! Store only raw relative names and the endpoint identities from the scan.
//! Reading another page never refreshes the user's authorization from disk.
use super::{Choice, CopyIdentity, DestinationGuard, MAX_ITEMS};
use std::{
    ffi::OsStr,
    fs::Metadata,
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) type Folder = (u64, u64, SystemTime);
const MAX_BYTES: u64 = 512 << 20;

pub(super) struct Pages {
    data: BufWriter<tempfile::SpooledTempFile>,
    offsets: Vec<u64>,
    len: u64,
}

impl Default for Pages {
    fn default() -> Self {
        Self {
            data: BufWriter::new(tempfile::spooled_tempfile(128 << 10)),
            offsets: Vec::new(),
            len: 0,
        }
    }
}

// Keep pre-epoch times distinct from missing birth times.
fn birth(time: Option<SystemTime>) -> [u64; 2] {
    let Some(time) = time else {
        return [0, u64::MAX];
    };
    let (d, sign) = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => (d, 0),
        Err(e) => (e.duration(), 1 << 32),
    };
    [d.as_secs(), sign | u64::from(d.subsec_nanos())]
}

fn restore(secs: u64, nanos: u64) -> io::Result<Option<SystemTime>> {
    if nanos == u64::MAX {
        return Ok(None);
    }
    if nanos as u32 >= 1_000_000_000 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let d = Duration::new(secs, nanos as u32);
    let time = match nanos >> 32 {
        0 => UNIX_EPOCH.checked_add(d),
        1 => UNIX_EPOCH.checked_sub(d),
        _ => None,
    };
    Ok(Some(time.ok_or(io::ErrorKind::InvalidData)?))
}

impl Pages {
    pub(super) fn push(
        &mut self,
        index: usize,
        path: &Path,
        from: usize,
        meta: &Metadata,
        (device, inode, created): Folder,
    ) -> io::Result<()> {
        if index.is_multiple_of(MAX_ITEMS) {
            if index == MAX_ITEMS {
                // Keep small comparisons usable without a writable temp dir.
                self.data.flush()?;
                self.data.get_mut().roll()?;
            }
            self.offsets.push(self.len);
        }
        let path = path.as_os_str().as_bytes();
        let len = u16::try_from(path.len()).map_err(|_| io::ErrorKind::InvalidData)?;
        let [src_secs, src_ns] = birth(meta.created().ok());
        let [dst_secs, dst_ns] = birth(Some(created));
        let fields = [
            meta.dev(),
            meta.ino(),
            src_secs,
            src_ns,
            meta.ctime() as u64,
            meta.ctime_nsec() as u64,
            meta.mtime() as u64,
            meta.mtime_nsec() as u64,
            meta.len(),
            device,
            inode,
            dst_secs,
            dst_ns,
        ];
        self.len += 3 + 8 * fields.len() as u64 + u64::from(len);
        if self.len > MAX_BYTES {
            return Err(io::Error::other(
                "Comparison exceeds 512 MiB of copy choices. Compare smaller folders.",
            ));
        }
        self.data.write_all(&len.to_le_bytes())?;
        self.data.write_all(&[from as u8])?;
        for field in fields {
            self.data.write_all(&field.to_le_bytes())?;
        }
        self.data.write_all(path)
    }

    pub(super) fn read(
        &mut self,
        page: usize,
        count: usize,
        roots: &[PathBuf; 2],
    ) -> io::Result<Vec<Choice>> {
        let offset = *self.offsets.get(page).ok_or(io::ErrorKind::InvalidInput)?;
        let end = self.offsets.get(page + 1).copied().unwrap_or(self.len);
        self.data.seek(SeekFrom::Start(offset))?;
        let mut input = BufReader::new(self.data.get_mut()).take(end - offset);
        let mut choices = Vec::with_capacity(count);
        for _ in 0..count {
            choices.push(read_choice(&mut input, roots)?);
        }
        if input.limit() != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(choices)
    }
}

fn read_choice(input: &mut impl Read, roots: &[PathBuf; 2]) -> io::Result<Choice> {
    let mut header = [0; 3];
    input.read_exact(&mut header)?;
    let len = usize::from(u16::from_le_bytes([header[0], header[1]]));
    let from = usize::from(header[2]);
    if from > 1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut fields = [0u64; 13];
    for field in &mut fields {
        let mut buf = [0; 8];
        input.read_exact(&mut buf)?;
        *field = u64::from_le_bytes(buf);
    }
    let [
        dev,
        ino,
        secs,
        ns,
        ct,
        cn,
        mt,
        mn,
        bytes,
        dst_dev,
        dst_ino,
        dst_secs,
        dst_ns,
    ] = fields;
    let mut raw = vec![0; len];
    input.read_exact(&mut raw)?;
    if raw.contains(&0)
        || raw
            .split(|b| *b == b'/')
            .any(|part| part.is_empty() || part == b"." || part == b"..")
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let path = Path::new(OsStr::from_bytes(&raw));
    let [side, to] = [["Left", "Right"], ["Right", "Left"]][from];
    Ok(Choice {
        label: format!("{side} → {to}    {path:?}    ({bytes} bytes)"),
        bytes,
        from,
        source: roots[from].join(path),
        version: CopyIdentity::from_checkpoint(
            dev,
            ino,
            restore(secs, ns)?,
            (ct as i64, cn as i64),
            (mt as i64, mn as i64),
            bytes,
        ),
        destination: roots[1 - from].join(path.parent().ok_or(io::ErrorKind::InvalidData)?),
        guard: DestinationGuard::from_checkpoint(
            dst_dev,
            dst_ino,
            restore(dst_secs, dst_ns)?.ok_or(io::ErrorKind::InvalidData)?,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn birth_times_round_trip_with_and_without_epoch_support() {
        let span = Duration::new(15, 123);
        for time in [
            None,
            Some(UNIX_EPOCH - span),
            Some(UNIX_EPOCH),
            Some(UNIX_EPOCH + span),
        ] {
            let [secs, nanos] = birth(time);
            assert_eq!(restore(secs, nanos).unwrap(), time);
        }
    }

    #[test]
    fn truncated_spill_does_not_publish_a_partial_page() {
        let mut plan = super::super::Plan::default();
        let file = tempfile::tempfile().unwrap();
        let meta = file.metadata().unwrap();
        for i in 0..MAX_ITEMS + 2 {
            plan.missing(
                Path::new(&format!("file-{i}")),
                0,
                &meta,
                Some((1, 2, UNIX_EPOCH)),
            )
            .unwrap();
        }
        plan.show_page(0).unwrap();
        assert!(plan.pages.data.get_ref().is_rolled());
        plan.pages
            .data
            .get_mut()
            .set_len(plan.pages.len - 1)
            .unwrap();
        assert_eq!(
            plan.show_page(1).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(plan.page, 0);
        assert_eq!(plan.choices.len(), MAX_ITEMS);
        assert!(plan.choices[0].label.contains("file-0"));
    }
}
