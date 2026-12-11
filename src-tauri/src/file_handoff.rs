//! WebKitGTK 2.50.3+ withholds dropped and pasted files from pages (CVE-2025-13947,
//! https://webkit.org/b/271957). The shell takes them from GTK instead, on a drop or a paste the
//! user made, and `webview/bridges/file-handoff.ts` replays them to the page as the event that
//! would have carried them. The page gets names and contents, never paths.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use base64::Engine;
use tauri::{State, Webview};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::install;

/// The web app's own attachment limit, `MAX_ASSET_SIZE` in the clients repo. A file is held in
/// memory several times over on its way to the page, so larger ones are never read.
const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;

/// Files from the latest gesture, by id, until the page takes them.
#[derive(Default)]
pub struct FileHandoff(Mutex<HashMap<String, Source>>);

/// Only Linux hands files off; elsewhere the command finds nothing to take.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Source {
    Path(PathBuf),
    Png(Vec<u8>),
}

/// Base64, not raw bytes: the web app's CSP blocks the `ipc:` scheme, and on the fallback IPC
/// Tauri sends raw bytes as a JSON array of numbers.
#[tauri::command]
pub async fn take_handed_off_file(
    webview: Webview,
    handoff: State<'_, FileHandoff>,
    id: String,
) -> Result<String, String> {
    if webview.label() != crate::main_window::LABEL {
        return Err("Files require the main webview".into());
    }
    let source = handoff
        .0
        .lock()
        .map_err(|_| "File handoff unavailable")?
        .remove(&id)
        .ok_or("File is no longer available")?;
    let bytes = match source {
        Source::Path(path) => tauri::async_runtime::spawn_blocking(move || {
            if path.metadata()?.len() > MAX_FILE_BYTES {
                return Err(std::io::Error::other("file is too large"));
            }
            std::fs::read(path)
        })
        .await
        .map_err(|_| "Could not read file")?
        .map_err(|e| format!("Could not read file: {e}"))?,
        Source::Png(png) => png,
    };
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}
