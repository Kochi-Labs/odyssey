//! A reviewed copy must retain the original selection through the queue and retries.
use super::{CopyAttempt, CopyIdentity, DestinationGuard, JobId, Jobs};
use std::{io, path::PathBuf};

impl Jobs {
    pub(crate) fn copy_reviewed(
        &self,
        destination: PathBuf,
        guard: DestinationGuard,
        items: Vec<(PathBuf, CopyIdentity)>,
    ) -> io::Result<JobId> {
        self.submit_copies(
            destination.into(),
            guard,
            items
                .into_iter()
                .map(|(path, id)| (path, CopyAttempt::Retry(Some(id)))),
        )
    }
}
