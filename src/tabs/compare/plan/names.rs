//! Merge the two directory listings in raw filename order. A shared name can
//! appear in separate sorted runs. Visit it just once, including directories.
use std::{
    cmp::Reverse,
    collections::{BTreeSet, BinaryHeap},
    ffi::OsString,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    os::unix::ffi::{OsStrExt, OsStringExt},
};

// At most 123 full runs for two million entries. Retain only small sets in
// memory when descending into a child with its own pair of directories.
const RUN: usize = 16_384;
const KEEP: usize = 512;

#[derive(Default)]
pub(super) struct Names {
    current: BTreeSet<OsString>,
    runs: Vec<BufReader<File>>,
    heads: BinaryHeap<Reverse<(OsString, usize)>>,
}

impl Names {
    pub(super) fn insert(&mut self, name: OsString) -> io::Result<()> {
        self.current.insert(name);
        if self.current.len() == RUN {
            self.spill()?;
        }
        Ok(())
    }

    pub(super) fn finish(&mut self) -> io::Result<()> {
        if self.current.len() > KEEP || (!self.runs.is_empty() && !self.current.is_empty()) {
            self.spill()?;
        }
        Ok(())
    }

    fn spill(&mut self) -> io::Result<()> {
        let mut out = BufWriter::new(tempfile::tempfile()?);
        for name in std::mem::take(&mut self.current) {
            let len = u16::try_from(name.len()).map_err(|_| io::ErrorKind::InvalidData)?;
            out.write_all(&len.to_le_bytes())?;
            out.write_all(name.as_bytes())?;
        }
        // Explicit terminator so a short read is never mistaken for EOF.
        out.write_all(&0u16.to_le_bytes())?;
        let mut file = out.into_inner().map_err(|e| e.into_error())?;
        file.rewind()?;
        let index = self.runs.len();
        self.runs.push(BufReader::new(file));
        self.advance(index)
    }

    fn advance(&mut self, index: usize) -> io::Result<()> {
        let input = &mut self.runs[index];
        let mut size = [0; 2];
        input.read_exact(&mut size)?;
        let len = u16::from_le_bytes(size);
        if len != 0 {
            let mut name = vec![0; usize::from(len)];
            input.read_exact(&mut name)?;
            if name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.heads.push(Reverse((OsString::from_vec(name), index)));
        }
        Ok(())
    }

    pub(super) fn next_name(&mut self) -> io::Result<Option<OsString>> {
        let Some(Reverse((name, index))) = self.heads.pop() else {
            return Ok(self.current.pop_first());
        };
        self.advance(index)?;
        while self
            .heads
            .peek()
            .is_some_and(|Reverse((next, _))| *next == name)
        {
            let Reverse((_, index)) = self.heads.pop().unwrap();
            self.advance(index)?;
        }
        Ok(Some(name))
    }
}

#[test]
fn wide_directories_merge_raw_names_across_run_boundaries() {
    let mut names = Names::default();
    for i in (0..100_001u32).rev().chain(0..RUN as u32) {
        names.insert(OsString::from(format!("{i:06}"))).unwrap();
    }
    names.finish().unwrap();
    assert!(names.runs.len() > 1 && names.current.is_empty());
    for i in 0..100_001 {
        assert_eq!(
            names.next_name().unwrap().unwrap(),
            OsString::from(format!("{i:06}"))
        );
    }
    assert!(names.next_name().unwrap().is_none());
}
