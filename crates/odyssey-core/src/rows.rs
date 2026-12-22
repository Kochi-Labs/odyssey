//! Map visible positions to a sorted directory snapshot and back. A heading
//! belongs to a file and never consumes its own selectable position.
use std::{collections::HashMap, ops::Range, sync::Arc};

pub struct VisibleRows {
    order: Order,
    headings: HashMap<usize, Arc<str>>,
}

enum Order {
    Range(Range<usize>),
    Split(Range<usize>, Range<usize>),
    Runs(Box<[Run]>),
    Compact(Table<u32>),
    Wide(Table<usize>),
}

// A few gaps in an otherwise dense filter need one offset per visible
// run. Limit the number of comparisons on the hot forward lookup path.
const MAX_RUNS: usize = 32;

#[derive(Clone)]
struct Run {
    entries: Range<usize>,
    skipped: usize,
}

impl Run {
    fn visible_end(&self) -> usize {
        self.entries.end - self.skipped
    }
}

// Only an arbitrary group order needs an inverse table. Filtered entries
// stay sorted, so the same array serves both directions.
struct Table<T> {
    entries: Vec<T>,
    positions: Vec<T>,
}

impl Default for VisibleRows {
    fn default() -> Self {
        Self::all(0)
    }
}

impl VisibleRows {
    pub fn all(count: usize) -> Self {
        Self::flat(Order::Range(0..count))
    }

    fn flat(order: Order) -> Self {
        Self {
            order,
            headings: HashMap::new(),
        }
    }

    /// Indices must be strictly increasing. The first two contiguous runs
    /// need no heap storage, even if one hidden block splits a large list.
    pub fn from_positions(positions: impl Iterator<Item = usize>) -> Self {
        fn next_run(
            positions: &mut std::iter::Peekable<impl Iterator<Item = usize>>,
        ) -> Option<Range<usize>> {
            let start = positions.next()?;
            let mut end = start + 1;
            while positions.next_if_eq(&end).is_some() {
                end += 1;
            }
            Some(start..end)
        }
        let mut positions = positions.peekable();
        let Some(first) = next_run(&mut positions) else {
            return Self::default();
        };
        let Some(second) = next_run(&mut positions) else {
            return Self::flat(Order::Range(first));
        };
        if positions.peek().is_none() {
            return Self::flat(Order::Split(first, second));
        }
        // Keep the larger scratch space off the common one- and two-run path.
        #[inline(never)]
        fn fragmented(
            first: Range<usize>,
            second: Range<usize>,
            mut positions: std::iter::Peekable<impl Iterator<Item = usize>>,
        ) -> VisibleRows {
            let mut runs = [const {
                Run {
                    entries: 0..0,
                    skipped: 0,
                }
            }; MAX_RUNS];
            let mut visible = 0;
            let mut count = 0;
            for entries in [first, second]
                .into_iter()
                .chain(std::iter::from_fn(|| next_run(&mut positions)))
                .take(MAX_RUNS)
            {
                let skipped = entries.start - visible;
                visible += entries.len();
                runs[count] = Run { entries, skipped };
                count += 1;
                // Stop sampling early for highly fragmented matches.
                if count == 3 && visible < 128 {
                    break;
                }
            }
            let prefix = &runs[..count];
            if positions.peek().is_none() && visible >= size_of_val(prefix) / size_of::<u32>() {
                return VisibleRows::flat(Order::Runs(prefix.into()));
            }
            let mut entries = Vec::with_capacity(visible + positions.size_hint().0);
            let mut indices = prefix
                .iter()
                .flat_map(|run| run.entries.clone())
                .chain(positions);
            // Let chained ranges and filters use their optimized inner loops.
            if let Err(index) = indices.try_for_each(|index| {
                entries.push(u32::try_from(index).map_err(|_| index)?);
                Ok::<_, usize>(())
            }) {
                let entries = entries
                    .into_iter()
                    .map(|v| v as usize)
                    .chain([index])
                    .chain(indices)
                    .collect();
                return VisibleRows::flat(Order::Wide(Table {
                    entries,
                    positions: Vec::new(),
                }));
            }
            VisibleRows::flat(Order::Compact(Table {
                entries,
                positions: Vec::new(),
            }))
        }
        fragmented(first, second, positions)
    }

    /// Sections must partition the snapshot's indices. Filtering happens
    /// before assigning headings so the first surviving file owns the label.
    pub fn grouped(
        count: usize,
        sections: &[(Arc<str>, Vec<usize>)],
        include: impl Fn(usize) -> bool,
    ) -> Self {
        if let [(label, group)] = sections
            && group.is_sorted()
        {
            let mut rows = Self::from_positions(group.iter().copied().filter(|&i| include(i)));
            if !rows.is_empty() {
                rows.headings.insert(0, label.clone());
            }
            return rows;
        }
        let mut headings = HashMap::new();
        // The sentinel must not collide with a valid visible position.
        let order = if u32::try_from(count).is_ok() {
            Order::Compact(Table::grouped(
                count,
                sections,
                include,
                &mut headings,
                u32::MAX,
                |i| i as u32,
            ))
        } else {
            Order::Wide(Table::grouped(
                count,
                sections,
                include,
                &mut headings,
                usize::MAX,
                |i| i,
            ))
        };
        Self { order, headings }
    }

