//! Fit and pixel zoom share one decoded texture. Only the viewport changes.
use gtk::{gdk, glib, prelude::*};
use std::{cell::Cell, rc::Rc};

const STEPS: [i32; 16] = [
    5, 10, 15, 20, 25, 33, 50, 67, 80, 100, 125, 150, 200, 300, 400, 800,
];

#[derive(Clone, Copy)]
enum Zoom {
    Fit,
    Actual,
    Out,
    In,
}

pub(super) fn show(view: &gtk::ScrolledWindow, texture: gdk::Texture, name: Option<&str>) {
    let (width, height) = (texture.width(), texture.height());
    let picture = gtk::Picture::for_paintable(&texture);
    picture.set_alternative_text(name);
    // The picture must not contribute its natural size to the viewport.
    // Otherwise zooming out below 100% can leave a full-size scroll range.
    let canvas = gtk::Overlay::new();
    canvas.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
    canvas.add_overlay(&picture);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&canvas)
        .vexpand(true)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    content.append(&scroll);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::builder()
        .label(name.unwrap_or("Image"))
        .single_line_mode(true)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .xalign(0.)
        .hexpand(true)
        .build();
    let dimensions = format!("{width} × {height}");
    let size = gtk::Label::new(Some(&dimensions));
    size.add_css_class("dim-label");
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    controls.add_css_class("linked");
    let fit = gtk::Button::with_label("Fit");
    let actual = gtk::Button::with_label("100%");
    let out = gtk::Button::from_icon_name("zoom-out-symbolic");
    let more = gtk::Button::from_icon_name("zoom-in-symbolic");
    bar.append(&title);
    bar.append(&size);
    bar.append(&controls);
    content.append(&bar);

    let zoom = Rc::new(Cell::new(None::<i32>));
    // In Fit a tiny picture can already exceed the highest manual step.
    let fit_percent = glib::clone!(
        #[weak]
        scroll,
        #[upgrade_or]
        100,
        move || {
            let ratio = |a: gtk::Adjustment, pixels: i32| a.page_size() * 100.0 / f64::from(pixels);
            ratio(scroll.hadjustment(), width).min(ratio(scroll.vadjustment(), height)) as i32
        }
    );
    let buttons = glib::clone!(
        #[weak]
        out,
        #[weak]
        more,
        #[strong]
        zoom,
        #[strong]
        fit_percent,
        move || {
            let level = zoom.get().unwrap_or_else(&fit_percent);
            out.set_sensitive(level > STEPS[0]);
            more.set_sensitive(level < STEPS[STEPS.len() - 1]);
        }
    );
    for adjustment in [scroll.hadjustment(), scroll.vadjustment()] {
        let buttons = buttons.clone();
        adjustment.connect_changed(move |_| buttons());
    }
    let update = Rc::new(glib::clone!(
        #[weak]
        canvas,
        #[weak]
        size,
        #[weak]
        fit,
        #[weak]
        actual,
        move |command| {
            // Leave Fit at the closest step in the requested direction.
            let current = zoom.get().unwrap_or_else(&fit_percent);
            let next = match command {
                Zoom::Fit => None,
                Zoom::Actual => Some(100),
                Zoom::In => STEPS
                    .into_iter()
                    .find(|&level| level > current)
                    .or(zoom.get()),
                Zoom::Out => STEPS
                    .into_iter()
                    .rev()
                    .find(|&level| level < current)
                    .or(zoom.get()),
            };
            zoom.set(next);
            fit.set_sensitive(next.is_some());
            actual.set_sensitive(next != Some(100));
            buttons();
            if let Some(percent) = next {
                let scaled =
                    |d: i32| ((i64::from(d) * i64::from(percent) + 50) / 100).max(1) as i32;
                canvas.set_halign(gtk::Align::Center);
                canvas.set_valign(gtk::Align::Center);
                canvas.set_size_request(scaled(width), scaled(height));
                size.set_label(&format!("{dimensions} · {percent}%"));
            } else {
                canvas.set_size_request(-1, -1);
                canvas.set_halign(gtk::Align::Fill);
                canvas.set_valign(gtk::Align::Fill);
                size.set_label(&dimensions);
            }
        }
    ));
    for (button, command, tooltip) in [
        (&fit, Zoom::Fit, "Fit image to pane"),
        (&actual, Zoom::Actual, "Actual size"),
        (&out, Zoom::Out, "Zoom image out"),
        (&more, Zoom::In, "Zoom image in"),
    ] {
        button.set_tooltip_text(Some(tooltip));
        button.set_focus_on_click(false);
        let update = update.clone();
        button.connect_clicked(move |_| update(command));
        controls.append(button);
    }
    update(Zoom::Fit);
    view.set_child(Some(&content));
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn zoom_reuses_the_texture_and_fit_restores_the_viewport() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    use gtk::gdk_pixbuf::{Colorspace, Pixbuf};

    in_private_trash_session(
        "inspect::image_view::zoom_reuses_the_texture_and_fit_restores_the_viewport",
        |_| {
            gtk::init().unwrap();
            let view = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vscrollbar_policy(gtk::PolicyType::Never)
                .build();
            let window = gtk::Window::builder()
                .default_width(480)
                .default_height(280)
                .child(&view)
                .build();
            let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, 900, 600).unwrap();
            pixels.fill(0x00ff00ff);
            let texture = gdk::Texture::for_pixbuf(&pixels);
            let weak = texture.downgrade();
            show(&view, texture, Some("sample.jpg"));
            window.present();
            let picture = find(view.upcast_ref(), &|_: &gtk::Picture| true).unwrap();
            let click = |tip: &str| {
                find(view.upcast_ref(), &|b: &gtk::Button| {
                    b.tooltip_text().as_deref() == Some(tip)
                })
                .unwrap()
                .emit_clicked();
            };
            wait_for(|| picture.width() > 0 && picture.width() < 900);
            assert_eq!(picture.alternative_text().as_deref(), Some("sample.jpg"));
            click("Actual size");
            wait_for(|| picture.width() == 900 && picture.height() == 600);
            click("Zoom image in");
            wait_for(|| picture.width() == 1125);
            click("Zoom image out");
            click("Zoom image out");
            wait_for(|| picture.width() == 720);
            click("Fit image to pane");
            wait_for(|| picture.width() < 900 && picture.height() < 600);
            assert_eq!(
                picture.paintable().and_downcast::<gdk::Texture>(),
                weak.upgrade()
            );
            drop(picture);
            view.set_child(gtk::Widget::NONE);
            wait_for(|| weak.upgrade().is_none());
            let tiny = Pixbuf::new(Colorspace::Rgb, false, 8, 1, 1).unwrap();
            tiny.fill(0x00ff00ff);
            show(&view, gdk::Texture::for_pixbuf(&tiny), None);
            let more = find(view.upcast_ref(), &|b: &gtk::Button| {
                b.tooltip_text().as_deref() == Some("Zoom image in")
            })
            .unwrap();
            wait_for(|| more.is_mapped() && !more.is_sensitive());
            click("Actual size");
            assert!(more.is_sensitive());
            window.close();
        },
    );
}
