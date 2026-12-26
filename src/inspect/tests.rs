use super::*;
use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use std::{fs, os::unix::fs::symlink};

#[test]
fn properties_describe_the_link_and_preview_never_follows_it() {
    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-properties-XXXXXX")).unwrap();
    let target = root.join("file.txt");
    let link = root.join("shortcut");
    fs::write(&target, b"hello").unwrap();
    symlink("file.txt", &link).unwrap();
    let properties = |file: gio::File| {
        let info = file
            .query_info(
                DETAILS,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                gio::Cancellable::NONE,
            )
            .unwrap();
        details(&file, &info)
    };
    let file = gio::File::for_path(&target);
    let rows = properties(file.clone());
    assert!(rows.contains(&("Size", "5 bytes".into())));
    assert!(rows.contains(&("Location", file.parse_name().to_string())));
    assert!(
        rows.iter()
            .any(|(key, value)| *key == "Modified" && value != "Unavailable")
    );

    let rows = properties(gio::File::for_path(&link));
    assert!(rows.contains(&("Type", "Symbolic link".into())));
    assert!(rows.contains(&("Link target", "file.txt".into())));
    let request = gio::Cancellable::new();
    assert!(preview::read(&link, &request).is_err());
    fs::remove_file(&target).unwrap();
    assert!(
        matches!(preview::read(&target, &request), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn preview_scales_large_local_pngs_and_rejects_invalid_text_and_cancelled_reads() {
    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-preview-XXXXXX")).unwrap();
    let path = root.join("preview");
    let request = gio::Cancellable::new();
    let read = || preview::read(&path, &request);
    let thumbnail = || preview::thumbnail(&path, &request);
    assert!(matches!(thumbnail(), Err(e) if e.kind() == std::io::ErrorKind::NotFound));
    for corrupt in [&b"\x89PNG\r\n\x1a\n"[..], b"\xff\xd8\xffinvalid"] {
        fs::write(&path, corrupt).unwrap();
        assert!(thumbnail().is_err());
    }
    for bytes in [&b"invalid\xff"[..], b"binary\x00", &vec![b'a'; 65_537]] {
        fs::write(&path, bytes).unwrap();
        assert!(read().is_err());
    }
    let image = |width, height, format| {
        let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, width, height).unwrap();
        pixels.fill(0x00ff00ff);
        fs::write(&path, pixels.save_to_bufferv(format, &[]).unwrap()).unwrap();
    };
    for format in ["png", "jpeg"] {
        image(23, 17, format);
        assert!(matches!(read(), Ok(Content::Image(t)) if t.width() == 23 && t.height() == 17));
        image(512, 300, format);
        let t = thumbnail().unwrap();
        assert_eq!((t.width(), t.height()), (128, 75));
    }
    image(3000, 3000, "png");
    let thumb = thumbnail().unwrap();
    assert_eq!((thumb.width(), thumb.height()), (128, 128));
    assert!(
        matches!(read(), Ok(Content::ScaledImage(t)) if (t.width(), t.height()) == (1280, 1280))
    );
    assert!(preview::remote(&gio::File::for_path(&path), &request, false).is_err());
    fs::File::create(&path)
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    assert!(matches!(read(), Err(e) if e.to_string().contains("MiB")));
    assert!(matches!(thumbnail(), Err(e) if e.to_string().contains("MiB")));
    fs::write(&path, "valid").unwrap();
    request.cancel();
    assert!(thumbnail().is_err());
    assert!(read().is_err());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn local_large_text_stops_on_a_character_boundary_and_rejects_binary_data() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("report.txt");
    let request = gio::Cancellable::new();
    let content = "x".repeat(65535);
    fs::write(&path, format!("{content}日")).unwrap();
    assert!(matches!(preview::read(&path,&request),Ok(Content::TextPrefix(s)) if s==content));
    assert!(preview::thumbnail(&path, &request).is_err());
    fs::write(&path, vec![0; 65538]).unwrap();
    assert!(preview::read(&path, &request).is_err());
}

#[test]
fn preview_and_thumbnails_apply_exif_and_detect_images_by_content() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("image");
    let request = gio::Cancellable::new();
    let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, 512, 300).unwrap();
    pixels.fill(0x00ff00ff);
    let mut data = pixels.save_to_bufferv("jpeg", &[]).unwrap();
    // EXIF orientation 6 rotates the image clockwise.
    let exif = b"\xff\xe1\x00\x22Exif\x00\x00II*\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00";
    data.splice(2..2, exif.iter().copied());
    fs::write(&path, data).unwrap();
    assert!(
        matches!(preview::read(&path,&request),Ok(Content::Image(t)) if (t.width(),t.height())==(300,512))
    );
    let thumb = preview::thumbnail(&path, &request).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (75, 128));

    let bmp = pixels.save_to_bufferv("bmp", &[]).unwrap();
    fs::write(&path, &bmp).unwrap();
    let disguised = root.path().join("photo.txt");
    fs::write(&disguised, &bmp).unwrap();
    assert!(matches!(
        preview::read(&disguised, &request),
        Ok(Content::Image(_))
    ));
    let thumb = preview::thumbnail(&path, &request).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (128, 75));
    assert!(
        matches!(preview::read(&path,&request),Ok(Content::Image(t)) if (t.width(),t.height())==(512,300))
    );

    let gif=b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    fs::write(&path, gif).unwrap();
    assert_eq!(preview::thumbnail(&path, &request).unwrap().width(), 1);
    let webp = glib::base64_decode("UklGRhoAAABXRUJQVlA4TA0AAAAvAAAAEAcQERGIiP4HAA==");
    fs::write(&path, webp).unwrap();
    match preview::thumbnail(&path, &request) {
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => (),
        result => assert_eq!(result.unwrap().width(), 1),
    }
}

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn local_document_cache_is_used_in_icons_and_identified_as_a_thumbnail() {
    crate::tests::in_private_trash_session(
        "inspect::tests::local_document_cache_is_used_in_icons_and_identified_as_a_thumbnail",
        |home| {
            use crate::tests::{find, wait_for};
            use rustix::fs::inotify;
            gtk::init().unwrap();
            let folder = home.join("documents");
            fs::create_dir(&folder).unwrap();
            let path = folder.join("sample.pdf");
            fs::write(&path, b"not a real PDF").unwrap();
            let cache = thumbnail_cache::fixture(&path, &glib::user_cache_dir());
            let reads = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
            inotify::add_watch(&reads, &cache, inotify::WatchFlags::ACCESS).unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ThumbnailTests")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let dir = Directory::for_folder(&gio::File::for_path(&folder));
            let page = crate::show_browser(&app, dir.clone(), &Default::default()).initial_page();
            let win = app.active_window().unwrap();
            let root = win.upcast_ref::<gtk::Widget>();
            wait_for(|| dir.n_items() == 1 && page.list.is_mapped());
            dir.selection_model().select_item(0, true);
            let mut events = [0; 128];
            assert_eq!(
                rustix::io::read(&reads, &mut events),
                Err(rustix::io::Errno::WOULDBLOCK)
            );
            page.list.activate_action("inspect.preview", None).unwrap();
            wait_for(|| {
                find(root, &|p: &gtk::Picture| {
                    p.is_mapped()
                        && p.alternative_text().as_deref() == Some("Desktop thumbnail · sample.pdf")
                })
                .is_some()
            });
            assert!(rustix::io::read(&reads, &mut events).unwrap() > 0);
            let button = |label: &str| {
                find(root, &|b: &gtk::Button| {
                    b.is_mapped() && b.label().as_deref() == Some(label)
                })
            };
            let failed = || {
                find(root, &|label: &gtk::Label| {
                    label.is_mapped()
                        && label.text() == "Isolated preview unavailable. Try Open With."
                })
            };
            assert!(failed().is_none());
            button("Preview PDF").unwrap().emit_clicked();
            wait_for(|| failed().is_some());
            assert!(button("Open With…").is_some());
            assert!(
                find(root, &|p: &gtk::Picture| {
                    p.is_mapped()
                        && p.alternative_text().as_deref() == Some("Desktop thumbnail · sample.pdf")
                })
                .is_some()
            );
            page.list.activate_action("inspect.preview", None).unwrap();
            root.activate_action("win.view", Some(&"icons".to_variant()))
                .unwrap();
            wait_for(|| find(root, &|v: &gtk::GridView| v.is_mapped()).is_some());
            wait_for(|| {
                find(root, &|p: &gtk::Image| {
                    p.is_mapped() && p.paintable().is_some_and(|t| t.intrinsic_width() == 2)
                })
                .is_some()
            });
            assert!(rustix::io::read(&reads, &mut events).unwrap() > 0);
            win.close();
        },
    );
}

