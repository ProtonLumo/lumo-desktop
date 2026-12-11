use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use log::{info, warn};
use tauri::{Manager, WebviewWindow};

use super::{FileHandoff, Source, MAX_FILE_BYTES};

struct Handed {
    name: String,
    mime: String,
    source: Source,
}

enum Gesture {
    Drop { x: f64, y: f64 },
    Paste,
}

fn hand_off_paths(window: &WebviewWindow, paths: &[PathBuf], gesture: Gesture) {
    let (fitting, too_large): (Vec<_>, Vec<_>) = paths.iter().partition(|path| {
        path.metadata()
            .is_ok_and(|metadata| metadata.len() <= MAX_FILE_BYTES)
    });
    if !too_large.is_empty() {
        warn!(
            "skipped {} file(s) over the {MAX_FILE_BYTES} byte limit",
            too_large.len()
        );
        say_too_large(window);
    }
    let files = fitting
        .into_iter()
        .map(|path| Handed {
            name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            mime: mime_type(path),
            source: Source::Path(path.clone()),
        })
        .collect();
    hand_off(window, files, gesture);
}

/// The web app has a notice for this, but it never sees a file that is not handed over. Built
/// with GTK directly: the dialog plugin repeats its title as both window title and heading.
fn say_too_large(window: &WebviewWindow) {
    use gtk::prelude::{DialogExt, GtkWindowExt, MessageDialogExt, WidgetExt};

    let dialog = gtk::MessageDialog::new(
        window.gtk_window().ok().as_ref(),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Info,
        gtk::ButtonsType::Ok,
        "File too large",
    );
    dialog.set_secondary_text(Some(&format!(
        "The maximum size is {} MB.",
        MAX_FILE_BYTES / (1024 * 1024)
    )));
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.show();
}

fn hand_off(window: &WebviewWindow, files: Vec<Handed>, gesture: Gesture) {
    if files.is_empty() {
        return;
    }
    let handoff = window.state::<FileHandoff>();
    let Ok(mut pending) = handoff.0.lock() else {
        return;
    };
    pending.clear();
    let files: Vec<_> = files
        .into_iter()
        .map(|file| {
            let id = uuid::Uuid::new_v4().to_string();
            pending.insert(id.clone(), file.source);
            serde_json::json!({ "id": id, "name": file.name, "type": file.mime })
        })
        .collect();
    drop(pending);

    let payload = match gesture {
        Gesture::Drop { x, y } => {
            serde_json::json!({ "kind": "drop", "x": x, "y": y, "files": files })
        }
        Gesture::Paste => serde_json::json!({ "kind": "paste", "files": files }),
    };
    info!(
        "handing {} file(s) to the page from a {}",
        files.len(),
        payload["kind"].as_str().unwrap_or_default()
    );
    if window
        .eval(format!("window.__lumoFileHandoff?.({payload});"))
        .is_err()
    {
        warn!("could not hand files to the page");
    }
}

/// Takes over file drops, and pasting while the clipboard holds files or an image: WebKit would
/// insert file paths as text and drop image data. Pasting covers Ctrl+V, Shift+Insert and the
/// context menu's Paste.
pub fn install(window: &WebviewWindow) {
    use gtk::gdk::{keys::constants, ModifierType};
    use gtk::gio::prelude::ActionExt;
    use gtk::glib::Propagation;
    use gtk::prelude::WidgetExt;
    use webkit2gtk::{
        ContextMenuAction, ContextMenuExt, ContextMenuItem, ContextMenuItemExt, WebViewExt,
    };

    let handle = window.clone();
    if let Err(e) = window.with_webview(move |webview| {
        let view = webview.inner();

        // WebKit asks for the dragged data while the pointer is over the view. The files in the
        // answer are kept for the drop, which these handlers see before WebKit's own. Tauri's
        // drag-drop handler is not used: it sends the paths to the page.
        let dragged: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
        view.connect_drag_data_received({
            let dragged = dragged.clone();
            move |_, _, _, _, data, _, _| {
                let files = local_files(data.uris());
                if !files.is_empty() {
                    *dragged.borrow_mut() = files;
                }
            }
        });
        view.connect_drag_leave({
            let dragged = dragged.clone();
            move |_, _, _| {
                // GTK emits drag-leave right before drag-drop, so forget the files only once idle.
                let dragged = dragged.clone();
                gtk::glib::idle_add_local_once(move || dragged.borrow_mut().clear());
            }
        });
        view.connect_drag_drop({
            let handle = handle.clone();
            move |_, context, x, y, time| {
                let files = std::mem::take(&mut *dragged.borrow_mut());
                if files.is_empty() {
                    return false;
                }
                context.drop_finish(true, time);
                // GTK's widget coordinates are logical, which match CSS pixels.
                let gesture = Gesture::Drop {
                    x: x.into(),
                    y: y.into(),
                };
                hand_off_paths(&handle, &files, gesture);
                true
            }
        });

        let shortcut_modifiers = gtk::accelerator_get_default_mod_mask();
        // Runs before WebKit's own key handler.
        view.connect_key_press_event({
            let handle = handle.clone();
            move |view, event| {
                let modifiers = event.state() & shortcut_modifiers;
                let key = event.keyval();
                let paste = (modifiers == ModifierType::CONTROL_MASK
                    && key.to_lower() == constants::v)
                    || (modifiers == ModifierType::SHIFT_MASK && key == constants::Insert);
                if paste && view.has_focus() && paste_clipboard(&handle) {
                    Propagation::Stop
                } else {
                    Propagation::Proceed
                }
            }
        });
        // WebKit's Paste item runs its paste command directly, so it is swapped for one that
        // tries the handoff first.
        view.connect_context_menu(move |view, menu, _, _| {
            let Some((position, stock)) = menu
                .items()
                .into_iter()
                .enumerate()
                .find(|(_, item)| item.stock_action() == ContextMenuAction::Paste)
            else {
                return false;
            };
            let action = gtk::gio::SimpleAction::new("paste", None);
            action.set_enabled(stock.gaction().map_or(true, |stock| stock.is_enabled()));
            action.connect_activate({
                let (view, handle) = (view.clone(), handle.clone());
                move |_, _| {
                    if !paste_clipboard(&handle) {
                        view.execute_editing_command("Paste");
                    }
                }
            });
            let label = stock_label(&stock).unwrap_or_else(|| "_Paste".into());
            menu.remove(&stock);
            menu.insert(
                &ContextMenuItem::from_gaction(&action, &label, None),
                position as i32,
            );
            false
        });
    }) {
        warn!("could not hook file drops and pastes: {e}");
    }
}

