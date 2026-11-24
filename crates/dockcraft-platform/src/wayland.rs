//! Backend Wayland — **phase 2** (stub structuré, non fonctionnel).
//!
//! Correspondance prévue avec les protocoles (via `smithay-client-toolkit`) :
//!
//! | Besoin du Dock                  | Protocole                                                         |
//! |---------------------------------|-------------------------------------------------------------------|
//! | Fenêtre ancrée, au-dessus       | `zwlr_layer_shell_v1` (couche `TOP`, ancrage bord + `exclusive_zone`) |
//! | Réserver l'espace (≈ struts)    | `exclusive_zone` de la surface layer-shell                        |
//! | Zone cliquable / traversante    | `wl_surface.set_input_region`                                     |
//! | Liste, focus, minimisation, fermeture | wlroots : `zwlr_foreign_toplevel_management_v1` ; KDE : `org_kde_plasma_window_management` ; COSMIC : `ext_foreign_toplevel_list_v1` + `zcosmic_toplevel_*` |
//! | Position/taille                 | ancrage + marges layer-shell (pas de placement absolu)            |
//!
//! GNOME/Mutter n'expose pas layer-shell : non ciblé.

use std::sync::{Arc, mpsc::Sender};

use dockcraft_core::{DockPosition, PxRect, WindowId};
use smithay_client_toolkit::reexports::client::Connection;

use crate::{backend::*, desktop_entry::DesktopIndex};

pub struct WaylandBackend {
    _conn: Connection,
    _index: Arc<DesktopIndex>,
}

fn unsupported<T>(feature: &'static str) -> Result<T> {
    Err(BackendError::Unsupported { backend: "wayland", feature })
}

impl WaylandBackend {
    /// Vérifie qu'un compositeur Wayland répond ; le reste viendra en phase 2.
    pub fn connect(index: Arc<DesktopIndex>) -> Result<Self> {
        let conn = Connection::connect_to_env().map_err(|e| BackendError::Connection(e.to_string()))?;
        Ok(Self { _conn: conn, _index: index })
    }
}

impl DesktopBackend for WaylandBackend {
    fn name(&self) -> &'static str {
        "wayland"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { struts: false, input_region: false, window_list: false, minimize: false }
    }
    fn screen_info(&self) -> Result<ScreenInfo> {
        unsupported("liste des moniteurs (xdg-output)")
    }
    fn setup_dock_window(&self, _: NativeWindowId, _: DockPosition) -> Result<()> {
        unsupported("surface layer-shell")
    }
    fn window_geometry(&self, _: NativeWindowId) -> Result<PxRect> {
        unsupported("géométrie de surface")
    }
    fn place_window(&self, _: NativeWindowId, _: PxRect) -> Result<()> {
        unsupported("placement (ancrage layer-shell)")
    }
    fn reserve_space(&self, _: NativeWindowId, _: Option<StrutReservation>) -> Result<()> {
        unsupported("exclusive_zone")
    }
    fn set_input_region(&self, _: NativeWindowId, _: Option<&[PxRect]>) -> Result<()> {
        unsupported("wl_surface.set_input_region")
    }
    fn snapshot(&self) -> Result<DesktopSnapshot> {
        unsupported("foreign-toplevel")
    }
    fn start_event_stream(&self, _: Sender<BackendEvent>, _: WakeFn) -> Result<()> {
        unsupported("foreign-toplevel (événements)")
    }
    fn activate_window(&self, _: WindowId) -> Result<()> {
        unsupported("activation de fenêtre")
    }
    fn minimize_window(&self, _: WindowId) -> Result<()> {
        unsupported("minimisation")
    }
    fn close_window(&self, _: WindowId) -> Result<()> {
        unsupported("fermeture")
    }
    fn window_icon(&self, _: WindowId, _: u32) -> Result<Option<IconImage>> {
        Ok(None) // pas d'équivalent de _NET_WM_ICON : on s'appuie sur app_id → .desktop
    }
}
