use super::*;
use crate::archive::compress;
use std::{io::Write, os::unix::ffi::OsStrExt};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn idle(progress: &mut dyn FnMut(u64, u64)) -> Transfer<'_> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Transfer {
        creation: None,
        reviewed: None,
        cancel: &CANCEL,
        progress,
        buffer: Vec::new(),
    }
}

#[test]
fn selected_files_subtrees_and_preview_keep_raw_identity() {
    for suffix in ["zip", "tar", "tar.gz", "tar.xz"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let source = path.join(format!("case.{suffix}"));
        for folder in ["a", "b", "c"] {
            fs::create_dir(path.join(folder)).unwrap();
            fs::write(path.join(folder).join("report"), folder).unwrap();
        }
        fs::write(path.join("a/other"), b"omitted").unwrap();
        fs::create_dir(path.join("b/empty")).unwrap();
        let mut report = |_, _| {};
        let mut t = idle(&mut report);
        compress(
            ["a", "b", "c"].map(|folder| path.join(folder)).into_iter(),
            &source,
            &mut t,
        )
        .unwrap();
        let dest = path.join("out");
        selected(&source, &dest, &["a/report".into(), "b".into()], &mut t).unwrap();
        assert_eq!(fs::read(dest.join("a/report")).unwrap(), b"a");
        assert!(!dest.join("a/other").exists());
        assert_eq!(fs::read(dest.join("b/report")).unwrap(), b"b");
        assert!(dest.join("b/empty").is_dir());
        assert!(!dest.join("c").exists());
        assert_eq!(
            preview(&source, Path::new("c/report"), &mut t).unwrap(),
            b"c"
        );
        assert!(preview(&source, Path::new("c"), &mut t).is_err());
        let missing = path.join("missing");
        assert!(selected(&source, &missing, &[], &mut t).is_err());
        assert!(selected(&source, &missing, &["b".into(), "absent".into()], &mut t).is_err());
        assert!(!missing.exists());
        test(&source, &mut t).unwrap();
    }
}

#[test]
fn lossy_display_cannot_merge_distinct_tar_names() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("raw.tar");
    let members = [b"x\xff", b"x\xfe"].map(|b| PathBuf::from(std::ffi::OsStr::from_bytes(b)));
    for member in &members {
        fs::write(root.path().join(member), member.as_os_str().as_bytes()).unwrap();
    }
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    compress(members.iter().map(|p| root.path().join(p)), &source, &mut t).unwrap();
    let out = root.path().join("out");
    selected(&source, &out, &members[1..], &mut t).unwrap();
    assert_eq!(fs::read(out.join(&members[1])).unwrap(), b"x\xfe");
    assert!(!out.join(&members[0]).exists());
}

#[test]
fn zip_skips_unselected_payload_but_verifies_preview_tail_and_integrity() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("damaged.zip");
    let mut writer = ZipWriter::new(io::Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.start_file("sub/report", opts).unwrap();
    writer.write_all(b"wanted").unwrap();
    writer.start_file("unrelated", opts).unwrap();
    writer.write_all(&vec![0x55; PREVIEW_LIMIT + 64]).unwrap();
    writer.write_all(b"damage_here").unwrap();
    let mut data = writer.finish().unwrap().into_inner();
    fs::write(&source, &data).unwrap();
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    assert_eq!(
        preview(&source, Path::new("unrelated"), &mut t).unwrap(),
        vec![0x55; PREVIEW_LIMIT]
    );
    let last = data
        .windows(11)
        .position(|bytes| bytes == b"damage_here")
        .unwrap();
    data[last] ^= 1;
    fs::write(&source, data).unwrap();
    let dest = root.path().join("output");
    selected(&source, &dest, &["sub".into()], &mut t).unwrap();
    assert_eq!(fs::read(dest.join("sub/report")).unwrap(), b"wanted");
    assert!(test(&source, &mut t).is_err());
    assert!(preview(&source, Path::new("unrelated"), &mut t).is_err());
    assert!(visit_contents(&source, None, &mut t, |_, _, _, _| Ok(())).is_err());
}

