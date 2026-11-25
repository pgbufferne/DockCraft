//! Backend Wayland — **phase 2**.
//!
//! | Besoin du Dock                  | Protocole                                          | État |
//! |---------------------------------|----------------------------------------------------|------|
//! | Liste, focus, minimisation, fermeture | `zwlr_foreign_toplevel_management_v1` (wlroots, KDE ≥ 6 via plugin, COSMIC) | **fait** |
//! | Moniteurs                       | `wl_output` + `zxdg_output_manager_v1`             | **fait** (coordonnées *logiques*) |
//! | Fenêtre ancrée, au-dessus       | `zwlr_layer_shell_v1` (couche `TOP`)               | hôte dédié (à venir) |
//! | Réserver l'espace (≈ struts)    | `exclusive_zone` de la surface layer-shell         | hôte dédié (à venir) |
//! | Zone cliquable / traversante    | `wl_surface.set_input_region`                      | hôte dédié (à venir) |
//!
//! GNOME/Mutter n'expose ni layer-shell ni foreign-toplevel : non ciblé.
//!
//! # Architecture
//! Une connexion dédiée et un thread (`worker`) possèdent la file d'événements. L'UI ne parle jamais
//! au thread : elle lit l'instantané partagé (`Shared`) et émet ses requêtes (`activate`, `close`…)
//! directement sur les proxys, qui sont `Send + Sync`, puis vide le tampon de la connexion.
//!
//! Les identifiants de fenêtre (`WindowId`) sont des compteurs propres au backend : le protocole
//! n'en fournit pas.

mod worker;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
};

use dockcraft_core::{DockPosition, PxRect, WindowId};
use smithay_client_toolkit::reexports::{
    client::{Connection, protocol::wl_seat::WlSeat},
    protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1,
};

use crate::{backend::*, desktop_entry::DesktopIndex};

/// État partagé entre le thread Wayland et le reste du Dock.
#[derive(Default)]
pub(crate) struct Shared {
    snapshot: Mutex<DesktopSnapshot>,
    monitors: Mutex<Vec<MonitorInfo>>,
    sink: Mutex<Option<(Sender<BackendEvent>, WakeFn)>>,
    handles: Mutex<HashMap<u64, ZwlrForeignToplevelHandleV1>>,
    seat: Mutex<Option<WlSeat>>,
    has_toplevel: AtomicBool,
}

/// Verrou tolérant à l'empoisonnement : un thread paniqué ne doit pas figer le Dock.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// Envoie un événement à l'UI (s'il y a un abonné) et la réveille.
    pub(crate) fn notify(&self, ev: BackendEvent) {
        if let Some((tx, wake)) = lock(&self.sink).as_ref() {
            if tx.send(ev).is_ok() {
                wake();
            }
        }
    }
}

pub struct WaylandBackend {
    conn: Connection,
    shared: Arc<Shared>,
}

fn unsupported<T>(feature: &'static str) -> Result<T> {
    Err(BackendError::Unsupported { backend: "wayland", feature })
}

impl WaylandBackend {
    /// Se connecte au compositeur, lit les moniteurs et la liste initiale des fenêtres, puis
    /// démarre le thread d'événements.
    pub fn connect(index: Arc<DesktopIndex>) -> Result<Self> {
        let conn = Connection::connect_to_env().map_err(|e| BackendError::Connection(e.to_string()))?;
        let shared = Arc::new(Shared::default());
        worker::start(&conn, Arc::clone(&shared), index)?;
        Ok(Self { conn, shared })
    }

    fn toplevel(&self, id: WindowId) -> Result<ZwlrForeignToplevelHandleV1> {
        lock(&self.shared.handles).get(&id.0).cloned().ok_or(BackendError::NoSuchWindow(id.0))
    }

    fn require_toplevel(&self) -> Result<()> {
        if self.shared.has_toplevel.load(Ordering::Relaxed) {
            Ok(())
        } else {
            unsupported("zwlr_foreign_toplevel_management_v1 (absent du compositeur)")
        }
    }

    fn flush(&self) -> Result<()> {
        self.conn.flush().map_err(|e| BackendError::Protocol(e.to_string()))
    }
}

impl DesktopBackend for WaylandBackend {
    fn name(&self) -> &'static str {
        "wayland"
    }

    fn capabilities(&self) -> Capabilities {
        let toplevel = self.shared.has_toplevel.load(Ordering::Relaxed);
        Capabilities { struts: false, input_region: false, window_list: toplevel, minimize: toplevel }
    }

    /// Les coordonnées sont **logiques** (espace du compositeur), pas physiques comme sous X11 :
    /// c'est l'hôte layer-shell qui applique le facteur d'échelle. Wayland n'a pas de moniteur
    /// « principal » : le premier annoncé joue ce rôle.
    fn screen_info(&self) -> Result<ScreenInfo> {
        let monitors = lock(&self.shared.monitors).clone();
        if monitors.is_empty() {
            return Err(BackendError::Protocol("aucun écran annoncé par le compositeur".into()));
        }
        let (w, h) = monitors.iter().fold((0, 0), |(w, h), m| (w.max(m.rect.right().max(0) as u32), h.max(m.rect.bottom().max(0) as u32)));
        Ok(ScreenInfo { size: (w, h), monitors })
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
        self.require_toplevel()?;
        Ok(lock(&self.shared.snapshot).clone())
    }

    fn start_event_stream(&self, tx: Sender<BackendEvent>, wake: WakeFn) -> Result<()> {
        // Comme sous X11 : un premier événement avec l'état courant.
        if self.shared.has_toplevel.load(Ordering::Relaxed) && tx.send(BackendEvent::Snapshot(lock(&self.shared.snapshot).clone())).is_ok() {
            wake();
        }
        *lock(&self.shared.sink) = Some((tx, wake));
        Ok(())
    }

    fn activate_window(&self, id: WindowId) -> Result<()> {
        let handle = self.toplevel(id)?;
        let seat = lock(&self.shared.seat).clone().ok_or(BackendError::Unsupported { backend: "wayland", feature: "wl_seat (activation)" })?;
        handle.activate(&seat);
        self.flush()
    }
    fn minimize_window(&self, id: WindowId) -> Result<()> {
        self.toplevel(id)?.set_minimized();
        self.flush()
    }
    fn close_window(&self, id: WindowId) -> Result<()> {
        self.toplevel(id)?.close();
        self.flush()
    }
    fn window_icon(&self, _: WindowId, _: u32) -> Result<Option<IconImage>> {
        Ok(None) // pas d'équivalent de _NET_WM_ICON : on s'appuie sur app_id → .desktop
    }
}
