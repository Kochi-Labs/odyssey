use super::*;
use std::{fs, io::Write};

fn stage(folder: &std::path::Path, data: &[u8]) -> Pending {
    let mut item = Pending::new(writable(folder).unwrap(), "output").unwrap();
    item.file.write_all(data).unwrap();
    item
}

#[test]
fn text_staging_handles_split_utf8_large_content_cancellation_and_collisions() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("output");
    let cancel = gio::Cancellable::new();
    let mut data = vec![b'a'; 64 * 1024 - 1];
    data.extend_from_slice("🌎\n".as_bytes());
    data.resize(4 * 1024 * 1024, b'z');
    stage(root.path(), &data)
        .finish(Format::Text, &cancel)
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), data);
    assert_eq!(
        Pending::new(writable(root.path()).unwrap(), "output")
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    fs::remove_file(&path).unwrap();
    for bad in [&b"bad\xff"[..], &b"incomplete\xe2\x82"[..]] {
        assert!(
            stage(root.path(), bad)
                .finish(Format::Text, &cancel)
                .is_err()
        );
        assert!(!path.exists());
    }
    let racing = stage(root.path(), b"new");
    fs::write(&path, b"existing").unwrap();
    assert_eq!(
        racing.finish(Format::Text, &cancel).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&path).unwrap(), b"existing");
    fs::remove_file(&path).unwrap();
    let staged = stage(root.path(), b"incomplete transfer");
    cancel.cancel();
    assert!(staged.finish(Format::Text, &cancel).is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

// A 1×1 green RGB PNG, kept inline so this byte-stream test needs no image loader.
const SCREENSHOT: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0xd, 0xa, 0x1a, 0xa, 0x0, 0x0, 0x0, 0xd, 0x49, 0x48, 0x44, 0x52, 0x0,
    0x0, 0x0, 0x1, 0x0, 0x0, 0x0, 0x1, 0x8, 0x2, 0x0, 0x0, 0x0, 0x90, 0x77, 0x53, 0xde, 0x0, 0x0,
    0x0, 0xc, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0xf8, 0xcf, 0x0, 0x0, 0x2, 0x2, 0x1,
    0x0, 0x7b, 0x9, 0x81, 0x78, 0x0, 0x0, 0x0, 0x0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[test]
fn png_with_invalid_compressed_pixels_is_withheld() {
    let root = tempfile::tempdir().unwrap();
    let cancel = gio::Cancellable::new();
    // Keep the signature, IHDR and IEND, replacing only the IDAT payload and CRC.
    let pixels = &SCREENSHOT[41..53];
    let mut corrupt = pixels.to_vec();
    corrupt[0] ^= 0xff;
    let mut bad_checksum = pixels.to_vec();
    bad_checksum[11] ^= 1;
    // Complete zlib streams encoding an undersized RGB scanline and an invalid filter.
    let short_row = [120, 156, 99, 96, 4, 0, 0, 3, 0, 2];
    let bad_filter = [120, 156, 99, 101, 96, 96, 0, 0, 0, 24, 0, 6];
    for idat in [
        &[][..],
        &corrupt,
        &pixels[..4],
        &bad_checksum,
        &short_row,
        &bad_filter,
    ] {
        let mut image = SCREENSHOT[..33].to_vec();
        image.extend_from_slice(&(idat.len() as u32).to_be_bytes());
        image.extend_from_slice(b"IDAT");
        image.extend_from_slice(idat);
        let crc = crc32fast::hash(&image[37..]);
        image.extend_from_slice(&crc.to_be_bytes());
        image.extend_from_slice(&SCREENSHOT[57..]);
        assert!(
            stage(root.path(), &image)
                .finish(Format::Png, &cancel)
                .is_err()
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[test]
fn png_validates_animation_frames_after_a_separate_default_image() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("output");
    let cancel = gio::Cancellable::new();
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, 1, 1);
    encoder.set_animated(1, 0).unwrap();
    encoder.set_sep_def_img(true).unwrap();
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0]).unwrap();
    writer.write_image_data(&[255]).unwrap();
    writer.finish().unwrap();
    stage(root.path(), &data)
        .finish(Format::Png, &cancel)
        .unwrap();
    assert_eq!(fs::read(&output).unwrap(), data);
    fs::remove_file(output).unwrap();

    // Damage the second image's zlib header, leaving its sequence number and CRC valid.
    let kind = data.windows(4).position(|bytes| bytes == b"fdAT").unwrap();
    let len = u32::from_be_bytes(data[kind - 4..kind].try_into().unwrap()) as usize;
    let end = kind + 4 + len;
    data[kind + 8] ^= 0xff;
    let crc = crc32fast::hash(&data[kind..end]);
    data[end..end + 4].copy_from_slice(&crc.to_be_bytes());
    assert!(
        stage(root.path(), &data)
            .finish(Format::Png, &cancel)
            .is_err()
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn png_is_preserved_byte_for_byte_and_truncated_images_are_withheld() {
    let root = tempfile::tempdir().unwrap();
    let data = SCREENSHOT;
    let cancel = gio::Cancellable::new();
    let trailing = [data, b"x"].concat();
    let mut wide = data.to_vec();
    wide[16..20].copy_from_slice(&1_000_000u32.to_be_bytes());
    let crc = crc32fast::hash(&wide[12..29]);
    wide[29..33].copy_from_slice(&crc.to_be_bytes());
    assert_eq!(
        stage(root.path(), &wide)
            .finish(Format::Png, &cancel)
            .unwrap_err()
            .to_string(),
        "PNG rows exceed the clipboard decoder limit."
    );
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    for corrupt in [&data[..4], &data[..data.len() - 1], b"not a PNG", &trailing] {
        assert!(
            stage(root.path(), corrupt)
                .finish(Format::Png, &cancel)
                .is_err()
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
    stage(root.path(), data)
        .finish(Format::Png, &cancel)
        .unwrap();
    assert_eq!(fs::read(root.path().join("output")).unwrap(), data);
}

#[test]
fn read_only_directory_cannot_receive_clipboard_files() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    // A privileged process can legitimately bypass directory mode bits.
    // SAFETY: geteuid takes no arguments.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let result = writable(root.path());
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        result.err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
}

#[test]
#[ignore = "requires a private display and clipboard"]
fn clipboard_paste_saves_text_or_image_and_handles_owner_loss() {
    crate::tests::in_private_trash_session(
        "clipboard_file::tests::clipboard_paste_saves_text_or_image_and_handles_owner_loss",
        |home| {
            use crate::tests::{find, wait_for};
            gtk::init().unwrap();
            let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let parent = gtk::Window::builder().child(&list).build();
            parent.present();
            let clipboard = list.clipboard();
            let menu = gio::Menu::new();
            let actions = gio::SimpleActionGroup::new();
            let text = "नमस्ते 🌎\n".repeat(120_000);
            clipboard.set_text(&text);
            offer(&actions, &menu, list.upcast_ref(), home.to_owned());
            wait_for(|| menu.n_items() == 1);
            assert!(!home.join("Clipboard.txt").exists());
            let dialog = || {
                gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.is_visible() && d.title().as_deref() == Some("Paste as New File"))
                    .unwrap()
            };
            actions.activate_action("paste-new-file", None);
            let first = dialog();
            first.response(gtk::ResponseType::Accept);
            wait_for(|| !first.is_visible());
            assert_eq!(
                fs::read_to_string(home.join("Clipboard.txt")).unwrap(),
                text
            );
            let data = SCREENSHOT;
            let png = gdk::ContentProvider::for_bytes("image/png", &glib::Bytes::from_static(data));
            clipboard.set_content(Some(&png)).unwrap();
            let png_menu = gio::Menu::new();
            let png_actions = gio::SimpleActionGroup::new();
            offer(&png_actions, &png_menu, list.upcast_ref(), home.to_owned());
            wait_for(|| png_menu.n_items() == 1);
            png_actions.activate_action("paste-new-file", None);
            let second = dialog();
            second.response(gtk::ResponseType::Accept);
            wait_for(|| !second.is_visible());
            assert_eq!(fs::read(home.join("Clipboard.png")).unwrap(), data);
            fs::remove_file(home.join("Clipboard.png")).unwrap();
            png_actions.activate_action("paste-new-file", None);
            let third = dialog();
            third.response(gtk::ResponseType::Accept);
            clipboard.set_content(gdk::ContentProvider::NONE).unwrap();
            wait_for(|| {
                find(third.upcast_ref(), &|l: &gtk::Label| {
                    l.label().contains("clipboard changed")
                })
                .is_some()
            });
            third.response(gtk::ResponseType::Cancel);
            assert!(!home.join("Clipboard.png").exists());
            assert_eq!(
                Format::offered(&gdk::ContentFormats::new(&["text/plain", URIS])),
                None
            );
            parent.close();
        },
    );
}
