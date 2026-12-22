//! One reusable paper icon per supported document type, independent of the
//! folder size. Never read file contents to choose or draw an icon.
use super::{circle, line, rect};
use gtk::{
    cairo::{Context, FontSlant, FontWeight, LineCap, LineJoin, LinearGradient},
    gdk, graphene,
    prelude::*,
};
use std::{cell::RefCell, collections::HashMap};

#[derive(Clone, Copy)]
enum Mark {
    Page,
    Table,
    Chart,
    Code,
    Zip,
    Play,
    Sound,
}

fn kind(mime: &str) -> Option<(&'static str, Mark, u32)> {
    const BLUE: u32 = 0x2464cb;
    const GREEN: u32 = 0x128357;
    const ORANGE: u32 = 0xd44d23;
    const GRAY: u32 = 0x53647a;
    Some(match mime {
        "application/pdf" => ("PDF", Mark::Page, 0xd93348),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
            ("DOCX", Mark::Page, BLUE)
        }
        "application/msword" => ("DOC", Mark::Page, BLUE),
        "application/vnd.oasis.opendocument.text" => ("ODT", Mark::Page, BLUE),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
            ("XLSX", Mark::Table, GREEN)
        }
        "application/vnd.ms-excel" => ("XLS", Mark::Table, GREEN),
        "application/vnd.oasis.opendocument.spreadsheet" => ("ODS", Mark::Table, GREEN),
        "text/csv" => ("CSV", Mark::Table, GREEN),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            ("PPTX", Mark::Chart, ORANGE)
        }
        "application/vnd.ms-powerpoint" => ("PPT", Mark::Chart, ORANGE),
        "application/vnd.oasis.opendocument.presentation" => ("ODP", Mark::Chart, ORANGE),
        "text/plain" => ("TXT", Mark::Page, GRAY),
        "text/markdown" | "text/x-markdown" => ("MD", Mark::Page, GRAY),
        "text/html" => ("HTML", Mark::Code, ORANGE),
        "text/x-typescript" | "application/typescript" | "text/vnd.trolltech.linguist" => {
            ("TS", Mark::Code, BLUE)
        }
        "application/yaml" | "text/yaml" | "text/x-yaml" => ("YAML", Mark::Code, ORANGE),
        "application/json" => ("JSON", Mark::Code, GRAY),
        "text/xml" | "application/xml" => ("XML", Mark::Code, BLUE),
        "application/zip" => ("ZIP", Mark::Zip, GRAY),
        "application/x-7z-compressed" => ("7Z", Mark::Zip, GRAY),
        "application/vnd.rar" | "application/x-rar" => ("RAR", Mark::Zip, GRAY),
        "application/x-tar"
        | "application/x-compressed-tar"
        | "application/x-xz-compressed-tar"
        | "application/x-zstd-compressed-tar" => ("TAR", Mark::Zip, GRAY),
        _ if mime.starts_with("video/") => ("VIDEO", Mark::Play, 0x7745c3),
        _ if mime.starts_with("audio/") => ("AUDIO", Mark::Sound, 0xb93281),
        _ => return None,
    })
}

pub(crate) fn document(mime: &str) -> Option<gdk::Paintable> {
    let (label, mark, color) = kind(mime)?;
    thread_local! {
        static ICONS: RefCell<HashMap<&'static str, gdk::Paintable>> = RefCell::default();
    }
    Some(ICONS.with(|cache| {
        cache
            .borrow_mut()
            .entry(label)
            .or_insert_with(|| draw(label, mark, color))
            .clone()
    }))
}

fn paper(c: &Context, y: f64) {
    c.move_to(29., 6. + y);
    c.line_to(80., 6. + y);
    c.line_to(106., 32. + y);
    c.line_to(106., 114. + y);
    c.curve_to(106., 118. + y, 103., 121. + y, 99., 121. + y);
    c.line_to(29., 121. + y);
    c.curve_to(25., 121. + y, 22., 118. + y, 22., 114. + y);
    c.line_to(22., 13. + y);
    c.curve_to(22., 9. + y, 25., 6. + y, 29., 6. + y);
    c.close_path();
}

