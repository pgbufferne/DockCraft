//! Abstraction du bureau : un trait [`DesktopBackend`] et un backend par plateforme.
//!
//! | Cible                     | Module      | État        |
//! |---------------------------|-------------|-------------|
//! | Linux X11 (Xorg/Muffin)   | [`x11`]     | **complet** |
//! | Linux Wayland             | `wayland`   | stub (phase 2) |
//! | Windows 10/11             | `win32`     | stub (phase 3) |

pub mod backend;
#[cfg(unix)]
pub mod desktop_entry;
#[cfg(unix)]
pub mod icons;
#[cfg(unix)]
pub mod launch;

#[cfg(all(target_os = "linux", feature = "x11"))]
pub mod x11;
#[cfg(all(target_os = "linux", feature = "wayland"))]
pub mod wayland;
#[cfg(windows)]
pub mod win32;

pub use backend::*;

/// Transport IPC de la plateforme (`default_socket_path`, `serve`, `request`) : socket Unix ou named pipe.
#[cfg(unix)]
pub use dockcraft_core::ipc::transport as ipc_transport;
#[cfg(windows)]
pub use win32::pipe as ipc_transport;

#[cfg(unix)]
pub use desktop_entry::{DesktopEntry, DesktopIndex, WindowHints};

/// Choisit le backend selon la session : Wayland natif si `WAYLAND_DISPLAY` est défini
/// *sans* `DISPLAY`, sinon X11 (y compris XWayland).
#[cfg(unix)]
pub fn create_backend(index: std::sync::Arc<DesktopIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    let has = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());

    #[cfg(all(target_os = "linux", feature = "wayland"))]
    if has("WAYLAND_DISPLAY") && !has("DISPLAY") {
        return Ok(std::sync::Arc::new(wayland::WaylandBackend::connect(index)?));
    }
    #[cfg(all(target_os = "linux", feature = "x11"))]
    if has("DISPLAY") {
        return Ok(std::sync::Arc::new(x11::X11Backend::connect(index)?));
    }
    let _ = (has, index);
    Err(BackendError::Connection("aucune session graphique détectée (DISPLAY / WAYLAND_DISPLAY) ou backend non compilé".into()))
}

#[cfg(windows)]
pub fn create_backend() -> Result<std::sync::Arc<dyn DesktopBackend>> {
    Ok(std::sync::Arc::new(win32::WindowsBackend::new()?))
}
