//! Request-to-paint measurements using the real selection and decoder path.
use super::{Kind, load};
use crate::tests::{find, in_private_trash_session, wait_for};
use gtk::{gio, glib, prelude::*};
use std::{cell::Cell, fs, io::Write, path::Path, process::Command, rc::Rc, time::Instant};

// Ten pages draw a shared, uncompressed RGB image. Keep the PDF exactly
// 2 MiB without depending on a local font, office suite or external assets.
fn document(path: &Path) {
    let mut data = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let mut object = |body: &str| {
        offsets.push(data.len());
        writeln!(data, "{} 0 obj\n{body}\nendobj", offsets.len()).unwrap();
    };
    object("<< /Type /Catalog /Pages 2 0 R >>");
    let kids: String = (3..=12).map(|id| format!("{id} 0 R ")).collect();
    object(&format!("<< /Type /Pages /Kids [{kids}] /Count 10 >>"));
    for _ in 0..10 {
        object(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 600] /Resources << /XObject << /Logo 14 0 R >> >> /Contents 13 0 R >>",
        );
    }
    let draw = "q 600 0 0 600 0 0 cm /Logo Do Q\n";
    object(&format!(
        "<< /Length {} >>\nstream\n{draw}endstream",
        draw.len()
    ));
    offsets.push(data.len());
    let size = 832 * 832 * 3;
    writeln!(data, "14 0 obj\n<< /Type /XObject /Subtype /Image /Width 832 /Height 832 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {size} >>\nstream").unwrap();
    data.extend((0..size).map(|i| (i / 3 + i % 3 * 83) as u8));
    data.extend_from_slice(b"\nendstream\nendobj\n");
    let xref = data.len();
    writeln!(data, "xref\n0 15\n0000000000 65535 f ").unwrap();
    for pos in offsets {
        writeln!(data, "{pos:010} 00000 n ").unwrap();
    }
    let tail = format!("\nstartxref\n{xref}\n%%EOF\n");
    writeln!(data, "trailer\n<< /Size 15 /Root 1 0 R >>").unwrap();
    data.resize((2 << 20) - tail.len(), b' ');
    data.extend_from_slice(tail.as_bytes());
    fs::write(path, data).unwrap();
}

fn measure(home: &Path, source: &Path, kind: Kind, view: &gtk::ScrolledWindow) {
    let ext = source.extension().unwrap().to_str().unwrap();
    let clock = view.frame_clock().unwrap();
    let mut samples = Vec::new();
    for i in 0..=30 {
        // Distinct inodes and paths prevent a decoded-frame cache hit.
        let path = home.join(format!("fixture-{i}.{ext}"));
        fs::copy(source, &path).unwrap();
        let file = gio::File::for_path(path);
        view.set_child(gtk::Widget::NONE);
        let painted = Rc::new(Cell::new(None));
        let result = painted.clone();
        let panel = view.downgrade();
        let start = Instant::now();
        let id = clock.connect_after_paint(move |_| {
            if let Some(panel) = panel.upgrade()
                && result.get().is_none()
                && find(panel.upcast_ref(), &|pic: &gtk::Picture| {
                    pic.is_mapped()
                        && pic.width() > 0
                        && pic.height() > 0
                        && pic.paintable().is_some()
                })
                .is_some()
            {
                result.set(Some(start.elapsed().as_micros()));
            }
        });
        glib::MainContext::default().block_on(load(
            view.downgrade(),
            file,
            kind,
            gio::Cancellable::new(),
        ));
        wait_for(|| painted.get().is_some());
        clock.disconnect(id);
        samples.push(painted.get().unwrap());
    }
    let first = samples.remove(0);
    println!("PREVIEW {ext} first_us={first} samples_us={samples:?}");
    samples.sort_unstable();
    println!("PREVIEW {ext} p95_us={}", samples[28]);
}

#[test]
#[ignore = "requires isolated GTK, Bubblewrap, Poppler, FFmpeg and ODYSSEY_PREVIEW_BENCH=1"]
fn first_painted_previews() {
    if std::env::var("ODYSSEY_PREVIEW_BENCH").as_deref() != Ok("1") {
        return;
    }
    in_private_trash_session("inspect::rich::benchmark::first_painted_previews", |home| {
        gtk::init().unwrap();
        let pdf = home.join("source.pdf");
        document(&pdf);
        let clip = home.join("source.avi");
        assert!(
            Command::new("/usr/bin/ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-nostdin",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=1280x720:rate=15:duration=2",
                    "-threads",
                    "1",
                    "-c:v",
                    "mpeg4"
                ])
                .arg(&clip)
                .status()
                .unwrap()
                .success()
        );
        let view = gtk::ScrolledWindow::new();
        let win = gtk::Window::builder()
            .child(&view)
            .default_width(720)
            .default_height(600)
            .build();
        win.present();
        wait_for(|| view.is_mapped() && view.width() > 0);
        measure(home, &pdf, Kind::Pdf, &view);
        measure(home, &clip, Kind::Video, &view);
        win.close();

        // Exercise the streaming decoder, which has different memory
        // requirements from posters. Each attempt starts a fresh sandbox.
        let source = super::renderer::Source::new(clip).unwrap();
        let muted = std::sync::atomic::AtomicU8::new(0);
        for attempt in 1..=40 {
            let received = Cell::new(false);
            let result = super::playback::stream(
                &source,
                0,
                &|| received.get(),
                &muted,
                |tick, frame, _| {
                    assert_eq!(tick, 0);
                    assert_eq!(frame.pixels.len(), 640 * 360 * 3);
                    received.set(true);
                },
            );
            assert!(
                received.get(),
                "no first frame on attempt {attempt}: {result:?}"
            );
        }
        println!("PREVIEW 40 playback starts delivered a complete first frame");
    });
}
