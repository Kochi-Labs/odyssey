//! One bounded history per application. Keep descriptors for at most MAX_ITEMS
//! entries across both stacks, even through partial failures and retries.
use super::{Arc, Batch, Item, MAX_BATCHES, MAX_ITEMS, MAX_PINS, VecDeque};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct History {
    pub(super) actions: VecDeque<Arc<Batch>>,
    redos: VecDeque<Arc<Batch>>,
    pub(super) items: usize,
    limit: Option<usize>,
    // Build the inverse off-stack. A fully successful replay replaces one
    // entry and must not temporarily evict an older batch at the limit.
    replay: Option<Batch>,
}

impl History {
    // Leave room for the unfinished portion and its inverse on a partial replay.
    pub const LIMITS: std::ops::RangeInclusive<usize> = 2..=MAX_BATCHES;

    pub fn configured_limit(&self) -> Option<usize> {
        self.limit
    }

    pub fn set_limit(&mut self, limit: usize) {
        assert!(Self::LIMITS.contains(&limit));
        self.limit = Some(limit);
        self.trim(false);
    }

    pub fn batches(&self, redo: bool) -> impl ExactSizeIterator<Item = &Arc<Batch>> {
        let stack = if redo { &self.redos } else { &self.actions };
        stack.iter().rev()
    }

    pub fn push(&mut self, batch: Batch) {
        if batch.items.is_empty() {
            return;
        }
        for item in &batch.items {
            self.advance_copy(item);
        }
        // A fresh edit invalidates the redo branch. Preserve an outstanding
        // conflict so the user can free the name in Odyssey and retry, but
        // require a fresh review. Never lose Undo for a running Redo.
        if self.replay.as_ref().is_some_and(Batch::is_redo) {
            self.replay = None;
        }
        let retry = self
            .redos
            .back()
            .filter(|b| b.retry)
            .map(|b| Arc::new((**b).clone()));
        self.items -= self.redos.drain(..).map(|b| b.len()).sum::<usize>();
        if let Some(retry) = retry {
            self.items += retry.len();
            self.redos.push_back(retry);
        }
        self.items += batch.len();
        self.actions.push_back(Arc::new(batch));
        self.trim(false);
    }

    fn trim(&mut self, newest_redo: bool) {
        while self.actions.len() + self.redos.len() > self.limit.unwrap_or(MAX_BATCHES)
            || self.items > MAX_ITEMS
            || self.items > MAX_PINS / 2 && self.pin_count() > MAX_PINS
        {
            // A partially successful replay can split one batch into two.
            // Preserve both immediate choices and drop the most distant one.
            let drop_redo = self.redos.len() > self.actions.len()
                || (self.redos.len() == self.actions.len() && !newest_redo);
            let stack = self.stack(drop_redo);
            self.items -= stack.pop_front().unwrap().len();
        }
    }

    pub(super) fn pin_count(&self) -> usize {
        // A partial replay can leave the same parent on both stacks.
        let parents: HashSet<_> = self
            .actions
            .iter()
            .chain(&self.redos)
            .flat_map(|batch| batch.parents.keys())
            .collect();
        self.items + parents.len()
    }

    fn stack(&mut self, redo: bool) -> &mut VecDeque<Arc<Batch>> {
        if redo {
            &mut self.redos
        } else {
            &mut self.actions
        }
    }

    pub fn latest(&self) -> Option<&Arc<Batch>> {
        self.actions.back()
    }

    pub fn latest_redo(&self) -> Option<&Arc<Batch>> {
        self.redos.back()
    }

    pub fn pop(&mut self, redo: bool) {
        self.items -= self.stack(redo).pop_back().unwrap().len();
    }

    // Replace the immutable receipt before dispatch. Even queued cancellation
    // must invalidate confirmations held in another window.
    pub fn begin(&mut self, redo: bool) {
        let receipt = self.stack(redo).back_mut().unwrap();
        *receipt = Arc::new(Batch {
            retry: true,
            redo,
            ..(**receipt).clone()
        });
        self.replay = Some(Batch {
            redo: !redo,
            ..Batch::default()
        });
    }

    pub fn completed(&mut self, original: &Batch, index: usize, inverse: Option<Arc<Item>>) {
        let redo = original.is_redo();
        let stack = self.stack(redo);
        // Single renames can add newer history while a batch runs. Never
        // reorder history or resurrect an evicted or invalidated entry.
        if let Some(position) = stack.iter().rposition(|batch| {
            batch
                .items
                .get(index)
                .is_some_and(|item| Arc::ptr_eq(item, &original.items[index]))
        }) {
            let batch = Arc::make_mut(&mut stack[position]);
            batch.remove(index);
            if batch.items.is_empty() {
                stack.remove(position);
                if position > 0
                    && let Some(saved) = &inverse
                {
                    Batch::advance_permissions(
                        &mut stack[position - 1],
                        &original.items[index],
                        saved,
                    );
                }
            }
            self.items -= 1;
        }
        if let Some(item) = &inverse {
            self.advance_copy(item);
        }
        if let Some(batch) = &mut self.replay {
            if let Some(item) = inverse {
                // Both directions run in reverse order. Appending here restores
                // dependency order for overlapping bulk rename chains.
                batch.append(item);
            } else {
                batch.omitted += 1;
            }
        }
    }

    pub fn finish(&mut self) {
        if let Some(batch) = self.replay.take().filter(|b| !b.items.is_empty()) {
            self.items += batch.len();
            let redo = batch.redo;
            self.stack(redo).push_back(Arc::new(batch));
            self.trim(redo);
        }
    }
}
