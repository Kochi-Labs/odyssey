use super::renderer::*;
use std::{
    fs::{self, File},
    os::unix::fs::symlink,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

#[test]
fn cancelled_frame_never_enters_the_shared_cache() {
    use gtk::{gio, prelude::*};
    let key = (super::Kind::Pdf, 0, 1, 2, 3, 4, 5, 6);
    let frame = Frame {
        width: 1,
        height: 1,
        pixels: vec![255, 0, 0],
    };
    let cancellation = gio::Cancellable::new();
    cancellation.cancel();
    let error = super::cache_frame(key, frame, &cancellation).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
    super::RECENT.with_borrow(|cache| assert!(!cache.iter().any(|(id, _)| *id == key)));
}

#[test]
fn partial_helper_output_stays_within_the_capture_budget() {
    let mut buf = Vec::new();
    for _ in 0..14 {
        append_output(&mut buf, &[0; 70], 1000).unwrap();
        assert!(buf.capacity() <= 1000);
    }
    append_output(&mut buf, &[1; 20], 1000).unwrap();
    assert_eq!(buf.len(), 1000);
    assert!(append_output(&mut buf, &[2], 1000).is_err());
    assert_eq!(buf.len(), 1000);
}

#[test]
fn poster_decode_observes_cancellation_between_rows() {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 64, 128);
    encoder.set_color(png::ColorType::Rgb);
    let original = vec![37; 64 * 128 * 3];
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&original)
        .unwrap();
    let checks = std::cell::Cell::new(0);
    let cancelled = || {
        checks.set(checks.get() + 1);
        checks.get() == 3
    };
    let result = decode_bounded(
        &bytes,
        128,
        Instant::now() + Duration::from_secs(5),
        &cancelled,
    );
    assert!(matches!(result, Err(ref err) if err.kind() == std::io::ErrorKind::Interrupted));
    assert_eq!(decode(&bytes).unwrap().pixels, original);
}

#[test]
fn rejects_incomplete_oversized_and_trailing_frames() {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[255, 0, 0])
        .unwrap();
    assert_eq!(decode(&bytes).unwrap().pixels, [255, 0, 0]);
    for end in [0, 20, bytes.len() - 1] {
        assert!(decode(&bytes[..end]).is_err());
    }
    bytes.push(0);
    assert!(decode(&bytes).is_err());
    assert!(valid_size(1280, 720));
    assert!(!valid_size(4096, 4096));
    assert!(!valid_size(u32::MAX, 1));
    assert!(!valid_size(0, 1));
}

#[test]
fn selected_file_must_still_match_and_never_follow_links() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("selected.pdf");
    let other = root.path().join("replaced.pdf");
    fs::write(&path, b"sample").unwrap();
    let source = Source::new(path.clone()).unwrap();
    assert!(source.open().is_ok());
    fs::rename(&path, &other).unwrap();
    fs::write(&path, b"sample").unwrap();
    assert!(source.open().is_err());
    fs::remove_file(&path).unwrap();
    symlink(&other, &path).unwrap();
    assert!(Source::new(path).is_err());
    assert!(Source::new(root.path().to_owned()).is_err());
}

#[test]
fn bounded_output_reaps_stalled_or_failed_children_and_recovers() {
    let now = Instant::now();
    let deadline = now + Duration::from_secs(5);
    let mut sleep = Command::new("/usr/bin/sleep");
    sleep.arg("4");
    assert!(
        capture(&mut sleep, 16, deadline, &|| now.elapsed()
            > Duration::from_millis(30))
        .is_err()
    );
    assert!(now.elapsed() < Duration::from_secs(1));
    assert!(capture(&mut Command::new("/usr/bin/false"), 16, deadline, &|| false).is_err());
    assert!(capture(&mut Command::new("/usr/bin/yes"), 16, deadline, &|| false).is_err());
    let mut command = Command::new("/usr/bin/printf");
    command.arg("next");
    assert_eq!(
        capture(&mut command, 4, deadline, &|| false).unwrap(),
        b"next"
    );
}

fn native_fixtures_enabled() -> bool {
    if std::env::var("ODYSSEY_TEST_BWRAP").as_deref() == Ok("1") {
        return true;
    }
    eprintln!("Skipped native preview fixture. Set ODYSSEY_TEST_BWRAP=1 to require it.");
    false
}

