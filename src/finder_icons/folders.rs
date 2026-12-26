//! A single vector snapshot per color and mark, shared across sizes and windows.
use super::{glyph, line, rect};
use crate::i18n::mark;
use gtk::{
    cairo::{Context, LineCap, LineJoin, LinearGradient},
    gdk, graphene,
    prelude::*,
};
use std::cell::OnceCell;

// Indices are saved in preferences. Append new choices without reordering.
pub(crate) const COLORS: &[(&str, &str)] = &[
    (mark("Blue"), "#299ef5"),
    (mark("Teal"), "#12afab"),
    (mark("Green"), "#3eb968"),
    (mark("Yellow"), "#f2bc21"),
    (mark("Orange"), "#f78521"),
    (mark("Red"), "#ef5353"),
    (mark("Pink"), "#eb599c"),
    (mark("Purple"), "#9965e5"),
    (mark("Graphite"), "#758094"),
    (mark("Burgundy"), "#ad1847"),
];
pub(crate) const SYMBOLS: &[&str] = &[
    "None", "Star", "Heart", "Work", "Home", "Music", "Photos", "Code", "Book", "Cloud",
];

pub(crate) fn styled_folder(color: u8, symbol: u8) -> gdk::Paintable {
    const COUNT: usize = COLORS.len() * SYMBOLS.len();
    thread_local! {
        static ICONS: [OnceCell<gdk::Paintable>; COUNT] = const { [const { OnceCell::new() }; COUNT] };
    }
    let (color, symbol) = (usize::from(color), usize::from(symbol));
    let color = if color < COLORS.len() { color } else { 0 };
    let symbol = if symbol < SYMBOLS.len() { symbol } else { 0 };
    ICONS.with(|icons| {
        icons[color * SYMBOLS.len() + symbol]
            .get_or_init(|| {
                let snapshot = gtk::Snapshot::new();
                let cr = snapshot.append_cairo(&graphene::Rect::new(0., 0., 96., 96.));
                draw(&cr, color, symbol);
                drop(cr);
                snapshot
                    .to_paintable(Some(&graphene::Size::new(96., 96.)))
                    .expect("nonempty folder")
            })
            .clone()
    })
}

fn draw(cr: &Context, color: usize, symbol: usize) {
    let rgb = u32::from_str_radix(&COLORS[color].1[1..], 16).expect("RGB color");
    let [_, r, g, b] = rgb.to_be_bytes();
    let [r, g, b] = [r, g, b].map(|v| f64::from(v) / 255.);
    let face = LinearGradient::new(0., 30., 0., 84.);
    cr.set_source_rgba(0., 0.2, 0.44, 0.22);
    rect(cr, 5., 29., 86., 57., 7.);
    let _ = cr.fill();
    if color == 0 {
        // Keep the original blue artwork, including its brighter cyan lip.
        cr.set_source_rgb(0.09, 0.49, 0.83);
        face.add_color_stop_rgb(0., 0.62, 0.88, 1.);
        face.add_color_stop_rgb(0.05, 0.49, 0.83, 1.);
        face.add_color_stop_rgb(1., 0.16, 0.62, 0.96);
    } else if color == usize::from(crate::style::BURGUNDY_INDEX) {
        cr.set_source_rgb(0.51, 0.04, 0.20);
        face.add_color_stop_rgb(0., 1., 0.54, 0.65);
        face.add_color_stop_rgb(1., r, g, b);
    } else {
        cr.set_source_rgb(r * 0.82, g * 0.82, b * 0.82);
        for (offset, tint) in [(0., 0.56), (0.05, 0.39), (1., 0.)] {
            let [r, g, b] = [r, g, b].map(|v| v + tint * (1. - v));
            face.add_color_stop_rgb(offset, r, g, b);
        }
    }
    rect(cr, 4., 12., 36., 32., 6.);
    line(cr, &[(32., 12.), (46., 20.), (32., 20.)]);
    rect(cr, 4., 20., 88., 64., 7.);
    let _ = cr.fill();
    cr.set_source_rgb(0.92, 0.97, 1.);
    rect(cr, 8., 25., 80., 32., 4.);
    let _ = cr.fill();
    let _ = cr.set_source(&face);
    rect(cr, 4., 30., 88., 54., 7.);
    let _ = cr.fill();
    if symbol != 0 {
        if color == usize::from(crate::style::BURGUNDY_INDEX) {
            cr.set_source_rgb(0.33, 0.00, 0.13);
        } else {
            cr.set_source_rgb(r * 0.25, g * 0.25, b * 0.25);
        }
        cr.translate(28., 37.);
        cr.scale(2., 2.);
        cr.set_line_width(2.);
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        emblem(cr, symbol);
    }
}

// Use the same 20-unit grid as the sidebar, with heavier strokes at small sizes.
fn emblem(cr: &Context, symbol: usize) {
    let shared = match symbol {
        1 => Some("starred-symbolic"),
        4 => Some("user-home-symbolic"),
        5 => Some("folder-music-symbolic"),
        6 => Some("folder-pictures-symbolic"),
        9 => Some("finder-cloud"),
        _ => None,
    };
    if let Some(draw) = shared.and_then(glyph) {
        draw(cr);
    } else {
        match symbol {
            2 => {
                cr.move_to(10., 17.5);
                cr.curve_to(7., 15., 1.5, 11., 1.5, 7.);
                cr.curve_to(1.5, 2., 7., 1., 10., 5.);
                cr.curve_to(13., 1., 18.5, 2., 18.5, 7.);
                cr.curve_to(18.5, 11., 13., 15., 10., 17.5);
                cr.close_path();
            }
            3 => {
                rect(cr, 1.5, 6., 17., 11., 2.);
                line(cr, &[(7., 6.), (7., 3.), (13., 3.), (13., 6.)]);
                line(cr, &[(1.5, 10.), (10., 11.), (18.5, 10.)]);
                line(cr, &[(10., 11.), (10., 12.5)]);
            }
            7 => {
                line(cr, &[(5., 5.5), (1., 10.), (5., 14.5)]);
                line(cr, &[(12., 3.), (8., 17.)]);
                line(cr, &[(15., 5.5), (19., 10.), (15., 14.5)]);
            }
            8 => {
                for (edge, spine) in [(1.5, 8.), (18.5, 12.)] {
                    cr.move_to(10., 5.);
                    cr.curve_to(spine, 3., spine, 3., edge, 3.);
                    cr.line_to(edge, 15.);
                    cr.curve_to(spine, 15., spine, 15., 10., 17.);
                    cr.close_path();
                }
            }
            _ => return,
        }
    }
    if matches!(symbol, 1 | 2 | 9) {
        let _ = cr.fill();
    } else {
        let _ = cr.stroke();
    }
}

#[test]
fn every_published_folder_style_has_distinct_artwork() {
    use gtk::cairo::{Format, ImageSurface};
    let mut seen = std::collections::HashSet::new();
    let mut surface = ImageSurface::create(Format::ARgb32, 32, 32).unwrap();
    for color in 0..COLORS.len() {
        for symbol in 0..SYMBOLS.len() {
            let cr = Context::new(&surface).unwrap();
            cr.set_operator(gtk::cairo::Operator::Clear);
            cr.paint().unwrap();
            cr.set_operator(gtk::cairo::Operator::Over);
            cr.scale(1. / 3., 1. / 3.);
            draw(&cr, color, symbol);
            cr.status().unwrap();
            drop(cr);
            assert!(
                seen.insert(surface.data().unwrap().to_vec()),
                "{color}/{symbol}"
            );
        }
    }
}
