//! Small, display-only activity log for the folder pair. Never use these
//! records as evidence that a path can be removed, restored or overwritten.
use super::*;
use std::{
    collections::VecDeque,
    ffi::OsStr,
    io::{Read, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
};

const LIMIT: usize = 40;
const MAX_PATH: usize = 4096;

// The destination side is stored in canonical pair order, so exchanging
// panes cannot make a past deletion appear to have happened on the other side.
#[derive(Debug, PartialEq)]
pub(crate) struct Activity {
    pub path: PathBuf,
    pub action: Action,
    pub replace: bool,
}
#[derive(Default)]
pub(crate) struct Recent(VecDeque<Activity>);
impl Recent {
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Activity> {
        self.0.iter().rev()
    }
    pub(super) fn record(&mut self, change: &Change) {
        if self.0.len() == LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(Activity {
            path: change.path.clone(),
            action: change.action,
            replace: change.present == [true, true],
        })
    }
    pub(super) fn load(path: &Path, reverse: bool) -> Result<Self> {
        let f = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path.with_extension("recent"))?;
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        if !f.metadata()?.is_file() {
            return Err(invalid());
        }
        let mut data = Vec::new();
        let max = LIMIT * (MAX_PATH + 3);
        f.take(max as u64 + 1).read_to_end(&mut data)?;
        if data.len() > max {
            return Err(invalid());
        }
        let mut result = Self::default();
        // Paths are raw Linux names, including possible newlines and non-UTF8.
        for record in data
            .strip_suffix(&[0])
            .ok_or_else(invalid)?
            .split(|b| *b == 0)
        {
            let [op, side @ (b'0' | b'1'), bytes @ ..] = record else {
                return Err(invalid());
            };
            let path = Path::new(OsStr::from_bytes(bytes));
            if result.0.len() >= LIMIT
                || bytes.is_empty()
                || bytes.len() > MAX_PATH
                || path
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
            {
                return Err(invalid());
            }
            let target = usize::from(*side - b'0') ^ usize::from(reverse);
            let action = match *op {
                b'C' | b'R' => Action::Copy(1 - target),
                b'T' => Action::Trash(target),
                _ => return Err(invalid()),
            };
            result.0.push_back(Activity {
                path: path.to_owned(),
                action,
                replace: *op == b'R',
            });
        }
        Ok(result)
    }
    pub(super) fn save(&self, path: &Path, reverse: bool) -> Result<()> {
        let dir = path.parent().unwrap();
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        let mut output = io::BufWriter::new(file.as_file_mut());
        for item in &self.0 {
            let (op, target) = match item.action {
                Action::Copy(side) => (if item.replace { b'R' } else { b'C' }, 1 - side),
                Action::Trash(side) => (b'T', side),
                _ => unreachable!("only completed operations enter the activity log"),
            };
            let side = target ^ usize::from(reverse);
            output.write_all(&[op, b'0' + side as u8])?;
            output.write_all(item.path.as_os_str().as_bytes())?;
            output.write_all(&[0])?;
        }
        output.flush()?;
        drop(output);
        file.as_file().sync_all()?;
        file.persist(path.with_extension("recent"))?;
        File::open(dir)?.sync_all()
    }
}
