use tauri::{AppHandle, Builder, Runtime, Wry};

#[derive(Default)]
pub struct UpdateState;

pub fn init(builder: Builder<Wry>) -> Builder<Wry> {
    builder
}

pub fn is_required<R: Runtime>(_app: &AppHandle<R>) -> bool {
    false
}

pub async fn check_and_prompt(_app: &AppHandle) {}

pub fn startup(app: &AppHandle) {
    if crate::e2e_testing_enabled() {
        return;
    }
    if let Err(error) = crate::main_window::show(app) {
        log::warn!("Could not show main window: {error}");
    }
}
