//! Petits adaptateurs vers les types de `dockcraft_core` / `backend` (une seule couche de conversion
//! entre la géométrie interne `i32` de `layout` et `PxRect`).

use super::layout::{Edge, Rect};
use crate::backend::{BackendError, Capabilities, DesktopSnapshot, MonitorInfo, ScreenInfo};
use dockcraft_core::{DockPosition, PxRect, WindowId, WindowInfo};

pub use crate::backend::Result;

/// Émetteur reçu par `start_event_stream`.
pub type EventSender = std::sync::mpsc::Sender<crate::backend::BackendEvent>;

pub fn err_connection(e: impl std::fmt::Display) -> BackendError {
    BackendError::Connection(e.to_string())
}
pub fn err_protocol(e: impl std::fmt::Display) -> BackendError {
    BackendError::Protocol(e.to_string())
}
pub fn err_unsupported(feature: &'static str) -> BackendError {
    BackendError::Unsupported { backend: "wayland", feature }
}
pub fn err_no_window(id: u64) -> BackendError {
    BackendError::NoSuchWindow(id)
}

pub fn rect_from_px(r: PxRect) -> Rect {
    Rect::new(r.x, r.y, r.w as i32, r.h as i32)
}
pub fn px_from_rect(r: Rect) -> PxRect {
    PxRect::new(r.x, r.y, r.w.max(0) as u32, r.h.max(0) as u32)
}

pub fn edge_from(p: DockPosition) -> Edge {
    match p {
        DockPosition::Top => Edge::Top,
        DockPosition::Bottom => Edge::Bottom,
        DockPosition::Left => Edge::Left,
        DockPosition::Right => Edge::Right,
    }
}

pub fn capabilities(struts: bool, input_region: bool, window_list: bool, minimize: bool) -> Capabilities {
    Capabilities { struts, input_region, window_list, minimize, positioning: false }
}

pub fn monitor(name: String, rect: Rect, primary: bool) -> MonitorInfo {
    MonitorInfo { name, rect: px_from_rect(rect), primary }
}

/// Taille de l'écran virtuel = enveloppe des moniteurs.
pub fn screen_info(monitors: Vec<MonitorInfo>) -> ScreenInfo {
    let (w, h) = monitors.iter().fold((0, 0), |(w, h), m| (w.max(m.rect.right().max(0) as u32), h.max(m.rect.bottom().max(0) as u32)));
    ScreenInfo { size: (w, h), monitors }
}

/// `app_id` Wayland → `wm_class` / `gtk_app_id` (comme l'ancien worker) ; `pid`, `desktop` et
/// `demands_attention` ne sont pas exposés par foreign-toplevel.
pub fn window_info(id: u64, title: &str, app_id: &str, minimized: bool, resolved: Option<String>) -> WindowInfo {
    let app = (!app_id.is_empty()).then(|| app_id.to_owned());
    WindowInfo { id: WindowId(id), title: title.to_owned(), wm_class: app.clone(), gtk_app_id: app, app_id: resolved, minimized, ..Default::default() }
}

/// Wayland n'expose pas la géométrie des fenêtres des autres clients : `active_geometry` n'est renseignée que si la fenêtre
/// active est maximisée ou en plein écran (c'est alors la sortie entière, cf. `shared::choose_cover`), sinon `None`.
/// Aucune application d'arrière-plan n'est identifiable positivement (`background_apps` vide).
pub fn snapshot(windows: Vec<WindowInfo>, active: Option<u64>, active_geometry: Option<PxRect>) -> DesktopSnapshot {
    DesktopSnapshot { windows, active: active.map(WindowId), active_geometry, ..Default::default() }
}