#[test]
#[ignore = "requires ODYSSEY_TEST_BWRAP=1, native bubblewrap namespaces, poppler-utils and FFmpeg"]
fn isolated_pdf_and_video_are_bounded_and_seekable() {
    if !native_fixtures_enabled() {
        return;
    }
    // A valid frame may beat the optional 350 ms metadata budget. Still
    // require the native tool to read the exact page count or duration.
    let check_total = |source: &Source, request, total: Option<u32>| {
        let total = total.unwrap_or_else(|| {
            probe(
                &source.open().unwrap(),
                request,
                Instant::now() + Duration::from_secs(5),
                &|| false,
            )
            .unwrap()
        });
        assert_eq!(total, 2);
    };
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("pages.pdf");
    pdf_fixture(&path);
    let source = Source::new(path.clone()).unwrap();
    let small = source.thumbnail(super::Kind::Pdf, &|| false).unwrap();
    assert_eq!((small.width, small.height), (128, 64));
    assert_eq!(&small.pixels[..3], &[255, 0, 0]);
    assert!(
        matches!(source.thumbnail(super::Kind::Pdf,&||true),Err(e) if e.kind()==std::io::ErrorKind::Interrupted)
    );
    let first = source.render(Request::Page(1), &|| false).unwrap();
    check_total(&source, Request::Page(1), first.total);
    assert!(first.frame.width > first.frame.height);
    assert_eq!(&first.frame.pixels[..3], &[255, 0, 0]);
    let last = source.render(Request::Page(2), &|| false).unwrap();
    assert!(last.frame.height > last.frame.width);
    assert_eq!(&last.frame.pixels[..3], &[0, 0, 255]);
    assert!(source.render(Request::Page(3), &|| false).is_err());
    fs::write(&path, b"damaged").unwrap();
    assert!(
        Source::new(path)
            .unwrap()
            .render(Request::Page(1), &|| false)
            .is_err()
    );

    let path = root.path().join("sample.avi");
    assert!(
        Command::new("/usr/bin/ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x90:rate=2:duration=2",
                "-threads",
                "1",
                "-c:v",
                "rawvideo",
                "-pix_fmt",
                "bgr24"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let source = Source::new(path).unwrap();
    let small = source.thumbnail(super::Kind::Video, &|| false).unwrap();
    assert_eq!((small.width, small.height), (128, 72));
    assert!(small.pixels.contains(&255));
    let first = source.render(Request::Poster(0), &|| false).unwrap();
    check_total(&source, Request::Poster(0), first.total);
    let second = source.render(Request::Poster(1), &|| false).unwrap();
    assert_ne!(first.frame.pixels, second.frame.pixels);
    let mut initial = Vec::new();
    let mut changed = false;
    let muted = std::sync::atomic::AtomicU8::new(0);
    let frames = super::playback::stream(&source, 0, &|| false, &muted, |tick, frame, sound| {
        assert!(!sound);
        assert_eq!(frame.pixels.len(), 640 * 360 * 3);
        if tick == 0 {
            initial = frame.pixels;
        } else if tick >= 15 {
            changed |= initial != frame.pixels;
        }
    })
    .unwrap();
    // Decoder output is fixed. Late presentation frames can be dropped.
    assert_eq!(frames, 30);
    assert!(changed);
    let stop = std::cell::Cell::new(None);
    assert!(
        super::playback::stream(
            &source,
            15,
            &|| stop.get().is_some(),
            &muted,
            |tick, _, _| {
                assert_eq!(tick, 15);
                stop.set(Some(Instant::now()));
            }
        )
        .is_err()
    );
    assert!(stop.get().unwrap().elapsed() < Duration::from_secs(1));
}

#[test]
#[ignore = "requires ODYSSEY_TEST_BWRAP=1, bubblewrap and FFmpeg"]
fn poster_skips_black_opening_frame() {
    if !native_fixtures_enabled() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("black-intro.avi");
    assert!(Command::new("/usr/bin/ffmpeg")
        .args(["-v","error","-f","lavfi","-i",
        "color=black:size=160x90:rate=2:duration=1[black];color=red:size=160x90:rate=2:duration=1[red];[black][red]concat=n=2:v=1:a=0",
        "-threads","1","-c:v","rawvideo","-pix_fmt","bgr24"])
        .arg(&path).status().unwrap().success());
    let frame = Source::new(path)
        .unwrap()
        .thumbnail(super::Kind::Video, &|| false)
        .unwrap();
    assert!(
        frame
            .pixels
            .as_chunks::<3>()
            .0
            .iter()
            .any(|p| p[0] > 200 && p[1] < 40 && p[2] < 40)
    );
}

#[test]
#[ignore = "requires ODYSSEY_TEST_WORD=1, bubblewrap, LibreOffice Writer and pdftocairo"]
fn isolated_word_first_page_contains_the_source_text() {
    use std::io::Write;
    if std::env::var("ODYSSEY_TEST_WORD").as_deref() != Ok("1") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("letter.docx");
    let mut doc = zip::ZipWriter::new(File::create(&path).unwrap());
    for (name, data) in [
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/document.xml",
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:rPr><w:color w:val="FF0000"/><w:sz w:val="120"/></w:rPr><w:t>ODYSSEY</w:t></w:r></w:p></w:body></w:document>"#,
        ),
    ] {
        doc.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        doc.write_all(data.as_bytes()).unwrap();
    }
    drop(doc.finish().unwrap());
    let kind = super::Kind::from_mime(&gtk::gio::content_type_guess(Some(&path), None).0).unwrap();
    let small = Source::new(path)
        .unwrap()
        .thumbnail(kind, &|| false)
        .unwrap();
    assert_eq!(small.height, 128);
    assert!(small.width < small.height);
    assert!(
        small
            .pixels
            .as_chunks::<3>()
            .0
            .iter()
            .any(|c| c[0] > 200 && c[1] < 150 && c[2] < 150)
    );
}

#[test]
fn document_candidates_keep_their_format_and_reject_oversized_word_files() {
    use super::Kind;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("letter.doc");
    let kind = Kind::from_mime(&gtk::gio::content_type_guess(Some(&path), None).0).unwrap();
    assert!(matches!(kind, Kind::Word("/input.doc")));
    assert!(Kind::from_mime("text/plain").is_none());
    File::create(&path)
        .unwrap()
        .set_len((32 << 20) + 1)
        .unwrap();
    assert!(
        matches!(Source::new(path).unwrap().thumbnail(kind,&||false),Err(e) if e.kind()==std::io::ErrorKind::FileTooLarge)
    );
}

#[test]
#[ignore = "requires ODYSSEY_TEST_BWRAP=1, bubblewrap and pdftocairo"]
fn cached_pdfs_and_cancelled_requests_do_not_wait_for_other_renderers() {
    if !native_fixtures_enabled() {
        return;
    }
    use gtk::{gio, glib, prelude::*};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cached.pdf");
    pdf_fixture(&path);
    let preview =
        |cancel| super::thumbnail(path.clone(), super::Kind::Pdf, cancel, super::disk::epoch());
    glib::MainContext::new().block_on(async {
        let first = preview(gio::Cancellable::new()).await.unwrap();
        let _busy = super::RENDER.lock().await;
        let second =
            glib::future_with_timeout(Duration::from_secs(1), preview(gio::Cancellable::new()))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(first, second);
        fs::write(&path, b"changed").unwrap();
        let token = gio::Cancellable::new();
        let cancel = token.clone();
        let task = async move {
            glib::timeout_future(Duration::from_millis(30)).await;
            cancel.cancel();
        };
        let (result, ()) = futures_util::future::join(
            glib::future_with_timeout(Duration::from_secs(1), preview(token)),
            task,
        )
        .await;
        assert_eq!(
            result.unwrap().unwrap_err().kind(),
            std::io::ErrorKind::Interrupted
        );
    });
}

// Two solid pages. The second rotates the same landscape rectangle.
fn pdf_fixture(path: &Path) {
    use std::io::Write;
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for object in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Rotate 90 /Contents 6 0 R >>",
        "<< /Length 26 >>\nstream\n1 0 0 rg 0 0 200 100 re f\nendstream",
        "<< /Length 26 >>\nstream\n0 0 1 rg 0 0 200 100 re f\nendstream",
    ] {
        offsets.push(pdf.len());
        writeln!(pdf, "{} 0 obj\n{object}\nendobj", offsets.len()).unwrap();
    }
    let xref = pdf.len();
    writeln!(pdf, "xref\n0 7\n0000000000 65535 f ").unwrap();
    for pos in offsets {
        writeln!(pdf, "{pos:010} 00000 n ").unwrap();
    }
    writeln!(
        pdf,
        "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
    .unwrap();
    File::create(path).unwrap().write_all(&pdf).unwrap();
}

#[test]
#[ignore = "requires ODYSSEY_TEST_BWRAP=1, native bubblewrap namespaces"]
fn isolated_child_cannot_reach_host_and_cancellation_releases_descendants() {
    use std::{fs::TryLockError, net::TcpListener};
    if !native_fixtures_enabled() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let selected = root.path().join("selected");
    let sentinel = root.path().join("sentinel");
    fs::write(&selected, "selected").unwrap();
    fs::write(&sentinel, "private").unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let file = File::open(&selected).unwrap();
    let probe = root.path().join("probe");
    crate::tests::compile_fixture(&probe);
    let mut child = sandbox_probe(&probe, &file).unwrap();
    child
        .arg(sentinel)
        .arg(listener.local_addr().unwrap().port().to_string());
    let locked = || match file.try_lock() {
        Ok(()) => {
            file.unlock().unwrap();
            false
        }
        Err(TryLockError::WouldBlock) => true,
        Err(err) => panic!("{err}"),
    };
    let result = capture(
        &mut child,
        32,
        Instant::now() + Duration::from_secs(3),
        &locked,
    );
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    let deadline = Instant::now() + Duration::from_secs(1);
    while locked() {
        assert!(
            Instant::now() < deadline,
            "sandbox descendant still holds the input"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn stalled_metadata_preserves_only_current_uncancelled_frames() {
    use std::{cell::Cell, io::ErrorKind};
    let path = tempfile::NamedTempFile::new().unwrap();
    let source = Source::new(path.path().to_owned()).unwrap();
    let input = source.open().unwrap();
    let frame = || {
        Ok(Frame {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3],
        })
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    let timely = source
        .finish(&input, frame(), deadline, &|| false, |_| Ok(2))
        .unwrap();
    assert_eq!(timely.total, Some(2));
    let rendered = source
        .finish(&input, frame(), deadline, &|| false, |probe_deadline| {
            assert!(probe_deadline < deadline);
            let mut stalled = Command::new("/usr/bin/sleep");
            stalled.arg("4");
            let err = capture(&mut stalled, 16, probe_deadline, &|| false).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::TimedOut);
            Err(err)
        })
        .unwrap();
    assert_eq!(rendered.frame.pixels, [1, 2, 3]);
    assert_eq!(rendered.total, None);
    let cancel = Cell::new(false);
    assert!(
        source
            .finish(&input, frame(), deadline, &|| cancel.get(), |_| {
                cancel.set(true);
                Ok(1)
            })
            .is_err()
    );
    assert!(matches!(
        source.finish(&input, frame(), deadline, &|| false, |_| {
            fs::write(path.path(), "changed")?;
            Ok(1)
        }),
        Err(RenderError::Stale)
    ));
    assert!(matches!(
        source.finish(
            &input,
            Err(ErrorKind::InvalidData.into()),
            deadline,
            &|| false,
            |_| panic!()
        ),
        Err(RenderError::Stale)
    ));
    assert!(matches!(
        source.render(Request::Page(1), &|| false),
        Err(RenderError::Stale)
    ));
}

#[test]
fn pcm_is_clocked_by_video_ticks_and_rejects_truncated_or_overdue_samples() {
    use super::audio::{BLOCK, Pcm};
    use std::io::Cursor;
    let mut data = vec![0; BLOCK];
    for sample in [i16::MAX, i16::MIN] {
        data.extend(sample.to_le_bytes().repeat(BLOCK / 2));
    }
    data.push(1);
    let mut input = Cursor::new(data);
    let mut pcm = Pcm::new(15);
    // Playback sought to second one and missed a frame. Skip its audio too.
    let block = pcm.read(&mut input, 16, 50).unwrap().unwrap();
    assert_eq!(block.len(), BLOCK);
    assert_eq!(block[..2], (i16::MAX / 2).to_le_bytes());
    assert!(pcm.read(&mut input, 16, 50).is_err());
    let block = pcm.read(&mut input, 17, 25).unwrap().unwrap();
    assert_eq!(block[..2], (i16::MIN / 4).to_le_bytes());
    assert!(pcm.read(&mut input, 18, 100).is_err());
    assert!(Pcm::new(0).read(&mut input, 100, 50).is_err());
}

#[test]
fn audio_sink_is_local_and_accepts_only_fixed_format_raw_pcm() {
    let command = super::audio::sink();
    assert_eq!(command.get_program(), "/usr/bin/pacat");
    let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
    for arg in [
        "--playback",
        "--raw",
        "--format=s16le",
        "--rate=24000",
        "--channels=1",
    ] {
        assert!(args.contains(&arg));
    }
    assert!(
        args.iter()
            .any(|a| a.starts_with("--server=unix:/run/user/") && a.ends_with("/pulse/native"))
    );
}

#[test]
fn office_conversion_errors_identify_stage_and_child_exit() {
    let failure = capture(
        &mut Command::new("/usr/bin/false"),
        16,
        Instant::now() + Duration::from_secs(1),
        &|| false,
    )
    .unwrap_err();
    assert_eq!(failure.kind(), std::io::ErrorKind::InvalidData);
    assert!(failure.to_string().contains("exit status: 1"));
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("input.pdf");
    for bytes in [b"".as_slice(), b"%PDF-1.4\n", b"private message\n%%EOF\n"] {
        fs::write(&path, bytes).unwrap();
        let failure = converted_pdf(path.clone()).unwrap_err();
        assert_eq!(failure.kind(), std::io::ErrorKind::InvalidData);
        assert!(!failure.to_string().contains("private message"));
    }
    pdf_fixture(&path);
    assert!(converted_pdf(path).is_ok());
}

#[cfg(feature = "content-index")]
pub(crate) fn benchmark_player(
    path: &Path,
    pane: &gtk::Box,
) -> (gtk::Button, std::rc::Rc<std::cell::Cell<bool>>) {
    use gtk::prelude::*;
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let display = gtk::ScrolledWindow::builder().vexpand(true).build();
    let status = gtk::Label::new(None);
    controls.append(&status);
    pane.append(&display);
    pane.append(&controls);
    let running = std::rc::Rc::new(std::cell::Cell::new(false));
    super::playback::Player {
        source: std::sync::Arc::new(Source::new(path.to_owned()).unwrap()),
        selection: gtk::gio::Cancellable::new(),
        position: Default::default(),
        duration: Default::default(),
        previous: gtk::Button::new(),
        next: gtk::Button::new(),
        running: running.clone(),
        display,
        navigation: gtk::Box::new(gtk::Orientation::Horizontal, 4),
        status,
    }
    .install(&controls);
    (controls.first_child().and_downcast().unwrap(), running)
}

#[test]
fn slides_are_recognized_for_local_first_page_previews() {
    assert!(
        super::Kind::from_mime(
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        )
        .is_some()
    );
}

#[test]
#[ignore = "requires ODYSSEY_TEST_OFFICE=1, LibreOffice Calc and Impress, Bubblewrap and Poppler"]
fn isolated_spreadsheet_and_slides_render_their_first_page() {
    if std::env::var("ODYSSEY_TEST_OFFICE").as_deref() != Ok("1") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let profile = gtk::glib::filename_to_uri(root.path().join("profile"), None).unwrap();
    // Build fresh Office fixtures from known text without checking in binaries.
    for (source, data, extension) in [
        ("sample.csv", "Odyssey,Quarter\nPreview,1234\n", "xlsx"),
        (
            "sample.fodp",
            r#"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
          xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
          xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
          xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
          office:mimetype="application/vnd.oasis.opendocument.presentation" office:version="1.2">
          <office:body><office:presentation><draw:page draw:name="Preview">
          <draw:frame svg:x="1cm" svg:y="1cm" svg:width="16cm" svg:height="5cm">
          <draw:text-box><text:p>Odyssey</text:p></draw:text-box></draw:frame>
          </draw:page></office:presentation></office:body></office:document>"#,
            "pptx",
        ),
    ] {
        let source = root.path().join(source);
        fs::write(&source, data).unwrap();
        let mut office = Command::new("/usr/bin/libreoffice");
        office
            .arg(format!("-env:UserInstallation={profile}"))
            .args(["--headless", "--norestore"]);
        if extension == "pptx" {
            office.args([
                "--infilter=OpenDocument Presentation Flat XML",
                "--convert-to",
                "pptx:Impress Office Open XML",
            ]);
        } else {
            office.args(["--convert-to", "xlsx"]);
        }
        assert!(
            office
                .arg("--outdir")
                .arg(root.path())
                .arg(&source)
                .status()
                .unwrap()
                .success()
        );
        let path = source.with_extension(extension);
        let kind =
            super::Kind::from_mime(&gtk::gio::content_type_guess(Some(&path), None).0).unwrap();
        let frame = Source::new(path)
            .unwrap()
            .thumbnail(kind, &|| false)
            .unwrap();
        assert_eq!(frame.width.max(frame.height), 128);
        assert!(
            frame.pixels.iter().any(|&v| v < 245),
            "{extension}: blank page"
        );
    }
}
