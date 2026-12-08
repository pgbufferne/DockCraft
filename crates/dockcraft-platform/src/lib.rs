//! Abstraction du bureau : un trait [`DesktopBackend`] et un backend par plateforme.
//!
//! | Cible                     | Module      | État        |
//! |---------------------------|-------------|-------------|
//! | Linux X11 (Xorg/Muffin)   | [`x11`]     | **complet** |
//! | Linux Wayland             | `wayland`   | stub (phase 2) |
//! | Windows 10/11             | `win32`     | fenêtres, AppBar, icônes, catalogue `.lnk` (phase 3, à tester) |

pub mod autostart;
pub mod backend;
#[cfg(unix)]
pub mod desktop_entry;
#[cfg(unix)]
pub mod icons;
#[cfg(unix)]
pub mod launch;
#[cfg(unix)]
pub mod trash;
#[cfg(all(target_os = "linux", feature = "wayland"))]
pub mod wayland;
#[cfg(windows)]
pub mod win32;
#[cfg(all(target_os = "linux", feature = "x11"))]
pub mod x11;

pub use backend::*;

/// Transport IPC de la plateforme (`default_socket_path`, `serve`, `request`) : socket Unix ou named pipe.
#[cfg(unix)]
pub use dockcraft_core::ipc::transport as ipc_transport;
/// Rattache le processus à la console du terminal qui l'a lancé (sortie de la CLI sous Windows).
#[cfg(windows)]
pub use win32::console::attach_parent_console;
#[cfg(windows)]
pub use win32::pipe as ipc_transport;

#[cfg(unix)]
pub use desktop_entry::{DesktopEntry, DesktopIndex, WindowHints};

// Noms neutres, identiques sur toutes les plateformes : `AppIndex::load()`, `.get()`, `.entries()`…
// (l'UI peut s'y référer sans `cfg`). `launch` et `icons` existent aussi sous Windows, avec les mêmes fonctions.
#[cfg(unix)]
pub use desktop_entry::{DesktopEntry as AppEntry, DesktopIndex as AppIndex, split_exec as split_command};
#[cfg(windows)]
pub use win32::{APP_ID_SUFFIX, AppAction, AppEntry, WindowsCatalog as AppIndex, launch, launch::split_command, shell_icons as icons};
#[cfg(windows)]
pub mod desktop_entry {
    pub fn split_exec(_: &str) -> Vec<String> {
        vec![]
    }
}

#[cfg(windows)]
pub use win32::trash;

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
pub fn create_backend(index: std::sync::Arc<AppIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    Ok(std::sync::Arc::new(win32::WindowsBackend::new(index)?))
}
