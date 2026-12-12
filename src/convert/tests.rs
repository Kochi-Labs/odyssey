use super::*;
use gtk::{gdk_pixbuf::Colorspace, gio, glib};
use std::{
    os::unix::fs::symlink,
    time::{Duration, Instant},
};

const PNG: Encoder = ENCODERS[0];

fn jpeg(path: &Path) -> Vec<u8> {
    let image = Pixbuf::new(Colorspace::Rgb, false, 8, 23, 17).unwrap();
    image.fill(0xff0000ff);
    let mut bytes = image.save_to_bufferv("jpeg", &[]).unwrap();
    // EXIF orientation 6 means rotate 90 degrees clockwise for display.
    let exif = b"\xff\xe1\x00\x22Exif\x00\x00II*\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00";
    bytes.splice(2..2, exif.iter().copied());
    fs::write(path, &bytes).unwrap();
    bytes
}

fn check_png(path: &Path) {
    let bytes = fs::read(path).unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let image = Pixbuf::from_read(io::Cursor::new(bytes)).unwrap();
    assert_eq!((image.width(), image.height()), (17, 23));
    assert!(image.read_pixel_bytes()[0] > 240);
}

#[test]
fn conversion_uses_file_contents_preserves_orientation_and_keeps_the_source() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("wrong.png");
    let original = jpeg(&file);
    let source = Source::open(file.clone()).unwrap();
    let path = PNG.suggested(&file);
    assert_eq!(path, fixture.path().join("wrong-converted.png"));
    let target = source
        .destination("wrong-converted.png".into(), PNG)
        .unwrap();
    source
        .convert(&target, false, &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    check_png(&path);
    assert_eq!(fs::read(&file).unwrap(), original);
    fs::rename(path, fixture.path().join("wrong.jpg")).unwrap();
    assert!(Source::open(fixture.path().join("wrong.jpg")).is_err());
    for name in ["", "../other.png", "wrong.png", "wrong.jpeg", "x.png/"] {
        assert!(source.destination(name.into(), PNG).is_err());
    }
}

#[test]
fn oversized_corrupt_cancelled_and_failed_writes_leave_no_output() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("photo.jpg");
    let original = jpeg(&file);
    let mut oversized = original.clone();
    let frame = oversized
        .windows(2)
        .position(|marker| marker == [0xff, 0xc0])
        .unwrap();
    oversized[frame + 5..frame + 9].copy_from_slice(&[0xff; 4]);
    for bytes in [&oversized[..], &original[..original.len() / 2]] {
        fs::write(&file, bytes).unwrap();
        let source = Source::open(file.clone()).unwrap();
        let target = source.destination("photo.png".into(), PNG).unwrap();
        assert!(
            source
                .convert(&target, true, &AtomicBool::new(false), &mut |_, _| {})
                .is_err()
        );
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
    File::create(&file)
        .unwrap()
        .set_len(IMAGE_BYTES + 1)
        .unwrap();
    assert!(Source::open(file.clone()).is_err());
    fs::write(&file, &original).unwrap();
    let source = Source::open(file.clone()).unwrap();
    let target = source.destination("photo.png".into(), PNG).unwrap();
    let stop = AtomicBool::new(false);
    let result = source.convert(&target, true, &stop, &mut |_, _| {
        stop.store(true, Ordering::Relaxed)
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);

    // SAFETY: geteuid has no preconditions. Root bypasses directory permissions.
    if unsafe { libc::geteuid() } != 0 {
        fs::set_permissions(fixture.path(), Permissions::from_mode(0o500)).unwrap();
        let result = source.convert(&target, true, &AtomicBool::new(false), &mut |_, _| {});
        fs::set_permissions(fixture.path(), Permissions::from_mode(0o700)).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }
    assert_eq!(fs::read(&file).unwrap(), original);
    assert_eq!(fixture.path().read_dir().unwrap().count(), 1);
}

#[test]
fn overwrite_is_limited_to_the_reviewed_file_and_retirement_rechecks_the_original() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("photo.jpg");
    let output = fixture.path().join("photo.png");
    let original = jpeg(&file);
    let source = Source::open(file.clone()).unwrap();
    let target = || source.destination("photo.png".into(), PNG).unwrap();
    let convert = |destination: &Destination| {
        source.convert(destination, false, &AtomicBool::new(false), &mut |_, _| {})
    };
    let absent = target();
    assert!(absent.existing.is_none());
    fs::write(&output, b"existing").unwrap();
    assert_eq!(
        convert(&absent).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&output).unwrap(), b"existing");
    let reviewed = target();
    assert!(reviewed.existing.is_some());
    fs::remove_file(&output).unwrap();
    symlink(&file, &output).unwrap();
    assert!(source.destination("photo.png".into(), PNG).is_err());
    assert!(convert(&reviewed).is_err());
    assert_eq!(fs::read_link(&output).unwrap(), file);
    fs::remove_file(&output).unwrap();
    fs::write(&output, b"replacement").unwrap();
    assert!(convert(&reviewed).is_err());
    assert_eq!(fs::read(&output).unwrap(), b"replacement");
    convert(&target()).unwrap();
    check_png(&output);

    let validated = fs::metadata(&output).unwrap();
    assert_eq!(
        source
            .retire(&output, &validated, &AtomicBool::new(true))
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(fs::read(&file).unwrap(), original);
    let moved = fixture.path().join("moved.jpg");
    fs::rename(&file, &moved).unwrap();
    fs::write(&file, b"other image").unwrap();
    assert!(
        source
            .retire(&output, &validated, &AtomicBool::new(false))
            .is_err()
    );
    assert_eq!(fs::read(file).unwrap(), b"other image");
    assert_eq!(fs::read(moved).unwrap(), original);
    check_png(&output);
}

