//! A queued transfer owns its exact input, including the clipboard sequence.
//! Recheck any inputs that waited behind another job before calling the Shell.
use super::*;
const MAX_WAITING: usize = 12;
const MAX_INPUTS: usize = 256;
pub(super) struct Transfer {
    paths: Vec<PathBuf>,
    dest: PathBuf,
    cut: bool,
    sequence: Option<u32>,
    expected: Option<Vec<ops::Identity>>,
}
impl Transfer {
    fn identities(&self) -> Result<Vec<ops::Identity>> {
        let mut result = Vec::with_capacity(self.paths.len() + 1);
        result.push(ops::identity(&self.dest, true)?);
        for path in &self.paths {
            result.push(ops::identity(path, false)?);
        }
        Ok(result)
    }
    fn verify(&self) -> Result<()> {
        if let Some(ids) = &self.expected
            && *ids != self.identities()?
        {
            return Err(Error::new(
                E_FAIL,
                "Queued files or destination changed. Review them before retrying.",
            ));
        }
        Ok(())
    }
    pub(super) fn label(&self) -> String {
        format!(
            "{} {} → {}",
            if self.cut { "Move" } else { "Copy" },
            self.paths.len(),
            basename(&self.dest)
        )
    }
    fn run(self, hwnd: HWND) -> Result<Reply> {
        self.verify()?;
        let Self {
            paths,
            dest,
            cut,
            sequence,
            ..
        } = self;
        let n = paths.len();
        if !cut && let Some(reply) = history::copy(&paths, &dest)? {
            return Ok(reply);
        }
        let plan = if cut {
            history::planned_move(&paths, &dest)
        } else {
            None
        };
        if let Some(sequence) = sequence {
            ops::paste_drop(hwnd, &dest, (paths, cut, sequence))?;
        } else {
            let job =
                journal::Journal::begin(if cut { "Move" } else { "Copy" }, &paths, Some(&dest))
                    .map_err(io_error)?;
            ops::transfer(hwnd, &paths, &dest, cut)?;
            job.finish().map_err(io_error)?;
        }
        Ok(history::moved(plan).unwrap_or_else(|| {
            Reply::Done(format!("{n} items processed · No verified Undo receipt"))
        }))
    }
}
impl App {
    pub(super) fn enqueue(
        &mut self,
        paths: Vec<PathBuf>,
        dest: PathBuf,
        cut: bool,
        sequence: Option<u32>,
    ) {
        if paths.is_empty() {
            return;
        }
        let mut work = Transfer {
            paths,
            dest,
            cut,
            sequence,
            expected: None,
        };
        if self.pending {
            if self.queue.len() >= MAX_WAITING || work.paths.len() > MAX_INPUTS {
                self.message = "Queue limit reached. Retry after the current transfer.".into();
                return;
            }
            match work.identities() {
                Ok(ids) => work.expected = Some(ids),
                Err(e) => {
                    self.message = e.to_string();
                    return;
                }
            }
        }
        self.queue.push_back(work);
        self.next_transfer();
        if !self.queue.is_empty() {
            self.message = format!("{} waiting · Ctrl+J for operations", self.queue.len());
        }
    }
    pub(super) fn next_transfer(&mut self) {
        if !self.pending
            && let Some(task) = self.queue.pop_front()
        {
            self.submit(&task.label(), move |hwnd| task.run(hwnd));
        }
    }
}
#[test]
fn changed_queued_destination_cannot_receive_files() {
    let dir = std::env::temp_dir().join(format!("queued {}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let original = dir.join("item.txt");
    fs::write(&original, b"hello").unwrap();
    let dest = dir.join("dest");
    fs::create_dir(&dest).unwrap();
    let mut task = Transfer {
        paths: vec![original.clone()],
        dest: dest.clone(),
        cut: true,
        sequence: None,
        expected: None,
    };
    task.expected = Some(task.identities().unwrap());
    task.verify().unwrap();
    let old = dir.join("old");
    fs::rename(&dest, &old).unwrap();
    fs::create_dir(&dest).unwrap();
    assert!(task.verify().is_err());
    assert_eq!(fs::read(&original).unwrap(), b"hello");
    fs::remove_file(original).unwrap();
    fs::remove_dir(old).unwrap();
    fs::remove_dir(dest).unwrap();
    fs::remove_dir(dir).unwrap();
}
