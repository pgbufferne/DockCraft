//! Abstraction du bureau : un trait [`DesktopBackend`] et un backend par plateforme.
//!
//! | Cible                     | Module      | État        |
//! |---------------------------|-------------|-------------|
//! | Linux X11 (Xorg/Muffin)   | [`x11`]     | **complet** |
//! | Linux Wayland (wlroots-like) | `wayland` | fenêtres (foreign-toplevel) + dock (layer-shell, via `dockcraft-layer-host`) |
//! | Linux Wayland (GNOME)     | `gnome`     | fenêtres via l'extension D-Bus `org.dockcraft.Shell1`, placement via XWayland |
//! | Windows 10/11             | `win32`     | fenêtres, AppBar, icônes, catalogue `.lnk` (phase 3, à tester) |
//!
//! Contrat commun ([`DesktopBackend`]) : pixels physiques, absolus, sauf `set_input_region`, `set_dodge_rect` et
//! `set_window_icon_geometry` (locaux à la surface du Dock). `stacking_order` rend une valeur opaque : sous Wayland avec
//! `dockcraft_dock_v1` v2, la sentinelle `[WindowId(u64::MAX)]`.

pub mod autostart;
pub mod backend;
#[cfg(unix)]
pub mod desktop_entry;
pub mod dialog;
pub mod files;
#[cfg(all(target_os = "linux", feature = "gnome"))]
pub mod gnome;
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
pub mod window;
#[cfg(all(target_os = "linux", feature = "x11"))]
pub mod x11;

pub use backend::*;

/// Backend demandé par l'utilisateur (`--backend`, variable `DOCKCRAFT_BACKEND`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendChoice {
    /// Wayland si le compositeur annonce `zwlr_layer_shell_v1` **et** `zwlr_foreign_toplevel_management_v1`, sinon X11.
    #[default]
    Auto,
    X11,
    Wayland,
    /// Pont GNOME Shell (`org.dockcraft.Shell1`) ; le placement du Dock passe par XWayland.
    Gnome,
}

impl BackendChoice {
    /// Variable d'environnement lue quand `--backend` n'est pas précisé.
    pub const ENV_VAR: &'static str = "DOCKCRAFT_BACKEND";

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::X11 => "x11",
            Self::Wayland => "wayland",
            Self::Gnome => "gnome",
        }
    }

    /// Un choix explicite en ligne de commande l'emporte sur `DOCKCRAFT_BACKEND` ; `Auto` laisse la main à l'environnement.
    pub fn resolve(cli: Self) -> Result<Self> {
        Self::resolve_with(cli, std::env::var(Self::ENV_VAR).ok().as_deref())
    }

    fn resolve_with(cli: Self, env: Option<&str>) -> Result<Self> {
        if cli != Self::Auto {
            return Ok(cli);
        }
        match env.map(str::trim).filter(|v| !v.is_empty()) {
            Some(v) => v.parse().map_err(|e: String| BackendError::Connection(format!("{}: {e}", Self::ENV_VAR))),
            None => Ok(Self::Auto),
        }
    }
}

impl std::str::FromStr for BackendChoice {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "x11" => Ok(Self::X11),
            "wayland" => Ok(Self::Wayland),
            "gnome" => Ok(Self::Gnome),
            other => Err(format!("« {other} » n'est pas un backend connu (auto, x11, wayland, gnome)")),
        }
    }
}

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

/// Un compositeur Wayland peut-il porter un dock ? `struts` = `zwlr_layer_shell_v1` (zone exclusive),
/// `window_list` = `zwlr_foreign_toplevel_management_v1` (liste des fenêtres).
// TODO : remplacer par `wayland::probe()` (sondage des globaux sans thread ni connexion persistante) dès qu'il existe.
#[cfg(unix)]
fn wayland_can_dock(c: &Capabilities) -> bool {
    docking_protocols(c.struts, c.window_list)
}

#[cfg(unix)]
fn docking_protocols(layer_shell: bool, foreign_toplevel: bool) -> bool {
    layer_shell && foreign_toplevel
}

#[cfg(unix)]
fn env_is_set(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|v| !v.is_empty())
}

#[cfg(all(target_os = "linux", feature = "wayland"))]
fn connect_wayland(index: std::sync::Arc<DesktopIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    Ok(std::sync::Arc::new(wayland::WaylandBackend::connect(index)?))
}

#[cfg(all(unix, not(all(target_os = "linux", feature = "wayland"))))]
fn connect_wayland(_: std::sync::Arc<DesktopIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    Err(BackendError::Connection("backend Wayland non compilé (fonctionnalité `wayland` de dockcraft-platform)".into()))
}

#[cfg(all(target_os = "linux", feature = "gnome"))]
fn connect_gnome(index: std::sync::Arc<DesktopIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    let backend = gnome::GnomeBackend::connect(index.clone())?;
    let docking = connect_x11(index).inspect_err(|e| tracing::warn!("pont GNOME sans XWayland, placement impossible : {e}")).ok();
    Ok(std::sync::Arc::new(backend.with_docking(docking)))
}

#[cfg(all(unix, not(all(target_os = "linux", feature = "gnome"))))]
fn connect_gnome(_: std::sync::Arc<DesktopIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    Err(BackendError::Connection("backend GNOME non compilé (fonctionnalité `gnome` de dockcraft-platform)".into()))
}

