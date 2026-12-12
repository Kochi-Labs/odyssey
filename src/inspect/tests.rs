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
fn preview_rejects_invalid_text_large_images_and_cancelled_reads() {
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
    assert!(matches!(thumbnail(), Err(e) if e.to_string().contains("pixels")));
    assert!(matches!(read(), Err(e) if e.to_string().contains("pixels")));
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