fn draw(label: &str, mark: Mark, color: u32) -> gdk::Paintable {
    let snapshot = gtk::Snapshot::new();
    let c = snapshot.append_cairo(&graphene::Rect::new(0., 0., 128., 128.));
    c.set_line_join(LineJoin::Round);
    c.set_line_cap(LineCap::Round);
    paper(&c, 3.);
    c.set_source_rgba(0.08, 0.12, 0.18, 0.16);
    let _ = c.fill();
    paper(&c, 0.);
    let sheet = LinearGradient::new(64., 6., 64., 121.);
    sheet.add_color_stop_rgb(0., 1., 1., 1.);
    sheet.add_color_stop_rgb(1., 0.91, 0.93, 0.96);
    let _ = c.set_source(&sheet);
    let _ = c.fill_preserve();
    c.set_line_width(1.6);
    c.set_source_rgb(0.69, 0.74, 0.81);
    let _ = c.stroke();
    c.move_to(80., 6.);
    c.line_to(80., 26.);
    c.curve_to(80., 30., 82., 32., 86., 32.);
    c.line_to(106., 32.);
    c.close_path();
    c.set_source_rgb(0.80, 0.84, 0.90);
    let _ = c.fill();
    let [_, red, green, blue] = color.to_be_bytes();
    let accent = || c.set_source_rgb(red as f64 / 255., green as f64 / 255., blue as f64 / 255.);
    accent();
    c.set_line_width(5.);
    match mark {
        Mark::Page => {
            line(&c, &[(38., 30.), (63., 30.)]);
            let _ = c.stroke();
            c.set_source_rgb(0.61, 0.67, 0.75);
            c.set_line_width(3.);
            for y in [44., 54., 64., 74.] {
                line(&c, &[(38., y), (if y == 74. { 70. } else { 90. }, y)]);
            }
            let _ = c.stroke();
        }
        Mark::Table => {
            c.set_line_width(3.);
            rect(&c, 38., 40., 52., 36., 3.);
            for x in [55., 73.] {
                line(&c, &[(x, 40.), (x, 76.)]);
            }
            line(&c, &[(38., 64.), (90., 64.)]);
            let _ = c.stroke();
            c.rectangle(38., 40., 52., 12.);
            let _ = c.fill();
        }
        Mark::Chart => {
            for (x, h) in [(38., 19.), (58., 35.), (78., 27.)] {
                rect(&c, x, 76. - h, 12., h, 2.);
            }
            let _ = c.fill();
        }
        Mark::Code => {
            line(&c, &[(49., 46.), (36., 58.), (49., 70.)]);
            line(&c, &[(79., 46.), (92., 58.), (79., 70.)]);
            line(&c, &[(69., 40.), (59., 76.)]);
            let _ = c.stroke();
        }
        Mark::Zip => {
            for i in 0..7 {
                c.rectangle(55. + f64::from(i % 2) * 9., 7. + f64::from(i) * 7., 9., 7.);
            }
            let _ = c.fill();
            rect(&c, 55., 57., 18., 19., 5.);
            let _ = c.stroke();
        }
        Mark::Play => {
            circle(&c, 64., 57., 20.);
            let _ = c.stroke();
            line(&c, &[(59., 47.), (74., 57.), (59., 67.)]);
            let _ = c.fill();
        }
        Mark::Sound => {
            line(&c, &[(55., 70.), (55., 44.), (81., 38.), (81., 64.)]);
            line(&c, &[(55., 51.), (81., 45.)]);
            let _ = c.stroke();
            circle(&c, 49., 70., 8.);
            circle(&c, 75., 64., 8.);
            let _ = c.fill();
        }
    }
    accent();
    rect(&c, 28., 85., 72., 28., 6.);
    let _ = c.fill();
    c.set_source_rgb(1., 1., 1.);
    c.select_font_face("sans-serif", FontSlant::Normal, FontWeight::Bold);
    c.set_font_size(if label.len() > 4 { 17. } else { 20. });
    if let Ok(bounds) = c.text_extents(label) {
        c.move_to(
            64. - bounds.width() / 2. - bounds.x_bearing(),
            99. - bounds.height() / 2. - bounds.y_bearing(),
        );
        let _ = c.show_text(label);
    }
    drop(c);
    snapshot
        .to_paintable(Some(&graphene::Size::new(128., 128.)))
        .expect("nonempty document")
}

#[test]
fn document_types_leave_image_previews_and_unknowns_alone() {
    for mime in [
        "image/png",
        "image/jpeg",
        "image/webp",
        "image/svg+xml",
        "application/octet-stream",
    ] {
        assert!(kind(mime).is_none());
    }
    assert_eq!(kind("application/pdf").unwrap().0, "PDF");
    assert_eq!(
        kind("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
            .unwrap()
            .0,
        "DOCX"
    );
}
