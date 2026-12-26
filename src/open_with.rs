//! An explicit one-time launch. Keep the GFile captured by the context menu
//! even if a file monitor edit reorders the rows while the chooser is open.
use gtk::{gio, glib, prelude::*};

pub(super) mod multiple;
mod working_copy;
#[cfg(test)]
pub(crate) use working_copy::check_remote_edits;

const ATTRIBUTES: &str = "standard::type,standard::is-symlink,standard::content-type,standard::size,id::file,etag::value,time::modified,time::modified-usec,access::can-read";

async fn regular_file(file: &gio::File) -> Result<gio::FileInfo, glib::Error> {
    if !file.is_native() && !crate::inspect::remote(file) {
        return Err(glib::Error::new(
            gio::IOErrorEnum::InvalidArgument,
            "Unsupported file address.",
        ));
    }
    let info = file
        .query_info_future(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            glib::Priority::DEFAULT,
        )
        .await?;
    if crate::read_denied(&info) {
        return Err(glib::Error::new(
            gio::IOErrorEnum::PermissionDenied,
            "Permission denied. This file cannot be read.",
        ));
    }
    if info.file_type() != gio::FileType::Regular
        || info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
    {
        return Err(glib::Error::new(
            gio::IOErrorEnum::NotRegularFile,
            "Select a regular file to open.",
        ));
    }
    Ok(info)
}

fn check_revision(original: &gio::FileInfo, current: &gio::FileInfo) -> Result<(), glib::Error> {
    if current.attribute_string("id::file") != original.attribute_string("id::file")
        || current.attribute_string("etag::value") != original.attribute_string("etag::value")
        || current.has_attribute("standard::size") != original.has_attribute("standard::size")
        || (current.has_attribute("standard::size") && current.size() != original.size())
        || crate::network::revision(current) != crate::network::revision(original)
    {
        return Err(glib::Error::new(
            gio::IOErrorEnum::NotFound,
            "This file changed. Select it again to open the new version.",
        ));
    }
    Ok(())
}

async fn launch(
    file: &gio::File,
    original: &gio::FileInfo,
    app: &gio::AppInfo,
    context: &gio::AppLaunchContext,
) -> Result<(), glib::Error> {
    // A missing target must not cause an editor to create a new document.
    let current = regular_file(file).await?;
    check_revision(original, &current)?;
    if !file.is_native() && !app.supports_uris() {
        return Err(glib::Error::new(
            gio::IOErrorEnum::NotSupported,
            "This application needs a local copy.",
        ));
    }
    app.launch_uris_future(&[&file.uri()], Some(context))
        .await?;
    crate::places::library::remember(file);
    Ok(())
}

// Offer private working copies only when the account and revision are
// known. A user-managed download remains available for other backends.
async fn download(
    parent: &gtk::Window,
    file: &gio::File,
    original: &gio::FileInfo,
    app: Option<&gio::AppInfo>,
) -> Result<(), glib::Error> {
    let working = app.zip(working_copy::Copy::new(file, original));
    let mut explanation = format!(
        "{} requires a local file. Choose a download folder to keep your own copy.",
        file.parse_name()
    );
    if let Some((_, copy)) = &working {
        explanation.push_str(&format!(
            "\n\nOpen a private working copy at {}. Return here to upload edits under a new name or remove the copy.",
            copy.path().display()
        ));
    }
    let dialog = gtk::MessageDialog::builder()
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .text("Download a local copy?")
        .secondary_text(explanation)
        .build();
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Choose Folder…", gtk::ResponseType::Accept);
    if working.is_some() {
        dialog.add_button("Working Copy…", gtk::ResponseType::Apply);
    }
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let answer = dialog.run_future().await;
    dialog.close();
    if answer == gtk::ResponseType::Apply
        && parent.is_visible()
        && let Some((app, copy)) = working
    {
        return working_copy::manage(parent, file, app, copy).await;
    }
    if answer != gtk::ResponseType::Accept || !parent.is_visible() {
        return Ok(());
    }
    let chooser = gtk::FileChooserNative::new(
        Some("Download to a local folder"),
        Some(parent),
        gtk::FileChooserAction::SelectFolder,
        Some("Download"),
        Some("Cancel"),
    );
    chooser.set_modal(true);
    crate::style::dialog::folders_only(&chooser);
    let answer = chooser.run_future().await;
    let destination = chooser.file().filter(|f| f.is_native());
    chooser.destroy();
    if answer == gtk::ResponseType::Accept && parent.is_visible() {
        let destination = destination.ok_or_else(|| {
            glib::Error::new(
                gio::IOErrorEnum::NotSupported,
                "Choose a local folder for the download.",
            )
        })?;
        check_revision(original, &regular_file(file).await?)?;
        crate::network::submit(parent, vec![file.clone()], destination, false);
    }
    Ok(())
}

