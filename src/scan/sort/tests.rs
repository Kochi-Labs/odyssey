use super::*;
use crate::scan::{Filename, Flags, gio_entries, scan_sorted};
use std::{
    ffi::OsStr,
    os::unix::{ffi::OsStrExt, fs::symlink},
    time::{Duration, SystemTime},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        Self(glib::mkdtemp(std::env::temp_dir().join("odyssey-sort-XXXXXX")).unwrap())
    }

    fn file(&self) -> gio::File {
        gio::File::for_path(&self.0)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn names(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(Entry::display_name).collect()
}

#[test]
fn numeric_sizes_match_displayed_link_targets_and_preserve_unknowns() {
    let root = Fixture::new();
    let path = &root.0;
    fs::create_dir(path.join("dir")).unwrap();
    fs::write(path.join("two"), b"xx").unwrap();
    fs::write(path.join("ten"), b"0123456789").unwrap();
    fs::File::create(path.join("large"))
        .unwrap()
        .set_len((1 << 32) + 2)
        .unwrap();
    symlink("dir", path.join("dir-link")).unwrap();
    symlink("two", path.join("two-link")).unwrap();
    symlink("absent", path.join("dangling")).unwrap();
    let folder = root.file();
    let cancel = gio::Cancellable::new();
    let largest = SortOrder::default().activate(SortKey::Size);
    assert!(largest.descending);
    let (entries, values) = scan_sorted(&folder, largest, &cancel).unwrap();
    assert_eq!(
        names(&entries),
        [
            "dir", "dir-link", "large", "ten", "two", "two-link", "dangling"
        ]
    );
    assert_eq!(values.get(2), Some(((1 << 32) + 2, 0)));
    let queries = SORT_QUERIES.get();
    let smallest = largest.activate(SortKey::Size);
    let (ascending, asc_values) =
        resort(&folder, &entries, largest, &values, smallest, &cancel).unwrap();
    assert_eq!(
        SORT_QUERIES.get(),
        queries,
        "same-column reversal must reuse metadata"
    );
    assert_eq!(
        names(&ascending),
        [
            "dir", "dir-link", "two", "two-link", "ten", "large", "dangling"
        ]
    );
    assert_eq!(asc_values.get(2), Some((2, 0)));
    for order in [largest, smallest] {
        let (mut gio, mut cached) = gio_entries(&folder, SortKey::Size, &cancel).unwrap();
        cached.arrange(&mut gio, order, &cancel).unwrap();
        assert_eq!(
            names(&gio),
            if order.descending {
                names(&entries)
            } else {
                names(&ascending)
            }
        );
    }
}

#[test]
fn chronological_dates_include_pre_epoch_and_nanoseconds() {
    let root = Fixture::new();
    let epoch = SystemTime::UNIX_EPOCH;
    for (name, date) in [
        ("newest", epoch + Duration::new(1_700_000_000, 900)),
        ("older", epoch + Duration::new(1_700_000_000, 100)),
        ("z-same", epoch + Duration::new(1_700_000_000, 100)),
        ("pre-epoch", epoch - Duration::from_secs(60)),
    ] {
        fs::File::create(root.0.join(name))
            .unwrap()
            .set_modified(date)
            .unwrap();
    }
    symlink("older", root.0.join("a-link")).unwrap();
    let folder = root.file();
    let cancel = gio::Cancellable::new();
    let newest = SortOrder::default().activate(SortKey::Modified);
    let (native, _) = scan_sorted(&folder, newest, &cancel).unwrap();
    assert_eq!(
        names(&native),
        ["newest", "a-link", "older", "z-same", "pre-epoch"]
    );
    let (mut remote, mut values) = gio_entries(&folder, SortKey::Modified, &cancel).unwrap();
    values.arrange(&mut remote, newest, &cancel).unwrap();
    assert_eq!(names(&native), names(&remote));
    assert_eq!(values.get(0), Some((1_700_000_000, 900)));
}

#[test]
fn equal_display_names_use_raw_bytes_and_missing_keys_stay_last() {
    let entries: Vec<_> = (*b"cba")
        .into_iter()
        .map(|byte| Entry {
            filename: Filename::with_display_name(
                OsStr::from_bytes(&[0xff, byte]).into(),
                "same".into(),
                Flags::new(gio::FileType::Regular, false, false, false),
            ),
        })
        .collect();
    for descending in [true, false] {
        for key in [SortKey::Name, SortKey::Size, SortKey::Modified] {
            let order = SortOrder { key, descending };
            let mut data = entries.clone();
            let mut values = SortValues::with_capacity(key, 3);
            for value in [Some((100, 0)), None, Some((100, 0))] {
                values.push(value);
            }
            values
                .arrange(&mut data, order, &gio::Cancellable::new())
                .unwrap();
            let bytes = data
                .iter()
                .map(|e| e.name().as_os_str().as_encoded_bytes()[1])
                .collect::<Vec<_>>();
            assert_eq!(
                bytes,
                if key == SortKey::Name {
                    *b"abc"
                } else {
                    *b"acb"
                }
            );
        }
    }
    let info = gio::FileInfo::new();
    assert_eq!(
        SortKey::Modified.value_from_info(&info, gio::FileType::Regular),
        None
    );
    assert_eq!(
        SortKey::Size.value_from_info(&info, gio::FileType::Regular),
        None
    );
    info.set_attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED, 5);
    info.set_attribute_uint32(gio::FILE_ATTRIBUTE_TIME_MODIFIED_USEC, 123);
    assert_eq!(
        SortKey::Modified.value_from_info(&info, gio::FileType::Regular),
        Some((5, 123_000))
    );
}

