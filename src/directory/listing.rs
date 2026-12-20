//! Capture live row names on GTK, build the snapshot on a worker, then
//! publish only if the scan still belongs to the current folder.
use super::{
    Changes, Directory, Entry, GroupBy, Groups, RemoteListing, Rows, Snapshot, SortKey, SortOrder,
    changes::{affected_hard_links, link_target_changed, linked_manifest, reconcile},
    monitor,
};
use crate::scan::{folder_worker, resort, scan_sorted};
use gtk::{gio, glib, prelude::*, subclass::prelude::*};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_CHANGED_NAMES: usize = 512;
type RemoteRows = HashMap<PathBuf, Option<usize>>;
type Listing = Option<Result<RemoteListing, glib::Error>>;

struct ScanRequest {
    folder: gio::File,
    cancel: gio::Cancellable,
    setup: Option<monitor::Setup>,
    order: SortOrder,
    grouping: GroupBy,
    previous: Option<Arc<Snapshot>>,
    changes: Arc<Changes>,
    incremental: bool,
    detached_write: bool,
    bound: HashSet<PathBuf>,
    remote_rows: Option<RemoteRows>,
}

struct ScanResult {
    result: Result<Snapshot, glib::Error>,
    aliased: bool,
    invalidate: Vec<PathBuf>,
    remote_rows: Option<RemoteRows>,
}

impl Directory {
    pub(super) fn start_scan_with_listing(
        &self,
        listing: Option<RemoteListing>,
        setup: Option<monitor::Setup>,
    ) {
        let Some(folder) = self.file() else { return };
        let request = self.capture_scan(folder, setup);
        let fresh = listing.is_some() || request.changes.pending() || request.previous.is_none();
        let directory = self.downgrade();
        // Keep ownership on the main context even if submission fails or the
        // worker unwinds. A cancelled sort must replay this exact journal.
        let cancel = request.cancel.clone();
        let changes = request.changes.clone();
        let work = request.dispatch(listing);
        glib::spawn_future_local(async move {
            let outcome = work.await;
            if let Some(directory) = directory.upgrade() {
                directory.finish_scan(cancel, Arc::unwrap_or_clone(changes), outcome, fresh);
            }
        });
    }

    fn capture_scan(&self, folder: gio::File, setup: Option<monitor::Setup>) -> ScanRequest {
        let state = self.imp();
        let cancel = gio::Cancellable::new();
        state.scan.replace(Some(cancel.clone()));
        let changes = state.changes.take();
        let order = self.sort_order();
        let grouping = state.group.get();
        let previous = state
            .ready
            .get()
            .then(|| state.rows.borrow().snapshot.clone());
        let incremental = previous
            .as_ref()
            .is_some_and(|snapshot| snapshot.order == order)
            && !changes.rescan
            && !changes.names.is_empty();
        let detached_write =
            (order.key != SortKey::Name || grouping.needs_time()) && changes.has_detached_writes();
        let objects = state.objects.borrow();
        let live_names = || {
            objects
                .iter()
                .filter(|(_, weak)| weak.upgrade().is_some())
                .map(|(name, _)| name.clone())
        };
        let bound = if incremental || detached_write {
            live_names().collect()
        } else {
            HashSet::new()
        };
        // Numeric sorts and date groups can re-enumerate a remote folder.
        // Locate just the live rows on the worker, then compare the labels
        // as they are at publication time, including any in-flight reads.
        let remote_rows = (state.remote.get()
            && previous.as_ref().is_some_and(|s| {
                (order.key != SortKey::Name && s.order.key != order.key)
                    || (grouping.needs_time() && order.key != SortKey::Modified)
            })
            && !changes.pending())
        .then(|| live_names().map(|name| (name, None)).collect());
        ScanRequest {
            folder,
            cancel,
            setup,
            order,
            grouping,
            previous,
            changes: Arc::new(changes),
            incremental,
            detached_write,
            bound,
            remote_rows,
        }
    }