#[cfg(all(target_os = "linux", feature = "x11"))]
fn connect_x11(index: std::sync::Arc<DesktopIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    if !env_is_set("DISPLAY") {
        return Err(BackendError::Connection(
            "DISPLAY est absent : ni serveur X11 ni XWayland à utiliser (sous Wayland, le compositeur doit annoncer zwlr_layer_shell_v1 et zwlr_foreign_toplevel_management_v1)".into(),
        ));
    }
    Ok(std::sync::Arc::new(x11::X11Backend::connect(index)?))
}

#[cfg(all(unix, not(all(target_os = "linux", feature = "x11"))))]
fn connect_x11(_: std::sync::Arc<DesktopIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    Err(BackendError::Connection("backend X11 non compilé (fonctionnalité `x11` de dockcraft-platform)".into()))
}

/// Choisit le backend avec le choix par défaut (`Auto`, ou `DOCKCRAFT_BACKEND`). Voir [`create_backend_with`].
#[cfg(unix)]
pub fn create_backend(index: std::sync::Arc<DesktopIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    create_backend_with(index, BackendChoice::Auto)
}

/// Règle de sélection, dans l'ordre :
/// 1. choix explicite : `--backend x11|wayland|gnome`, sinon `DOCKCRAFT_BACKEND=x11|wayland|gnome` (jamais de repli silencieux) ;
/// 2. sinon Wayland, seulement si le compositeur annonce `zwlr_layer_shell_v1` **et** `zwlr_foreign_toplevel_management_v1` ;
/// 3. sinon le pont GNOME, si `WAYLAND_DISPLAY` est défini et que `org.dockcraft.Shell1` répond en API 2 ;
/// 4. sinon X11 (XWayland compris) ; sans `DISPLAY`, c'est une erreur explicite.
///
/// Un Wayland forcé exige au moins `zwlr_layer_shell_v1` ; sans `zwlr_foreign_toplevel_management_v1`, le dock démarre sans liste de fenêtres.
#[cfg(unix)]
pub fn create_backend_with(index: std::sync::Arc<DesktopIndex>, choice: BackendChoice) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    match BackendChoice::resolve(choice)? {
        BackendChoice::X11 => connect_x11(index),
        BackendChoice::Gnome => connect_gnome(index),
        BackendChoice::Wayland => {
            let backend = connect_wayland(index)?;
            let caps = backend.capabilities();
            if !caps.struts {
                return Err(BackendError::Unsupported { backend: "wayland", feature: "zwlr_layer_shell_v1" });
            }
            if !caps.window_list {
                tracing::warn!("le compositeur n'annonce pas zwlr_foreign_toplevel_management_v1 : le dock n'aura pas la liste des fenêtres");
            }
            Ok(backend)
        }
        BackendChoice::Auto => {
            if env_is_set("WAYLAND_DISPLAY") {
                match connect_wayland(index.clone()) {
                    Ok(backend) if wayland_can_dock(&backend.capabilities()) => return Ok(backend),
                    Ok(_) => tracing::info!("compositeur sans zwlr_layer_shell_v1 + zwlr_foreign_toplevel_management_v1"),
                    Err(e) => tracing::info!("Wayland indisponible ({e})"),
                }
                match connect_gnome(index.clone()) {
                    Ok(backend) => return Ok(backend),
                    Err(e) => tracing::info!("pont GNOME indisponible ({e}) : repli sur X11"),
                }
            }
            connect_x11(index)
        }
    }
}

#[cfg(windows)]
pub fn create_backend(index: std::sync::Arc<AppIndex>) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    create_backend_with(index, BackendChoice::Auto)
}

/// Sous Windows, seul `Auto` a un sens (`x11` / `wayland` / `gnome` : `Unsupported`).
#[cfg(windows)]
pub fn create_backend_with(index: std::sync::Arc<AppIndex>, choice: BackendChoice) -> Result<std::sync::Arc<dyn DesktopBackend>> {
    match BackendChoice::resolve(choice)? {
        BackendChoice::Auto => Ok(std::sync::Arc::new(win32::WindowsBackend::new(index)?)),
        other => Err(BackendError::Unsupported { backend: "win32", feature: other.name() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_names_are_parsed() {
        assert_eq!("x11".parse(), Ok(BackendChoice::X11));
        assert_eq!(" Wayland ".parse(), Ok(BackendChoice::Wayland));
        assert_eq!("gnome".parse(), Ok(BackendChoice::Gnome));
        assert_eq!("AUTO".parse(), Ok(BackendChoice::Auto));
        assert!("mir".parse::<BackendChoice>().is_err());
    }

    #[test]
    fn explicit_cli_choice_beats_the_environment() {
        assert_eq!(BackendChoice::resolve_with(BackendChoice::X11, Some("wayland")).unwrap(), BackendChoice::X11);
        assert_eq!(BackendChoice::resolve_with(BackendChoice::Auto, Some("wayland")).unwrap(), BackendChoice::Wayland);
        assert_eq!(BackendChoice::resolve_with(BackendChoice::Auto, Some("gnome")).unwrap(), BackendChoice::Gnome);
        assert_eq!(BackendChoice::resolve_with(BackendChoice::Auto, Some("  ")).unwrap(), BackendChoice::Auto);
        assert_eq!(BackendChoice::resolve_with(BackendChoice::Auto, None).unwrap(), BackendChoice::Auto);
        assert!(BackendChoice::resolve_with(BackendChoice::Auto, Some("mir")).is_err(), "valeur inconnue : erreur, pas de repli silencieux");
    }

    #[cfg(unix)]
    #[test]
    fn wayland_needs_layer_shell_and_foreign_toplevel() {
        assert!(docking_protocols(true, true));
        assert!(!docking_protocols(true, false));
        assert!(!docking_protocols(false, true));
    }
}