#[test]
fn two_name_runs_match_full_sort_for_every_partition() {
    let rows: Vec<_> = [
        "z",
        "a",
        "tie",
        "tie",
        "ß",
        "Z",
        "last",
        "last1",
        "abcdefghijklmn",
        "abcdefghijklmno",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, display)| {
        let kind = if i < 2 {
            gio::FileType::Directory
        } else {
            gio::FileType::Regular
        };
        let flags = Flags::new(kind, false, false, false);
        Entry {
            filename: if display == "tie" {
                Filename::with_display_name(format!("raw-{i}").into(), display.into(), flags)
            } else {
                Filename::ordinary(display.into(), flags)
            },
        }
    })
    .collect();
    for descending in [false, true] {
        let order = SortOrder {
            key: SortKey::Name,
            descending,
        };
        let mut expected = rows.clone();
        expected.sort_by(|a, b| order.compare_names(a.sort_key(), b.sort_key()));
        for split in 0..expected.len() {
            let mut actual = expected.clone();
            actual[split..].reverse();
            order.sort_names(&mut actual);
            assert_eq!(actual, expected, "reversed suffix at {split}");
        }
        // Includes an append, a misplaced range within the list, and
        // interleaved runs that must fall back to the general sorter.
        for mask in 0..1 << rows.len() {
            let (mut first, second): (Vec<_>, Vec<_>) = expected
                .iter()
                .enumerate()
                .partition(|(i, _)| mask & (1 << i) != 0);
            first.extend(second);
            let mut actual: Vec<_> = first.into_iter().map(|(_, row)| row.clone()).collect();
            order.sort_names(&mut actual);
            assert_eq!(
                actual, expected,
                "partition {mask:b}, descending={descending}"
            );
        }
    }
}

#[test]
#[ignore = "creates a real 100,000-file directory to verify the default lazy scan"]
fn name_sort_100000_files_uses_no_sort_metadata() {
    let root = Fixture::new();
    for i in 0..100_000 {
        fs::File::create(root.0.join(format!("file-{i:06}"))).unwrap();
    }
    SORT_QUERIES.set(0);
    let order = SortOrder::default();
    let cancel = gio::Cancellable::new();
    let folder = root.file();
    let (entries, values) = scan_sorted(&folder, order, &cancel).unwrap();
    assert_eq!(entries.len(), 100_000);
    assert_eq!(entries[0].display_name(), "file-000000");
    assert_eq!(entries[99_999].display_name(), "file-099999");
    assert!(matches!(values, SortValues::Names));
    let (reversed, _) = resort(
        &folder,
        &entries,
        order,
        &values,
        order.activate(SortKey::Name),
        &cancel,
    )
    .unwrap();
    assert_eq!(reversed[0].display_name(), "file-099999");
    assert_eq!(SORT_QUERIES.get(), 0);
}

