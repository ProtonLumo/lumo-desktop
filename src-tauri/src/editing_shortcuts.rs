//! Temporary workaround for missing Linux undo/redo shortcut bindings:
//! https://github.com/tauri-apps/tauri/issues/16299
//!
//! Remove this plugin once the supported Tauri/WebKitGTK versions provide these shortcuts
//! natively, after verifying that page editors still get first refusal.

use gtk::gdk::{keys::constants, ModifierType};
use gtk::glib::prelude::*;
use gtk::prelude::WidgetExt;
use log::warn;
use tauri::plugin::{Builder, TauriPlugin};
use tauri::Runtime;
use webkit2gtk::WebViewExt;

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("editing-shortcuts")
        .on_webview_ready(|webview| {
            if let Err(error) = webview.with_webview(|native| install(&native.inner())) {
                warn!("could not install editing shortcuts: {error}");
            }
        })
        .build()
}

fn install(view: &webkit2gtk::WebView) {
    // WebKit handles keys asynchronously and replays only unhandled events. Running after
    // its default GTK handler lets page editors keep their own undo/redo implementation.
    let shortcut_modifiers = gtk::accelerator_get_default_mod_mask();
    view.connect_local("key-press-event", true, move |values| {
        let view = values[0]
            .get::<webkit2gtk::WebView>()
            .expect("webview signal");
        let event = values[1].get::<gtk::gdk::Event>().expect("key event");
        let command = event
            .downcast_ref::<gtk::gdk::EventKey>()
            .and_then(|event| editing_command(event.keyval(), event.state() & shortcut_modifiers));
        if view.has_focus() {
            if let Some(command) = command {
                view.execute_editing_command(command);
                return Some(true.to_value());
            }
        }
        Some(false.to_value())
    });
}

fn editing_command(key: gtk::gdk::keys::Key, modifiers: ModifierType) -> Option<&'static str> {
    let key = key.to_lower();
    if modifiers == ModifierType::CONTROL_MASK {
        return match key {
            constants::z => Some("Undo"),
            constants::y => Some("Redo"),
            _ => None,
        };
    }
    if modifiers == ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK && key == constants::z {
        return Some("Redo");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_undo_and_both_redo_shortcuts() {
        let control = ModifierType::CONTROL_MASK;
        assert_eq!(editing_command(constants::z, control), Some("Undo"));
        assert_eq!(editing_command(constants::Z, control), Some("Undo"));
        assert_eq!(editing_command(constants::y, control), Some("Redo"));
        assert_eq!(
            editing_command(constants::Z, control | ModifierType::SHIFT_MASK),
            Some("Redo")
        );
    }

    #[test]
    fn preserves_other_shortcuts() {
        let control = ModifierType::CONTROL_MASK;
        for modifiers in [
            ModifierType::empty(),
            ModifierType::SHIFT_MASK,
            control | ModifierType::MOD1_MASK,
            control | ModifierType::SUPER_MASK,
            control | ModifierType::META_MASK,
        ] {
            assert_eq!(editing_command(constants::z, modifiers), None);
        }
        assert_eq!(editing_command(constants::x, control), None);
        assert_eq!(
            editing_command(constants::y, control | ModifierType::SHIFT_MASK),
            None
        );
    }
}
