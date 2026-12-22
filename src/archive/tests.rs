use super::extract::Space;
use super::*;
use std::fs;
use zip::{ZipWriter, write::SimpleFileOptions};

#[test]
fn nested_round_trip_collision_and_cancel_are_atomic() {
    for suffix in ["zip", "tar", "tar.gz", "tgz", "tar.xz", "7z"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let folder = root.join("Bücher");
        fs::create_dir_all(folder.join("空")).unwrap();
        fs::write(folder.join("π.md"), [42; 4096]).unwrap();
        let output = root.join(format!("books.{suffix}"));
        let destination = root.join("unpacked");
        let cancel = AtomicBool::new(false);
        let mut progress = |_, _| {};
        let mut t = Transfer {
            creation: None,
            reviewed: None,
            cancel: &cancel,
            progress: &mut progress,
            buffer: vec![0; 64],
        };
        let create = |t: &mut Transfer<'_>| compress(std::iter::once(folder.clone()), &output, t);
        create(&mut t).unwrap();
        assert_eq!(
            create(&mut t).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let bytes = fs::read(&output).unwrap();
        match suffix {
            "zip" => assert!(bytes.starts_with(b"PK")),
            "tar" => assert_eq!(&bytes[257..262], b"ustar"),
            "tar.xz" => assert!(bytes.starts_with(b"\xfd7zXZ\0")),
            "7z" => assert!(bytes.starts_with(b"7z\xbc\xaf\x27\x1c")),
            _ => assert!(bytes.starts_with(&[0x1f, 0x8b])),
        }
        extract(&output, &destination, &mut t).unwrap();
        assert!(destination.join("Bücher/空").is_dir());
        assert_eq!(
            fs::read(destination.join("Bücher/π.md")).unwrap(),
            [42; 4096]
        );
        fs::write(destination.join("Bücher/π.md"), "keep").unwrap();
        assert!(extract(&output, &destination, &mut t).is_err());
        assert_eq!(fs::read(destination.join("Bücher/π.md")).unwrap(), b"keep");
        let mut stop = |_, _| cancel.store(true, Ordering::Relaxed);
        t.progress = &mut stop;
        let target = root.join("cancelled");
        assert_eq!(
            extract(&output, &target, &mut t).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(!target.exists());
        assert_eq!(fs::read_dir(root).unwrap().count(), 3);
        cancel.store(false, Ordering::Relaxed);
        let interrupted = root.join(format!("partial.{suffix}"));
        assert_eq!(
            compress(std::iter::once(folder.clone()), &interrupted, &mut t)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert!(!interrupted.exists());
        assert_eq!(fs::read_dir(root).unwrap().count(), 3);
    }
}

#[test]
fn corrupt_zip_traversal_and_links_leave_no_output() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("input.zip");
    let output = root.path().join("out");
    let mut t = Transfer {
        creation: None,
        reviewed: None,
        cancel: &AtomicBool::new(false),
        progress: &mut |_, _| {},
        buffer: vec![0; 128],
    };
    fs::write(&source, b"bad zip").unwrap();
    assert!(extract(&source, &output, &mut t).is_err());
    for bad in [
        "/absolute",
        "../escape",
        "sub/../x",
        "C:/bad",
        r"..\bad",
        "link",
    ] {
        let mut writer = ZipWriter::new(File::create(&source).unwrap());
        writer
            .start_file("ok", SimpleFileOptions::default())
            .unwrap();
        if bad == "link" {
            writer
                .add_symlink("link", "../escape", SimpleFileOptions::default())
                .unwrap();
        } else {
            writer
                .start_file(bad, SimpleFileOptions::default())
                .unwrap();
        }
        writer.finish().unwrap();
        assert!(extract(&source, &output, &mut t).is_err(), "{bad}");
        assert!(!output.exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

#[test]
fn chooser_routes_by_final_suffix_and_keeps_stem_bytes() {
    for (name, kind) in [
        ("a.b.zip", Format::Zip),
        ("a.b.TAR", Format::Tar),
        ("a.b.Tar.Gz", Format::TarGz),
        ("a.b.TGZ", Format::TarGz),
    ] {
        let path = PathBuf::from(name);
        assert_eq!(Format::of(&path).unwrap(), kind);
        assert_eq!(archive_name(path.clone()).unwrap(), path);
        assert_eq!(folder_name(&path).unwrap(), OsStr::new("a.b"));
    }
    assert_eq!(
        archive_name("archive".into()).unwrap(),
        Path::new("archive.zip")
    );
    for name in ["a.b.rar", "a.b.7z.001", "a.b.tar.zst"] {
        assert!(archive_name(name.into()).is_err());
        assert_eq!(folder_name(Path::new(name)).unwrap(), OsStr::new("a.b"));
    }
    for bad in [".tgz", "..zip", "...tar.gz", "what.unknown"] {
        assert!(folder_name(Path::new(bad)).is_err(), "{bad}");
    }
    let raw = OsStr::from_bytes(b"raw-\xff.tgz");
    assert_eq!(
        folder_name(Path::new(raw)).unwrap(),
        OsStr::from_bytes(b"raw-\xff")
    );
}

fn idle(progress: &mut dyn FnMut(u64, u64)) -> Transfer<'_> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Transfer {
        creation: None,
        reviewed: None,
        cancel: &CANCEL,
        progress,
        buffer: vec![0; 128],
    }
}

#[test]
fn tar_rejects_unsafe_or_incomplete_archives_without_publishing() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("bad.tar");
    let output = temp.path().join("out");
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    for (name, kind) in [
        ("../outside", tar::EntryType::Regular),
        ("/absolute", tar::EntryType::Regular),
        (r"..\outside", tar::EntryType::Regular),
        ("alias", tar::EntryType::Symlink),
        ("hard", tar::EntryType::Link),
        ("fifo", tar::EntryType::Fifo),
        ("a", tar::EntryType::Regular),
    ] {
        let mut archive = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(0);
        archive.append_data(&mut header, "a", io::empty()).unwrap();
        header.set_entry_type(kind);
        let field = &mut header.as_mut_bytes()[..100];
        field.fill(0);
        field[..name.len()].copy_from_slice(name.as_bytes());
        header.set_cksum();
        archive.append(&header, io::empty()).unwrap();
        fs::write(&source, archive.into_inner().unwrap()).unwrap();
        assert!(extract(&source, &output, &mut t).is_err(), "{name}");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
    for bytes in [&b""[..], &[0; 511], &[0; 512]] {
        fs::write(&source, bytes).unwrap();
        assert!(extract(&source, &output, &mut t).is_err());
        assert!(!output.exists());
    }
}

#[test]
fn tar_gzip_checks_the_trailer_and_preserves_non_utf8_and_long_names() {
    let tmp = tempfile::tempdir().unwrap();
    let name = OsStr::from_bytes(b"raw-\xff");
    let folder = tmp.path().join(name);
    fs::create_dir(&folder).unwrap();
    let long = "x".repeat(180);
    fs::write(folder.join(&long), b"data").unwrap();
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    let source = tmp.path().join("test.tar.gz");
    compress(std::iter::once(folder), &source, &mut t).unwrap();
    let output = tmp.path().join("out");
    extract(&source, &output, &mut t).unwrap();
    assert_eq!(fs::read(output.join(name).join(long)).unwrap(), b"data");
    let mut bytes = fs::read(&source).unwrap();
    let last = bytes.len() - 8;
    bytes[last] ^= 1;
    fs::write(&source, bytes).unwrap();
    let dest = tmp.path().join("broken");
    assert!(extract(&source, &dest, &mut t).is_err());
    assert!(!dest.exists());
}

#[test]
fn links_and_recursive_output_are_rejected_in_every_format() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("folder");
    fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink("/", dir.join("link")).unwrap();
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    for suffix in ["zip", "tar", "tar.gz"] {
        for place in [tmp.path(), &dir] {
            let out = place.join(format!("unsafe.{suffix}"));
            assert!(compress(std::iter::once(dir.clone()), &out, &mut t).is_err());
            assert!(!out.exists());
        }
    }
}

#[test]
fn output_budget_does_not_wrap_or_allow_partial_writes() {
    let mut budget = Space(Some(12));
    budget.reserve(7).unwrap();
    assert!(budget.reserve(6).is_err());
    assert!(budget.reserve(u64::MAX).is_err());
    budget.reserve(5).unwrap();
}

#[test]
fn dot_prefixed_tar_members_are_relative_to_the_new_folder() {
    use flate2::{Compression, write::GzEncoder};
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("nested.tgz");
    let output = root.path().join("unpacked");
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    for bad in [true, false] {
        let mut tar = tar::Builder::new(GzEncoder::new(
            File::create(&source).unwrap(),
            Compression::fast(),
        ));
        for (name, dir) in [
            ("./", true),
            ("./nested/", true),
            ("./nested/file", false),
            (if bad { "./../outside" } else { "./file" }, false),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(if dir {
                tar::EntryType::Directory
            } else {
                tar::EntryType::Regular
            });
            let bytes = if dir { &b""[..] } else { &b"ok"[..] };
            header.set_size(bytes.len() as u64);
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            header.set_cksum();
            tar.append(&header, bytes).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        if bad {
            assert!(extract(&source, &output, &mut t).is_err());
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        } else {
            extract(&source, &output, &mut t).unwrap();
            assert_eq!(fs::read(output.join("nested/file")).unwrap(), b"ok");
            assert_eq!(fs::read(output.join("file")).unwrap(), b"ok");
        }
    }
}

#[test]
fn overlapping_zip_and_large_tar_metadata_leave_no_output() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("overlap.zip");
    let output = root.path().join("unpacked");
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    let mut zip = ZipWriter::new(File::create(&source).unwrap());
    zip.start_file("payload", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"test").unwrap();
    zip.shallow_copy_file("payload", "alias").unwrap();
    zip.finish().unwrap();
    let message = extract(&source, &output, &mut t).unwrap_err().to_string();
    assert!(message.contains("overlap"), "{message}");
    assert!(!output.exists());
    let source = root.path().join("huge.tar");
    let mut archive = tar::Builder::new(File::create(&source).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::GNULongName);
    header.set_size(1024 * 1024);
    header.set_cksum();
    archive
        .append(&header, io::repeat(0).take(1024 * 1024))
        .unwrap();
    archive.finish().unwrap();
    let message = extract(&source, &output, &mut t).unwrap_err().to_string();
    assert!(message.contains("metadata"), "{message}");
    assert!(!output.exists());
}

#[test]
fn archive_jobs_stay_in_the_selected_folder_when_a_parent_link_moves() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let original = tmp.path().join("chosen");
    let replacement = tmp.path().join("other");
    let link = tmp.path().join("current");
    fs::create_dir(&original).unwrap();
    fs::create_dir(&replacement).unwrap();
    let input = tmp.path().join("input");
    fs::write(&input, b"original").unwrap();
    let mut redirect = |_, _| {
        fs::remove_file(&link).unwrap();
        symlink(&replacement, &link).unwrap();
    };
    let mut t = idle(&mut redirect);
    symlink(&original, &link).unwrap();
    compress(std::iter::once(input), &link.join("archive.zip"), &mut t).unwrap();
    fs::remove_file(&link).unwrap();
    symlink(&original, &link).unwrap();
    extract(&original.join("archive.zip"), &link.join("files"), &mut t).unwrap();
    assert_eq!(fs::read(original.join("files/input")).unwrap(), b"original");
    assert_eq!(fs::read_dir(&original).unwrap().count(), 2);
    assert_eq!(fs::read_dir(&replacement).unwrap().count(), 0);
}

#[test]
fn zip_rejects_duplicate_names_and_mismatched_local_headers() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("ambiguous.zip");
    let output = root.path().join("out");
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
    for (name, content) in [("one.txt", b"A"), ("two.txt", b"B")] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content).unwrap();
    }
    let original = zip.finish().unwrap().into_inner();
    let offsets: Vec<_> = original
        .windows(7)
        .enumerate()
        .filter_map(|(i, w)| (w == b"two.txt").then_some(i))
        .collect();
    assert_eq!(offsets.len(), 2);
    // Patching both copies creates two entries for one path. Patching only
    // the local header creates a name disagreement with the central directory.
    for count in [2, 1] {
        let mut data = original.clone();
        for &offset in &offsets[..count] {
            data[offset..offset + 7].copy_from_slice(b"one.txt");
        }
        fs::write(&source, data).unwrap();
        assert!(
            extract(&source, &output, &mut t).is_err(),
            "patched {count} names"
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

#[test]
fn tar_rejects_pax_sparse_files_instead_of_writing_only_the_packed_bytes() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("sparse.tar");
    let output = root.path().join("out");
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    let mut tar = tar::Builder::new(File::create(&source).unwrap());
    tar.append_pax_extensions([
        ("GNU.sparse.map", b"512,3".as_slice()),
        ("GNU.sparse.size", b"515"),
    ])
    .unwrap();
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(3);
    tar.append_data(&mut header, "packed", b"abc".as_slice())
        .unwrap();
    tar.finish().unwrap();
    assert!(extract(&source, &output, &mut t).is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn tar_zstd_checks_end_and_source_identity_before_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("readme");
    let tar = tmp.path().join("file.tar");
    let archive = tmp.path().join("file.tar.zst");
    let dest = tmp.path().join("out");
    fs::write(&input, b"example").unwrap();
    let mut t = Transfer {
        creation: None,
        reviewed: None,
        cancel: &AtomicBool::new(false),
        progress: &mut |_, _| {},
        buffer: Vec::new(),
    };
    compress([input].into_iter(), &tar, &mut t).unwrap();
    let data = fs::read(&tar).unwrap();
    let mut bytes = ruzstd::encoding::compress_to_vec(
        data.as_slice(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    fs::write(&archive, &bytes).unwrap();
    t.reviewed = Some(request::Version::read(&archive).unwrap());
    extract(&archive, &dest, &mut t).unwrap();
    assert_eq!(fs::read(dest.join("readme")).unwrap(), b"example");
    let bad = tmp.path().join("bad");
    fs::rename(&archive, tmp.path().join("other")).unwrap();
    fs::write(&archive, &bytes).unwrap();
    assert!(extract(&archive, &bad, &mut t).is_err());
    t.reviewed = None;
    bytes.push(1);
    fs::write(&archive, &bytes).unwrap();
    assert!(extract(&archive, &bad, &mut t).is_err());
    fs::write(&archive, &bytes[..bytes.len() - 2]).unwrap();
    assert!(extract(&archive, &bad, &mut t).is_err());
    assert!(!bad.exists());
}

#[test]
fn compression_presets_preserve_ordinary_split_named_inputs() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("raw.7z.001");
    let bytes = [42u8; 5120];
    fs::write(&file, bytes).unwrap();
    let inputs = [(file.clone(), request::Version::read(&file).unwrap())];
    assert!(request::Version::archive(&file).is_err());
    for (i, level) in [create::Level::Fast, create::Level::Balanced]
        .into_iter()
        .enumerate()
    {
        for suffix in ["zip", "7z", "tar.gz", "tar.xz"] {
            let archive = temp.path().join(format!("sample-{i}.{suffix}"));
            let mut transfer = Transfer {
                creation: Some(create::Settings {
                    sources: &inputs,
                    level,
                }),
                reviewed: None,
                cancel: &AtomicBool::new(false),
                buffer: Vec::new(),
                progress: &mut |_, _| {},
            };
            compress([file.clone()].into_iter(), &archive, &mut transfer).unwrap();
            transfer.creation = None;
            let out = temp.path().join(format!("out-{i}-{suffix}"));
            extract(&archive, &out, &mut transfer).unwrap();
            assert_eq!(fs::read(out.join("raw.7z.001")).unwrap(), bytes);
        }
    }
}

#[test]
fn read_only_suffixes_cannot_be_created_by_the_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("file");
    fs::write(&input, b"example").unwrap();
    for name in ["sample.7z.001", "sample.RAR", "sample.TAR.ZST"] {
        let destination = tmp.path().join(name);
        assert!(archive_name(destination.clone()).is_err());
        let mut transfer = Transfer {
            creation: None,
            reviewed: None,
            cancel: &AtomicBool::new(false),
            progress: &mut |_, _| {},
            buffer: Vec::new(),
        };
        let result = compress(std::iter::once(input.clone()), &destination, &mut transfer);
        assert_eq!(
            result.unwrap_err().kind(),
            io::ErrorKind::Unsupported,
            "{name}"
        );
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }
}