#[test]
fn cached_reversal_keeps_groups_ties_raw_names_and_missing_rows() {
    let mut data = Vec::new();
    for kind in [gio::FileType::Regular, gio::FileType::Directory] {
        for (i, label) in ["z", "tie", "a", "tie", "missing"].into_iter().enumerate() {
            data.push(Entry {
                filename: Filename::with_display_name(
                    format!("raw-{i}").into(),
                    label.to_owned(),
                    Flags::new(kind, false, false, false),
                ),
            });
        }
    }
    let cancel = gio::Cancellable::new();
    for key in [SortKey::Name, SortKey::Size, SortKey::Modified] {
        let mut rows = data.clone();
        let mut values = SortValues::with_capacity(key, rows.len());
        for i in 0..rows.len() {
            values.push([Some((3, 0)), Some((2, 0)), None, Some((2, 0)), None][i % 5]);
        }
        for descending in [false, true] {
            let order = SortOrder { key, descending };
            values.arrange(&mut rows, order, &cancel).unwrap();
            let (actual, actual_values) = values.reversed(&rows, key, &cancel).unwrap();
            let mut expected = rows.clone();
            let mut expected_values = values.clone();
            expected_values
                .arrange(&mut expected, order.activate(key), &cancel)
                .unwrap();
            assert_eq!(actual, expected);
            assert!((0..rows.len()).all(|i| actual_values.get(i) == expected_values.get(i)));
        }
    }
}

#[test]
fn modified_keys_promote_losslessly_at_both_range_limits() {
    let seconds_limit = 1_i64 << (63 - NANOS_BITS);
    for extreme in [i64::MIN, -seconds_limit - 1, seconds_limit, i64::MAX] {
        let ordinary = [
            None,
            Some((-seconds_limit, 999_999_999)),
            Some((-1, 0)),
            Some((0, 0)),
            Some((seconds_limit - 1, 999_999_999)),
        ];
        let mut keys = SortValues::with_capacity(SortKey::Modified, ordinary.len() + 2);
        for v in ordinary {
            keys.push(v);
        }
        let SortValues::Modified(packed) = &keys else {
            panic!("expected packed dates")
        };
        assert_eq!(size_of_val(packed.as_slice()), ordinary.len() * 8);
        keys.push(Some((extreme, 987_654_321)));
        keys.push(None);
        assert!(matches!(keys, SortValues::WideModified(_)));
        for (i, v) in ordinary
            .into_iter()
            .chain([Some((extreme, 987_654_321)), None])
            .enumerate()
        {
            assert_eq!(keys.get(i), v);
        }
    }
}

#[test]
fn trash_uses_deletion_time_even_when_modification_order_is_reversed() {
    let key = SortKey::Deleted;
    let mut values = SortValues::with_capacity(key, 3);
    let mut entries = Vec::new();
    for (name, deleted, modified) in [
        ("missing", None, 1000),
        ("recently-written", Some("2025-12-30T12:00:00"), 2000),
        ("old-file", Some("2026-01-01T12:00:00"), 10),
    ] {
        let info = gio::FileInfo::new();
        info.set_name(name);
        info.set_display_name(name);
        info.set_file_type(gio::FileType::Regular);
        info.set_is_symlink(false);
        info.set_is_hidden(false);
        info.set_attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED, modified);
        if let Some(date) = deleted {
            info.set_attribute_string("trash::deletion-date", date);
        }
        entries.push(Entry::from_info(&info));
        values.push(key.value_from_info(&info, gio::FileType::Regular));
    }
    let order = SortOrder::default().activate(key);
    values
        .arrange(&mut entries, order, &gio::Cancellable::new())
        .unwrap();
    assert_eq!(names(&entries), ["old-file", "recently-written", "missing"]);
    let (ascending, _) = values
        .reversed(&entries, key, &gio::Cancellable::new())
        .unwrap();
    assert_eq!(
        names(&ascending),
        ["recently-written", "old-file", "missing"]
    );
}