#[test]
fn phone_photo_has_an_oriented_scaled_preview_and_preserves_remote_limits() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("phone.jpg");
    let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, 4032, 3024).unwrap();
    pixels.fill(0x22cc33ff);
    let mut data = pixels.save_to_bufferv("jpeg", &[]).unwrap();
    drop(pixels);
    let exif = b"\xff\xe1\x00\x22Exif\x00\x00II*\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00";
    data.splice(2..2, exif.iter().copied());
    fs::write(&path, data).unwrap();
    let request = gio::Cancellable::new();
    let scaled = || {
        assert!(
            matches!(preview::read(&path, &request), Ok(Content::ScaledImage(t)) if (t.width(), t.height()) == (960, 1280))
        );
        assert!(preview::remote(&gio::File::for_path(&path), &request, false).is_err());
    };
    scaled();
    let image = preview::thumbnail(&path, &request).unwrap();
    assert_eq!((image.width(), image.height()), (96, 128));
    let info = gio::FileInfo::new();
    info.set_size(9 << 20);
    assert!(preview::local_image_candidate(&info));
    assert!(!preview::thumbnail_candidate(&info));
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(9 << 20)
        .unwrap();
    scaled();
    assert_eq!(preview::thumbnail(&path, &request).unwrap().width(), 96);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len((32 << 20) + 1)
        .unwrap();
    assert!(
        matches!(preview::read(&path, &request), Err(e) if e.kind() == std::io::ErrorKind::FileTooLarge)
    );
    assert!(preview::thumbnail(&path, &request).is_err());
}