pub(crate) async fn open_remote(parent: &gtk::Window, file: &gio::File) -> Result<(), glib::Error> {
    let info = regular_file(file).await?;
    let handler = file
        .query_default_handler_future(glib::Priority::DEFAULT)
        .await;
    if !parent.is_visible() {
        return Ok(());
    }
    match handler {
        Ok(app) if app.supports_uris() => {
            let context = gtk::prelude::WidgetExt::display(parent).app_launch_context();
            launch(file, &info, &app, context.upcast_ref()).await
        }
        Ok(app) => download(parent, file, &info, Some(&app)).await,
        Err(e)
            if e.matches(gio::IOErrorEnum::NotSupported)
                || e.matches(gio::IOErrorEnum::NotFound) =>
        {
            download(parent, file, &info, None).await
        }
        Err(e) => Err(e),
    }
}

async fn prompt(parent: &gtk::Window, file: &gio::File) -> Result<(), glib::Error> {
    let info = regular_file(file).await?;
    if !parent.is_visible() {
        return Ok(());
    }

    // Using the chooser widget directly lets the desktop supply its list
    // without writing a default or last-used association on acceptance.
    let chooser = gtk::AppChooserWidget::builder()
        .content_type(
            info.content_type()
                .as_deref()
                .unwrap_or("application/octet-stream"),
        )
        .show_recommended(true)
        .show_fallback(true)
        .show_other(true)
        .default_text("No installed application can open this file.")
        .vexpand(true)
        .build();
    let dialog = gtk::Dialog::builder()
        .title("Open With")
        .transient_for(parent)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(460)
        .default_height(420)
        .build();
    let path = gtk::Label::builder()
        .label(file.parse_name())
        .ellipsize(gtk::pango::EllipsizeMode::Start)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .build();
    dialog.content_area().append(&path);
    dialog.content_area().append(&chooser);
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    let open = dialog.add_button("Open", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    open.set_sensitive(chooser.app_info().is_some());
    chooser.connect_application_selected(move |_, _| open.set_sensitive(true));
    chooser.connect_application_activated(glib::clone!(
        #[weak]
        dialog,
        move |_, _| dialog.response(gtk::ResponseType::Accept)
    ));
    let response = dialog.run_future().await;
    let selected = chooser.app_info();
    dialog.close();
    if response == gtk::ResponseType::Accept {
        let app = selected.ok_or_else(|| {
            glib::Error::new(
                gio::IOErrorEnum::NotFound,
                "The selected application is no longer available.",
            )
        })?;
        if !file.is_native() && !app.supports_uris() {
            return download(parent, file, &info, Some(&app)).await;
        }
        let context = gtk::prelude::WidgetExt::display(parent).app_launch_context();
        launch(file, &info, &app, context.upcast_ref()).await?;
    }
    Ok(())
}

pub(super) fn choose(list: &gtk::Widget, file: gio::File) {
    let Some(parent) = list.root().and_downcast::<gtk::Window>() else {
        return;
    };
    glib::spawn_future_local(async move {
        if let Err(error) = prompt(&parent, &file).await
            && parent.is_visible()
        {
            let message = gtk::MessageDialog::builder()
                .transient_for(&parent)
                .modal(true)
                .destroy_with_parent(true)
                .text("Could not open file")
                .secondary_text(format!("{}\n{error}", file.parse_name()))
                .buttons(gtk::ButtonsType::Close)
                .build();
            message.connect_response(|message, _| message.close());
            message.present();
        }
    });
}

#[cfg(test)]
mod tests;
