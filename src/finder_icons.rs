//! The small monochrome marks inherit the button's GTK foreground, including
//! selected and high-contrast colors. Folder artwork is shared by all rows.
mod documents;
pub(crate) use documents::document;
use gtk::{
    cairo::{Context, LineCap, LineJoin},
    gdk, graphene,
    prelude::*,
};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

pub(crate) fn image(name: &str, size: i32) -> gtk::Widget {
    let Some(draw) = glyph(name) else {
        return gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .icon_name(name)
            .pixel_size(size)
            .build()
            .upcast();
    };
    let icon = gtk::DrawingArea::builder()
        .accessible_role(gtk::AccessibleRole::Presentation)
        .css_classes(["odyssey-symbolic"])
        .can_target(false)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .content_width(size)
        .content_height(size)
        .build();
    icon.set_draw_func(move |area, cr, w, h| {
        let side = w.min(h) as f64;
        cr.translate((w as f64 - side) / 2., (h as f64 - side) / 2.);
        cr.scale(side / 20., side / 20.);
        cr.set_source_color(&area.style_context().color());
        cr.set_line_width(1.6);
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        draw(cr);
        let _ = cr.stroke();
    });
    icon.upcast()
}

fn line(cr: &Context, points: &[(f64, f64)]) {
    cr.new_sub_path();
    for &(x, y) in points {
        cr.line_to(x, y);
    }
}

fn rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.);
    cr.arc(x + w - r, y + h - r, r, 0., FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, 3. * FRAC_PI_2);
    cr.close_path();
}

fn circle(cr: &Context, x: f64, y: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x, y, r, 0., TAU);
}

fn folder(cr: &Context) {
    line(cr, &[(16., 6.), (9., 6.), (7., 4.), (4., 4.)]);
    cr.arc_negative(4., 6., 2., -FRAC_PI_2, -PI);
    cr.line_to(2., 14.);
    cr.arc_negative(4., 14., 2., PI, FRAC_PI_2);
    cr.line_to(10., 16.);
    cr.move_to(2., 8.5);
    cr.line_to(12., 8.5);
    cr.move_to(16., 6.);
    cr.arc(16., 8., 2., -FRAC_PI_2, 0.);
}