#[test]
fn late_tar_conflicts_and_damaged_gzip_trailer_discard_selected_output() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("bad.tgz");
    let dest = root.path().join("output");
    for name in ["x", "x/child", "y"] {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for entry in ["x", name] {
            let mut header = tar::Header::new_gnu();
            header.set_size(3);
            tar.append_data(&mut header, entry, &b"abc"[..]).unwrap();
        }
        let mut data = tar.into_inner().unwrap().finish().unwrap();
        if name == "y" {
            let index = data.len() - 8;
            data[index] ^= 1;
        }
        fs::write(&source, data).unwrap();
        let mut report = |_, _| {};
        let mut t = idle(&mut report);
        assert!(selected(&source, &dest, &["x".into()], &mut t).is_err());
        assert!(test(&source, &mut t).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

#[test]
fn encrypted_archives_require_unlock_and_never_publish_on_failure() {
    use sevenz_rust2::{
        ArchiveEntry, ArchiveWriter, EncoderMethod, Password, encoder_options::AesEncoderOptions,
    };
    let root = tempfile::tempdir().unwrap();
    let secret = "tests-only";
    let member = Path::new("report");
    let bytes = b"private report";
    let source = root.path().join("locked.zip");
    let mut zip = ZipWriter::new(File::create(&source).unwrap());
    zip.start_file(
        "report",
        SimpleFileOptions::default().with_aes_encryption(zip::AesMode::Aes256, secret),
    )
    .unwrap();
    zip.write_all(bytes).unwrap();
    zip.finish().unwrap();
    let seven = root.path().join("locked.7z");
    let mut writer = ArchiveWriter::new(File::create(&seven).unwrap()).unwrap();
    writer.set_content_methods(vec![
        AesEncoderOptions::new(Password::new(secret)).into(),
        EncoderMethod::LZMA2.into(),
    ]);
    writer
        .push_archive_entry(ArchiveEntry::new_file("report"), Some(&bytes[..]))
        .unwrap();
    writer.finish().unwrap();
    let mut report = |_, _| {};
    let mut t = idle(&mut report);
    let selected_members = [member.to_owned()];
    for input in [&source, &seven] {
        let out = input.with_extension(format!(
            "{}-out",
            input.extension().unwrap().to_string_lossy()
        ));
        assert!(extract(input, &out, &mut t).is_err());
        assert!(preview_with_password(input, member, &mut t, Some("incorrect")).is_err());
        assert!(
            selected_with_password(input, &out, &selected_members, &mut t, Some("incorrect"))
                .is_err()
        );
        assert!(!out.exists());
        let password = Some(secret);
        assert_eq!(
            preview_with_password(input, member, &mut t, password).unwrap(),
            bytes
        );
        test_with_password(input, &mut t, password).unwrap();
        selected_with_password(input, &out, &selected_members, &mut t, password).unwrap();
        assert_eq!(fs::read(out.join(member)).unwrap(), bytes);
    }
    // Corrupt only the authentication tag after the ciphertext. The right
    // password and decodable bytes must never suffice to expose contents.
    let mut damaged = fs::read(&source).unwrap();
    let mut zip = ZipArchive::new(io::Cursor::new(&damaged)).unwrap();
    let file = zip.by_index_raw(0).unwrap();
    let end = (file.data_start().unwrap() + file.compressed_size()) as usize;
    drop(file);
    drop(zip);
    damaged[end - 1] ^= 1;
    fs::write(&source, damaged).unwrap();
    let out = root.path().join("invalid");
    assert!(preview_with_password(&source, member, &mut t, Some(secret)).is_err());
    assert!(
        selected_with_password(&source, &out, &selected_members, &mut t, Some(secret)).is_err()
    );
    assert!(!out.exists());
}

// Exercise a real ZIP64 central directory beyond 4 GiB without allocating
// gigabytes of storage or decoding a payload the user did not request.
#[test]
fn one_pdf_from_five_gib_zip64() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("library.zip");
    let mut zip = File::create(&source)?;
    let pdf = b"%PDF-1.7\n%%EOF\n";
    let mut zeros = crc32fast::Hasher::new();
    zeros.update(&[0; 1024]);
    for _ in 0..20 {
        zeros.combine(&zeros.clone());
    }
    let mut five = zeros.clone();
    for _ in 0..4 {
        five.combine(&zeros);
    }
    let mut central = Vec::<u8>::new();
    for (name, size, crc) in [
        (
            b"docs/report.pdf".as_slice(),
            pdf.len() as u64,
            crc32fast::hash(pdf),
        ),
        (b"other.bin", 5_u64 << 30, five.finalize()),
    ] {
        let offset = zip.stream_position()?;
        let mut fields = Vec::new();
        let mut extra = Vec::new();
        if size > u32::MAX as u64 {
            extra.extend([1, 0, 16, 0]);
            extra.extend(size.to_le_bytes());
            extra.extend(size.to_le_bytes());
        }
        let length = u32::try_from(size).unwrap_or(u32::MAX);
        fields.extend([45, 0, 0, 0, 0, 0, 0, 0, 33, 0]); // ZIP 4.5, stored
        fields.extend(crc.to_le_bytes());
        fields.extend(length.to_le_bytes());
        fields.extend(length.to_le_bytes());
        fields.extend((name.len() as u16).to_le_bytes());
        fields.extend((extra.len() as u16).to_le_bytes());
        zip.write_all(b"PK\x03\x04")?;
        zip.write_all(&fields)?;
        zip.write_all(name)?;
        zip.write_all(&extra)?;
        if extra.is_empty() {
            zip.write_all(pdf)?;
        } else {
            zip.seek(SeekFrom::Current(size as i64))?;
        }
        central.extend(b"PK\x01\x02");
        central.extend([45, 0]);
        central.extend(fields);
        central.extend([0; 10]);
        central.extend((offset as u32).to_le_bytes());
        central.extend(name);
        central.extend(extra);
    }
    let offset = zip.stream_position()?;
    zip.write_all(&central)?;
    let record = zip.stream_position()?;
    zip.write_all(b"PK\x06\x06")?;
    zip.write_all(&44u64.to_le_bytes())?;
    zip.write_all(&[45, 0, 45, 0])?;
    zip.write_all(&[0; 8])?;
    for n in [2u64, 2, central.len() as u64, offset] {
        zip.write_all(&n.to_le_bytes())?;
    }
    zip.write_all(b"PK\x06\x07")?;
    zip.write_all(&[0; 4])?;
    zip.write_all(&record.to_le_bytes())?;
    zip.write_all(&1u32.to_le_bytes())?;
    zip.write_all(b"PK\x05\x06")?;
    zip.write_all(&[0; 4])?;
    zip.write_all(&[2, 0, 2, 0])?;
    zip.write_all(&(central.len() as u32).to_le_bytes())?;
    zip.write_all(&[255, 255, 255, 255, 0, 0])?;
    drop(zip);
    let index =
        crate::archive::browse::scan_progress(&source, &AtomicBool::new(false), |_| Ok(()))?;
    let hits = index.try_children(Path::new(""), "REPORT.PDF", false)?;
    assert_eq!(hits.len(), 1);
    let output = root.path().join("out");
    selected(
        &source,
        &output,
        &[index.try_path(hits[0])?],
        &mut idle(&mut |_, _| {}),
    )?;
    assert_eq!(fs::read(output.join("docs/report.pdf"))?, pdf);
    assert!(!output.join("other.bin").exists());
    Ok(())
}