    fn finish_scan(
        &self,
        cancel: gio::Cancellable,
        mut changed: Changes,
        outcome: Result<ScanResult, glib::Error>,
        fresh: bool,
    ) {
        let state = self.imp();
        if state.scan.borrow().as_ref() != Some(&cancel) {
            return; // The user has navigated to another folder.
        }
        state.scan.take();
        if cancel.is_cancelled() {
            changed.append(state.changes.take());
            state.changes.replace(changed);
            self.start_scan();
            return;
        }
        let Ok(ScanResult {
            result,
            aliased,
            invalidate,
            remote_rows,
        }) = outcome
        else {
            // Stop the watch too. A stream of events must not keep retrying a
            // failed scheduler. F5 reopens the folder and installs a new watch.
            self.stop_io();
            state.sort_requested.set(false);
            state.ready.set(false);
            state.error.set(true);
            if state.remote.get() {
                let message = "Folder scan failed. Listing may be stale. Press F5 to retry.";
                self.set_status_text(message);
                if let Some(location) = state.location.borrow().upgrade()
                    && let Some(folder) = self.file()
                {
                    location.offer_retry(folder, message);
                }
            } else {
                self.publish(Rows::default(), &changed.names);
                self.set_status_text("Folder scan failed. Press F5 to retry.");
            }
            return;
        };
        state.changes.borrow_mut().carry_alias_changes(&changed);
        state.linked_manifest.set(aliased);
        state.error.set(result.is_err());
        state.ready.set(result.is_ok());
        let requested = state.sort_requested.replace(false);
        match result {
            Ok(snapshot) => {
                let order = snapshot.order;
                let snapshot = Arc::new(snapshot);
                changed.names.extend(invalidate);
                self.rebind_remote_rows(&snapshot, &mut changed, remote_rows);
                if state.remote.get() && fresh {
                    state.checked.set(Some(std::time::Instant::now()));
                }
                self.publish_edits(self.rows_for(snapshot), &changed.names, &changed.edits);
                self.update_count();
                if requested && state.sort.get() == order {
                    self.emit_by_name::<()>("sort-applied", &[]);
                }
            }
            Err(error) => {
                if state.remote.get() {
                    self.mark_stale();
                    if let Some(location) = state.location.borrow().upgrade()
                        && let Some(folder) = self.file()
                    {
                        location.offer_retry(
                            folder,
                            "Could not read the folder. Check the connection.",
                        );
                    }
                    return;
                }
                self.publish(Rows::default(), &changed.names);
                self.set_status_text(&format!("Could not read folder: {error}"));
            }
        }
        if state.changes.borrow().pending() {
            self.schedule_refresh();
        }
    }

    fn rebind_remote_rows(
        &self,
        snapshot: &Snapshot,
        changed: &mut Changes,
        remote_rows: Option<RemoteRows>,
    ) {
        let state = self.imp();
        if state.remote.get() && changed.rescan {
            // Include rows first visited while refresh was in flight.
            changed.names.extend(state.objects.borrow().keys().cloned());
        } else if let Some(rows) = remote_rows {
            for (name, weak) in state.objects.borrow().iter() {
                // Rows first bound during the scan have no index.
                if let Some(info) = weak.upgrade()
                    && rows
                        .get(name)
                        .copied()
                        .flatten()
                        .is_none_or(|i| snapshot.needs_rebind(&info, i))
                {
                    changed.names.insert(name.clone());
                }
            }
        }
    }
}

impl ScanRequest {
    fn dispatch(
        self,
        listing: Option<RemoteListing>,
    ) -> impl Future<Output = Result<ScanResult, glib::Error>> {
        // A shared read must be awaited outside the bounded worker pool.
        // Other panes can cancel independently and sort their own snapshots.
        use futures_util::future::Either;
        let changed = self.changes.remote_change;
        let target = self.folder.clone();
        let token = self.cancel.clone();
        if changed.is_some() && listing.is_none() {
            Either::Left(async move {
                let read = RemoteListing::read_after(&target, self.order.key, changed);
                let rows = gio::CancellableFuture::new(read, token.clone()).await.ok();
                folder_worker(target, token, move || self.run(rows)).await
            })
        } else {
            // Keep native startup synchronous through worker dispatch.
            Either::Right(folder_worker(target, token, move || {
                self.run(listing.map(Ok))
            }))
        }
    }