fn glyph(name: &str) -> Option<fn(&Context)> {
    Some(match name {
        "finder-back" => |c| {
            line(c, &[(17., 10.), (3., 10.)]);
            line(c, &[(9., 4.), (3., 10.), (9., 16.)]);
        },
        "finder-forward" => |c| {
            line(c, &[(3., 10.), (17., 10.)]);
            line(c, &[(11., 4.), (17., 10.), (11., 16.)]);
        },
        "finder-icons" => |c| {
            for x in [2.5, 11.5] {
                for y in [2.5, 11.5] {
                    rect(c, x, y, 6., 6., 1.4);
                }
            }
        },
        "finder-list" => |c| {
            for y in [4., 10., 16.] {
                circle(c, 3., y, 0.55);
                line(c, &[(7., y), (17.5, y)]);
            }
        },
        "finder-columns" => |c| {
            rect(c, 1.5, 3., 17., 14., 2.);
            for x in [7., 13.] {
                line(c, &[(x, 3.), (x, 17.)]);
            }
        },
        "finder-gallery" => |c| {
            rect(c, 2., 3., 16., 10., 1.8);
            for x in [2., 8.5, 15.] {
                line(c, &[(x, 16.5), (x + 3., 16.5)]);
            }
        },
        "finder-sidebar" => |c| {
            rect(c, 1.5, 3., 17., 14., 2.5);
            line(c, &[(7.5, 3.), (7.5, 17.)]);
            for y in [7., 10., 13.] {
                line(c, &[(4., y), (5., y)]);
            }
        },
        "finder-group" => |c| {
            for y in [3., 12.] {
                rect(c, 2., y, 5., 5., 1.);
                for row in [y + 1., y + 4.] {
                    line(c, &[(10., row), (18., row)]);
                }
            }
        },
        "finder-share" => |c| {
            line(c, &[(6., 6.), (10., 2.), (14., 6.)]);
            line(c, &[(10., 2.), (10., 12.)]);
            line(
                c,
                &[
                    (6., 8.),
                    (3., 8.),
                    (3., 17.5),
                    (17., 17.5),
                    (17., 8.),
                    (14., 8.),
                ],
            );
        },
        "finder-tags" => |c| {
            line(
                c,
                &[(2., 2.5), (9., 2.5), (18., 11.5), (11.5, 18.), (2., 8.5)],
            );
            c.close_path();
            circle(c, 6.2, 6.5, 0.9);
        },
        "finder-more" => |c| {
            circle(c, 10., 10., 8.);
            for x in [6., 10., 14.] {
                circle(c, x, 10., 0.35);
            }
        },
        "finder-search" => |c| {
            circle(c, 8.5, 8.5, 6.);
            line(c, &[(13., 13.), (18., 18.)]);
        },
        "finder-new-folder" => |c| {
            folder(c);
            line(c, &[(12., 14.), (19., 14.)]);
            line(c, &[(15.5, 10.5), (15.5, 17.5)]);
        },
        "finder-shared" => |c| {
            folder(c);
            circle(c, 15.5, 11.5, 1.55);
            c.new_sub_path();
            c.arc(15.5, 17.5, 3.3, -PI + 0.2, -0.2);
        },
        "finder-applications" => |c| {
            c.set_line_width(2.2);
            line(c, &[(5., 13.), (11.5, 2.5)]);
            line(c, &[(8.5, 2.5), (9.5, 4.)]);
            line(c, &[(11.5, 7.5), (17., 17.)]);
            line(c, &[(2., 13.), (11.5, 13.)]);
            line(c, &[(15., 13.), (18., 13.)]);
            line(c, &[(2.8, 17.), (3.3, 16.2)]);
        },
        "finder-airdrop" => |c| {
            for r in [2., 5., 8.] {
                c.new_sub_path();
                c.arc(10., 9.5, r, 2.25, TAU + 0.89);
            }
            line(c, &[(7., 18.), (10., 13.), (13., 18.)]);
            c.close_path();
        },
        "finder-cloud" => |c| {
            c.move_to(5., 15.5);
            c.curve_to(0., 15.5, 0., 8.5, 4.5, 8.);
            c.curve_to(5.5, 1.5, 14.5, 2., 15., 8.);
            c.curve_to(20., 8., 20., 15.5, 15., 15.5);
            c.close_path();
        },
        "document-open-recent-symbolic" => |c| {
            circle(c, 10., 10., 8.);
            line(c, &[(10., 5.), (10., 10.), (6., 10.)]);
        },
        "starred-symbolic" => |c| {
            c.new_sub_path();
            for i in 0..10 {
                let angle = PI * i as f64 / 5. - FRAC_PI_2;
                let r = if i % 2 == 0 { 8.5 } else { 4. };
                c.line_to(10. + r * angle.cos(), 10.5 + r * angle.sin());
            }
            c.close_path();
        },
        "bookmark-new-symbolic" => |c| {
            line(c, &[(4., 18.), (4., 2.), (16., 2.), (16., 18.), (10., 14.)]);
            c.close_path();
            line(c, &[(7., 8.), (13., 8.)]);
            line(c, &[(10., 5.), (10., 11.)]);
        },
        "network-server-symbolic" => |c| {
            for y in [3., 11.] {
                rect(c, 2., y, 16., 6., 1.5);
                circle(c, 5.5, y + 3., 0.45);
                line(c, &[(10., y + 3.), (15., y + 3.)]);
            }
        },
        "user-desktop-symbolic" => |c| {
            rect(c, 1.5, 3., 17., 14., 2.);
            line(c, &[(1.5, 7.), (18.5, 7.)]);
            line(c, &[(14., 10.), (15., 10.)]);
        },
        "folder-documents-symbolic" => |c| {
            line(
                c,
                &[(4., 2.), (11.5, 2.), (16., 6.5), (16., 18.), (4., 18.)],
            );
            c.close_path();
            line(c, &[(11., 2.), (11., 7.), (16., 7.)]);
        },
        "folder-download-symbolic" => |c| {
            circle(c, 10., 10., 8.);
            line(c, &[(10., 5.5), (10., 14.)]);
            line(c, &[(6.5, 10.5), (10., 14.), (13.5, 10.5)]);
        },
        "folder-videos-symbolic" => |c| {
            rect(c, 2., 3., 16., 14., 1.);
            for x in [5., 15.] {
                line(c, &[(x, 3.), (x, 17.)]);
            }
            for y in [7., 13.] {
                line(c, &[(2., y), (5., y)]);
                line(c, &[(15., y), (18., y)]);
            }
            line(c, &[(5., 10.), (15., 10.)]);
        },
        "folder-music-symbolic" => |c| {
            line(c, &[(7., 15.5), (7., 5.), (17., 2.5), (17., 13.)]);
            line(c, &[(7., 8.), (17., 5.5)]);
            circle(c, 4.8, 15.5, 2.2);
            circle(c, 14.8, 13., 2.2);
        },
        "folder-pictures-symbolic" => |c| {
            rect(c, 1.5, 3., 17., 14., 2.);
            circle(c, 6., 7.5, 1.5);
            line(
                c,
                &[(2., 15.), (7., 11.), (10., 13.), (14., 9.), (18., 13.)],
            );
        },
        "user-home-symbolic" => |c| {
            line(c, &[(1.5, 9.), (10., 2.), (18.5, 9.)]);
            line(
                c,
                &[
                    (4., 7.5),
                    (4., 17.),
                    (8., 17.),
                    (8., 12.),
                    (12., 12.),
                    (12., 17.),
                    (16., 17.),
                    (16., 7.5),
                ],
            );
        },
        "drive-harddisk-symbolic" => |c| {
            rect(c, 1.5, 10., 17., 6., 2.);
            line(c, &[(2., 11.), (5., 4.), (15., 4.), (18., 11.)]);
            line(c, &[(5., 13.), (9., 13.)]);
            circle(c, 15., 13., 0.3);
        },
        _ => return None,
    })
}

