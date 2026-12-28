//! NVIDIA's explicit sync on Wayland ends the app at startup with "Error 71
//! (Protocol error) dispatching to Wayland display" (google/capsem#403).

use std::ffi::OsStr;
use std::path::Path;

/// The driver's own switch. Rendering stays on the GPU, unlike with
/// WebKit's `WEBKIT_DISABLE_DMABUF_RENDERER`.
const DISABLE_EXPLICIT_SYNC: &str = "__NV_DISABLE_EXPLICIT_SYNC";

/// Turn explicit sync off for this app when it would crash it. The driver
/// reads the variable, so call this before any thread or window exists. A
/// value the user set, including `0`, is kept.
pub(crate) fn avoid_startup_crash() {
    let wayland = std::env::var_os("WAYLAND_DISPLAY");
    let chosen = std::env::var_os(DISABLE_EXPLICIT_SYNC);
    let driver = Path::new("/sys/module/nvidia").exists();
    if is_affected(driver, wayland.as_deref(), chosen.as_deref()) {
        std::env::set_var(DISABLE_EXPLICIT_SYNC, "1");
    }
}

fn is_affected(nvidia_driver: bool, wayland_display: Option<&OsStr>, chosen: Option<&OsStr>) -> bool {
    nvidia_driver && wayland_display.is_some_and(|display| !display.is_empty()) && chosen.is_none()
}

#[cfg(test)]
mod tests;