    #[inline]
    pub fn heading(&self, position: usize) -> Option<&str> {
        self.headings.get(&position).map(AsRef::as_ref)
    }

    #[inline]
    pub fn len(&self) -> usize {
        match &self.order {
            Order::Range(range) => range.len(),
            Order::Split(first, second) => first.len() + second.len(),
            Order::Runs(runs) => runs.last().unwrap().visible_end(),
            Order::Compact(table) => table.entries.len(),
            Order::Wide(table) => table.entries.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn entry_index(&self, position: usize) -> Option<usize> {
        match &self.order {
            Order::Range(range) => (position < range.len()).then(|| range.start + position),
            Order::Split(first, second) => {
                if position < first.len() {
                    Some(first.start + position)
                } else {
                    let offset = position - first.len();
                    (offset < second.len()).then(|| second.start + offset)
                }
            }
            Order::Runs(runs) => {
                let run = runs.get(runs.partition_point(|run| run.visible_end() <= position))?;
                Some(position + run.skipped)
            }
            Order::Compact(table) => table.entries.get(position).map(|&i| i as usize),
            Order::Wide(table) => table.entries.get(position).copied(),
        }
    }

    #[inline]
    pub fn position(&self, index: usize) -> Option<usize> {
        match &self.order {
            Order::Range(range) => range.contains(&index).then(|| index - range.start),
            Order::Split(first, second) => {
                if first.contains(&index) {
                    Some(index - first.start)
                } else {
                    second
                        .contains(&index)
                        .then(|| first.len() + (index - second.start))
                }
            }
            Order::Runs(runs) => {
                let run = runs.get(runs.partition_point(|run| run.entries.end <= index))?;
                (index >= run.entries.start).then(|| index - run.skipped)
            }
            Order::Compact(table) => table.position(index, u32::MAX).map(|i| i as usize),
            Order::Wide(table) => table.position(index, usize::MAX),
        }
    }
}

impl<T: Copy + Ord + TryFrom<usize>> Table<T> {
    fn grouped(
        count: usize,
        sections: &[(Arc<str>, Vec<usize>)],
        include: impl Fn(usize) -> bool,
        headings: &mut HashMap<usize, Arc<str>>,
        missing: T,
        encode: impl Fn(usize) -> T,
    ) -> Self {
        let mut entries = Vec::with_capacity(count);
        let mut positions = vec![missing; count];
        for (heading, group) in sections {
            let first = entries.len();
            for &i in group {
                if include(i) {
                    positions[i] = encode(entries.len());
                    entries.push(encode(i));
                }
            }
            if entries.len() > first {
                headings.insert(first, heading.clone());
            }
        }
        Self { entries, positions }
    }

    fn position(&self, index: usize, missing: T) -> Option<T> {
        if self.positions.is_empty() {
            let pos = self.entries.binary_search(&T::try_from(index).ok()?).ok()?;
            T::try_from(pos).ok()
        } else {
            self.positions.get(index).copied().filter(|&i| i != missing)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_positions_round_trip_across_hidden_gaps() {
        assert!(matches!(
            VisibleRows::from_positions((0..100_000).filter(|&i| i != 50_000)).order,
            Order::Split(..)
        ));
        for mask in 0_u16..256 {
            let positions: Vec<_> = (0..8).filter(|i| mask & (1 << i) != 0).collect();
            let visible = VisibleRows::from_positions(positions.iter().copied());
            assert_eq!(visible.len(), positions.len());
            assert_eq!(
                matches!(visible.order, Order::Range(_)),
                positions.windows(2).all(|pair| pair[1] == pair[0] + 1)
            );
            for i in 0..8 {
                assert_eq!(visible.entry_index(i), positions.get(i).copied());
                assert_eq!(visible.position(i), positions.iter().position(|&p| p == i));
            }
        }
    }

    #[test]
    fn grouping_preserves_positions_and_moves_headings_after_filtering() {
        let sections = [
            (Arc::from("A"), vec![4, 1]),
            (Arc::from("B"), vec![0, 3]),
            (Arc::from("C"), vec![2]),
        ];
        for mask in 0..32 {
            let include = |i: usize| mask & (1 << i) != 0;
            let visible = VisibleRows::grouped(5, &sections, include);
            let mut expected = Vec::new();
            for (label, entries) in &sections {
                let mut heading = Some(label.as_ref());
                for &i in entries {
                    if include(i) {
                        expected.push((i, heading.take()));
                    }
                }
            }
            assert_eq!(visible.len(), expected.len());
            for i in 0..=5 {
                assert_eq!(visible.entry_index(i), expected.get(i).map(|e| e.0));
                assert_eq!(visible.heading(i), expected.get(i).and_then(|e| e.1));
                assert_eq!(visible.position(i), expected.iter().position(|e| e.0 == i));
            }
        }
    }

    #[test]
    fn row_index_storage_at_100k() {
        const N: usize = 100_000;
        let sections = [(Arc::from("All"), (0..N).collect())];
        let all = VisibleRows::grouped(N, &sections, |_| true);
        assert!(matches!(all.order, Order::Range(_)));
        assert_eq!(all.heading(0), Some("All"));
        let split = VisibleRows::grouped(N, &sections, |i| i != 50_000);
        assert!(matches!(split.order, Order::Split(..)));
        let filtered = VisibleRows::from_positions((0..N).step_by(2));
        let Order::Compact(table) = filtered.order else {
            panic!("expected compact sorted index")
        };
        assert_eq!(table.positions.capacity(), 0);
        assert_eq!(table.entries.capacity() * size_of::<u32>(), 200_000);
        let sections = [
            (Arc::from("Even"), (0..N).step_by(2).collect()),
            (Arc::from("Odd"), (1..N).step_by(2).collect()),
        ];
        let rows = VisibleRows::grouped(N, &sections, |_| true);
        assert_eq!(rows.position(N - 1), Some(N - 1));
        assert_eq!(rows.entry_index(N / 2), Some(1));
        let Order::Compact(table) = rows.order else {
            panic!("expected compact permutation")
        };
        assert_eq!(
            (table.entries.capacity() + table.positions.capacity()) * size_of::<u32>(),
            800_000
        );
    }

    #[test]
    fn a_million_rows_with_a_few_gaps_store_only_run_offsets() {
        let rows = VisibleRows::from_positions(
            (3..1_000_003).filter(|i| !matches!(i, 100 | 200 | 201 | 999_999)),
        );
        let Order::Runs(runs) = &rows.order else {
            panic!("expected bounded run storage")
        };
        assert_eq!(runs.len(), 4);
        assert_eq!(rows.len(), 999_996);
        assert_eq!(rows.position(2), None);
        for index in [100, 200, 201, 999_999, 1_000_003, usize::MAX] {
            assert_eq!(rows.position(index), None);
        }
        for (position, index) in [
            (0, 3),
            (96, 99),
            (97, 101),
            (195, 199),
            (196, 202),
            (999_993, 1_000_000),
            (999_995, 1_000_002),
        ] {
            assert_eq!(rows.entry_index(position), Some(index));
            assert_eq!(rows.position(index), Some(position));
        }
        assert_eq!(rows.entry_index(rows.len()), None);
        assert_eq!(rows.entry_index(usize::MAX), None);
    }

    #[test]
    fn run_limit_preserves_every_position_on_fallback() {
        for count in [MAX_RUNS, MAX_RUNS + 1] {
            let indices = (0..count).flat_map(|i| (i * 101)..(i * 101 + 100));
            let rows = VisibleRows::from_positions(indices.clone());
            assert_eq!(matches!(rows.order, Order::Runs(_)), count == MAX_RUNS);
            assert_eq!(rows.len(), count * 100);
            for (position, index) in indices.enumerate() {
                assert_eq!(rows.entry_index(position), Some(index));
                assert_eq!(rows.position(index), Some(position));
            }
        }
    }

    #[test]
    fn narrow_a_large_fragmented_group() {
        let sections = [(Arc::from("All"), (0..100_000).collect())];
        let old = VisibleRows::grouped(100_000, &sections, |i| i % 2 == 0);
        let new = VisibleRows::grouped(100_000, &sections, |i| i % 4 == 2);
        assert_eq!(new.heading(0), Some("All"));
        assert_eq!(new.len(), 25_000);
        for pos in 0..new.len() {
            let i = new.entry_index(pos).unwrap();
            assert_eq!(old.position(i), Some(2 * pos + 1));
            assert_eq!(new.position(i), Some(pos));
            assert_eq!(new.position(i - 2), None);
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn large_snapshot_indices_round_trip_without_truncation() {
        let high = 1usize << 32;
        let indices = [0, 2, 4, high, high + 3];
        let rows = VisibleRows::from_positions(indices.into_iter());
        for (pos, index) in indices.into_iter().enumerate() {
            assert_eq!(rows.position(index), Some(pos));
            assert_eq!(rows.entry_index(pos), Some(index));
        }
        let compact = VisibleRows::from_positions([0, 2, 4].into_iter());
        assert_eq!(compact.position(high), None);
    }
}