pub(crate) fn folder_paintable() -> gdk::Paintable {
    thread_local! {
        static FOLDER: gdk::Paintable = {
            let snapshot = gtk::Snapshot::new();
            let cr = snapshot.append_cairo(&graphene::Rect::new(0., 0., 96., 96.));
            cr.set_source_rgba(0., 0.2, 0.44, 0.22);
            rect(&cr, 5., 29., 86., 57., 7.);
            let _ = cr.fill();
            cr.set_source_rgb(0.09, 0.49, 0.83);
            rect(&cr, 4., 12., 36., 32., 6.);
            line(&cr, &[(32., 12.), (46., 20.), (32., 20.)]);
            rect(&cr, 4., 20., 88., 64., 7.);
            let _ = cr.fill();
            cr.set_source_rgb(0.92, 0.97, 1.);
            rect(&cr, 8., 25., 80., 32., 4.);
            let _ = cr.fill();
            let face = gtk::cairo::LinearGradient::new(0., 30., 0., 84.);
            face.add_color_stop_rgb(0., 0.62, 0.88, 1.);
            face.add_color_stop_rgb(0.05, 0.49, 0.83, 1.);
            face.add_color_stop_rgb(1., 0.16, 0.62, 0.96);
            let _ = cr.set_source(&face);
            rect(&cr, 4., 30., 88., 54., 7.);
            let _ = cr.fill();
            drop(cr);
            snapshot.to_paintable(Some(&graphene::Size::new(96., 96.))).expect("nonempty folder")
        };
    }
    FOLDER.with(Clone::clone)
}