#[test]
fn moving_the_staging_directory_does_not_redirect_writes_or_cleanup() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("photo.jpg");
    let original = jpeg(&file);
    let source = Source::open(file.clone()).unwrap();
    let target = source.destination("photo.png".into(), PNG).unwrap();
    let displaced = fixture.path().join("moved");
    let mut sentinel = None;
    source
        .convert(&target, false, &AtomicBool::new(false), &mut |_, _| {
            if sentinel.is_some() {
                return;
            }
            let stage = fixture
                .path()
                .read_dir()
                .unwrap()
                .flatten()
                .find(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".odyssey-convert-")
                })
                .unwrap()
                .path();
            fs::rename(&stage, &displaced).unwrap();
            fs::create_dir(&stage).unwrap();
            let marker = stage.join("other file");
            fs::write(&marker, b"untouched").unwrap();
            sentinel = Some(marker);
        })
        .unwrap();
    assert_eq!(fs::read(sentinel.unwrap()).unwrap(), b"untouched");
    assert_eq!(displaced.read_dir().unwrap().count(), 0);
    assert_eq!(fs::read(&file).unwrap(), original);
    check_png(&fixture.path().join("photo.png"));
}

#[track_caller]
fn wait_for(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(
            Instant::now() < end,
            "timed out waiting for image conversion"
        );
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[ignore = "requires an isolated GTK display and desktop Trash"]
fn conversion_dialog_uses_background_jobs_and_separate_overwrite_and_replace_decisions() {
    crate::tests::in_private_trash_session(
        "convert::tests::conversion_dialog_uses_background_jobs_and_separate_overwrite_and_replace_decisions",
        |home| {
            let dir = home.join("photos");
            fs::create_dir(&dir).unwrap();
            let file = dir.join("photo.jpg");
            let output = dir.join("photo.png");
            let bytes = jpeg(&file);
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ConvertTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let directory = crate::Directory::for_folder(&gio::File::for_path(&dir));
            let jobs = crate::jobs::Jobs::default();
            let list = gtk::ListView::new(
                Some(directory.selection_model()),
                None::<gtk::ListItemFactory>,
            );
            let window = gtk::ApplicationWindow::builder()
                .application(&app)
                .child(&list)
                .build();
            install(&list, &directory, &jobs);
            window.present();
            wait_for(|| directory.n_items() == 1);
            directory.selection_model().select_item(0, true);
            let dialog = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.title().as_deref() == Some("Convert JPEG to PNG") && d.is_mapped())
            };
            let confirm = |label: &str| {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                    .find(|d| d.text().as_deref() == Some(label) && d.is_mapped())
            };
            list.activate_action("convert.png", None).unwrap();
            wait_for(|| dialog().is_some());
            let copy = dialog().unwrap();
            assert_eq!(
                copy.default_widget(),
                copy.widget_for_response(gtk::ResponseType::Accept)
            );
            copy.response(gtk::ResponseType::Accept);
            wait_for(|| jobs.is_idle() && output.exists());
            check_png(&output);
            assert_eq!(fs::read(&file).unwrap(), bytes);
            fs::write(&output, b"existing").unwrap();
            list.activate_action("convert.png", None).unwrap();
            wait_for(|| dialog().is_some());
            dialog().unwrap().response(gtk::ResponseType::Apply);
            let overwrite = "Overwrite this existing file?";
            wait_for(|| confirm(overwrite).is_some());
            confirm(overwrite)
                .unwrap()
                .response(gtk::ResponseType::Apply);
            wait_for(|| confirm(overwrite).is_none() && dialog().is_some());
            dialog().unwrap().response(gtk::ResponseType::Cancel);
            wait_for(|| dialog().is_none());
            assert_eq!(jobs.snapshots().len(), 1);
            assert_eq!(fs::read(&output).unwrap(), b"existing");
            list.activate_action("convert.png", None).unwrap();
            wait_for(|| dialog().is_some());
            dialog().unwrap().response(gtk::ResponseType::Apply);
            wait_for(|| confirm(overwrite).is_some());
            confirm(overwrite)
                .unwrap()
                .response(gtk::ResponseType::Accept);
            let replace = "Replace the original image?";
            wait_for(|| confirm(replace).is_some());
            assert_eq!(fs::read(&output).unwrap(), b"existing");
            assert_eq!(fs::read(&file).unwrap(), bytes);
            confirm(replace)
                .unwrap()
                .response(gtk::ResponseType::Accept);
            wait_for(|| jobs.snapshots().len() == 2 && jobs.is_idle());
            assert!(
                jobs.snapshots()
                    .iter()
                    .all(|job| job.completed == 1 && job.failed == 0)
            );
            assert!(!file.exists());
            check_png(&output);
            window.close();
        },
    );
}