    fn run(mut self, listing: Listing) -> ScanResult {
        if let Some(setup) = self.setup.take()
            && !self.cancel.is_cancelled()
        {
            let _ = setup.recv_timeout(monitor::SETUP_BUDGET);
        }
        let mut invalidate = Vec::new();
        let mut aliased = false;
        let result = self.cancel.set_error_if_cancelled().and_then(|()| {
            let path = self
                .folder
                .is_native()
                .then(|| self.folder.path())
                .flatten();
            aliased = path.as_deref().is_some_and(linked_manifest);
            self.snapshot(path.as_deref(), aliased, listing, &mut invalidate)
        });
        ScanResult {
            result,
            aliased,
            invalidate,
            remote_rows: self.remote_rows,
        }
    }

    fn query_names(&self, path: Option<&Path>, invalidate: &mut Vec<PathBuf>) -> HashSet<PathBuf> {
        // A replaced target can change a link's displayed type and sort
        // position. Recheck those links too, even without an event on them.
        let changes = &self.changes;
        let mut queried = changes.names.clone();
        if self.incremental
            && let (Some(previous), Some(path)) = (&self.previous, path)
        {
            for link in previous.entries.iter().filter(|entry| entry.is_symlink()) {
                if queried.len() <= MAX_CHANGED_NAMES {
                    queried.insert(link.name().to_owned());
                }
                if self.bound.contains(link.name())
                    && !changes.names.contains(link.name())
                    && (queried.len() > MAX_CHANGED_NAMES
                        || link_target_changed(path, link.name(), &changes.names))
                {
                    invalidate.push(link.name().to_owned());
                }
            }
        }
        if self.detached_write {
            // The written pathname may now identify a different inode. The
            // rescan repairs every key; reload details for the bound rows.
            invalidate.extend(self.bound.iter().cloned());
        }
        queried
    }

    fn snapshot(
        &mut self,
        path: Option<&Path>,
        aliased: bool,
        listing: Listing,
        invalidate: &mut Vec<PathBuf>,
    ) -> Result<Snapshot, glib::Error> {
        let queried = self.query_names(path, invalidate);
        let folder = &self.folder;
        let cancel = &self.cancel;
        let changes = &self.changes;
        let order = self.order;
        let mut prior = None;
        let (entries, values) = match self.previous.as_deref() {
            Some(snapshot) if !changes.pending() => {
                if snapshot.order == order {
                    prior = Some((snapshot, &queried));
                }
                resort(
                    folder,
                    &snapshot.entries,
                    snapshot.order,
                    &snapshot.values,
                    order,
                    cancel,
                )
            }
            Some(snapshot)
                if self.incremental
                    && !self.detached_write
                    && !aliased
                    && queried.len() <= MAX_CHANGED_NAMES
                    && queried.len() < snapshot.entries.len().max(64)
                    && (path.is_some() || folder.has_uri_scheme("trash")) =>
            {
                match reconcile(folder, path, snapshot, &queried, changes, cancel) {
                    Ok(Some(entries)) => {
                        prior = Some((snapshot, &queried));
                        Ok(entries)
                    }
                    Ok(None) => {
                        if let Some(path) = path {
                            invalidate.extend(affected_hard_links(
                                path,
                                &queried,
                                std::mem::take(&mut self.bound),
                                changes,
                            ));
                        }
                        scan_sorted(folder, order, cancel)
                    }
                    Err(_) => scan_sorted(folder, order, cancel),
                }
            }
            _ => match listing {
                Some(listing) => listing.and_then(|rows| rows.sort(folder, order, cancel)),
                None => scan_sorted(folder, order, cancel),
            },
        }?;
        if let Some(rows) = &mut self.remote_rows {
            index_remote_rows(rows, &entries, cancel)?;
        }
        let groups = Groups::build(
            self.grouping,
            folder,
            &entries,
            order,
            &values,
            prior,
            cancel,
        )?;
        Ok(Snapshot {
            entries,
            values,
            order,
            groups,
        })
    }
}

fn index_remote_rows(
    rows: &mut RemoteRows,
    entries: &[Entry],
    cancel: &gio::Cancellable,
) -> Result<(), glib::Error> {
    let mut remaining = rows.len();
    for (i, entry) in entries.iter().enumerate() {
        if remaining == 0 {
            break;
        }
        if i % 1024 == 0 {
            cancel.set_error_if_cancelled()?;
        }
        if let Some(index) = rows.get_mut(entry.name()) {
            *index = Some(i);
            remaining -= 1;
        }
    }
    Ok(())
}