/// The regular local files among `uris`.
fn local_files<U: AsRef<str>>(uris: impl IntoIterator<Item = U>) -> Vec<PathBuf> {
    uris.into_iter()
        .filter_map(|uri| gtk::glib::filename_from_uri(uri.as_ref()).ok())
        .map(|(path, _)| path)
        .filter(|path| path.is_file())
        .collect()
}

/// The stock item's localized label. The bindings leave out the `GtkAction` that carries it.
fn stock_label(item: &webkit2gtk::ContextMenuItem) -> Option<String> {
    use gtk::glib::translate::{from_glib_none, ToGlibPtr};

    unsafe {
        let action = webkit2gtk::ffi::webkit_context_menu_item_get_action(item.to_glib_none().0);
        if action.is_null() {
            return None;
        }
        from_glib_none(gtk::ffi::gtk_action_get_label(action))
    }
}

/// Hands the clipboard's files, or its image, to the page; false when it holds neither. An image
/// is taken only when the clipboard has no text, so copied rich text still pastes as text.
fn paste_clipboard(window: &WebviewWindow) -> bool {
    let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
    let mut files = local_files(clipboard.wait_for_uris());
    if files.is_empty() {
        // GNOME's desktop icons offer copied files only this way: an action, then URIs.
        let copied_files = gtk::gdk::Atom::intern("x-special/gnome-copied-files");
        if let Some(contents) = clipboard.wait_for_contents(&copied_files) {
            files = local_files(String::from_utf8_lossy(&contents.data()).lines());
        }
    }
    if !files.is_empty() {
        hand_off_paths(window, &files, Gesture::Paste);
        return true;
    }
    if clipboard.wait_is_text_available() {
        return false;
    }
    let Some(png) = clipboard
        .wait_for_image()
        .and_then(|image| image.save_to_bufferv("png", &[]).ok())
    else {
        return false;
    };
    if png.len() as u64 > MAX_FILE_BYTES {
        warn!("skipped a copied image over the {MAX_FILE_BYTES} byte limit");
        say_too_large(window);
        return true;
    }
    let image = Handed {
        name: "image.png".into(),
        mime: "image/png".into(),
        source: Source::Png(png),
    };
    hand_off(window, vec![image], Gesture::Paste);
    true
}

/// Queried from the file rather than guessed from its name: where several types claim an
/// extension, as `.png` on newer shared-mime-info, a name-only guess with no data to sniff
/// answers `application/x-zerosize`.
fn mime_type(path: &Path) -> String {
    use gtk::gio::prelude::FileExt;

    gtk::gio::File::for_path(path)
        .query_info(
            gtk::gio::FILE_ATTRIBUTE_STANDARD_CONTENT_TYPE,
            gtk::gio::FileQueryInfoFlags::NONE,
            gtk::gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|info| info.content_type())
        .and_then(|content_type| gtk::gio::content_type_get_mime_type(&content_type))
        .map(|mime| mime.to_string())
        .unwrap_or_default()
}
