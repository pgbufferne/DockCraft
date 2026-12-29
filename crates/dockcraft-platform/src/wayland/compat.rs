//! Petits adaptateurs vers les types de `dockcraft_core` / `backend` (une seule couche de conversion
//! entre la géométrie interne `i32` de `layout` et `PxRect`).

use super::layout::{Edge, Rect};
use crate::backend::{BackendError, Capabilities, DesktopSnapshot, MonitorInfo, ScreenInfo, StrutReservation};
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

pub fn capabilities(struts: bool, input_region: bool, window_list: bool, minimize: bool, overlap: bool) -> Capabilities {
    Capabilities { struts, input_region, window_list, minimize, positioning: struts && overlap }
}

/// Inverse de `StrutReservation::for_edge` : épaisseur à réserver depuis le bord du *moniteur*.
pub fn strut_thickness(s: &StrutReservation, edge: Edge, monitor: PxRect, screen: (u32, u32)) -> u32 {
    let gap = |v: i32| v.max(0) as u32;
    match edge {
        Edge::Top => s.top.saturating_sub(gap(monitor.y)),
        Edge::Bottom => s.bottom.saturating_sub(screen.1.saturating_sub(gap(monitor.bottom()))),
        Edge::Left => s.left.saturating_sub(gap(monitor.x)),
        Edge::Right => s.right.saturating_sub(screen.0.saturating_sub(gap(monitor.right()))),
    }
}

/// Géométrie relue par `window_geometry`. Le protocole ne donne pas la position d'une layer-surface : une fois la taille
/// demandée confirmée, c'est le rectangle demandé (sinon l'UI le redemanderait pour un écart d'arrondi), à défaut la théorie.
pub fn reported_geometry(placed: Option<PxRect>, confirmed: bool, theoretical: PxRect) -> PxRect {
    placed.filter(|_| confirmed).unwrap_or(theoretical)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positioning_needs_layer_shell_and_overlap_detection() {
        assert!(capabilities(true, true, true, true, true).positioning);
        assert!(!capabilities(true, true, false, false, false).positioning);
        assert!(!capabilities(false, true, true, true, true).positioning);
    }

    #[test]
    fn strut_thickness_reverses_for_edge() {
        let (monitor, screen) = (PxRect::new(1920, 40, 1280, 800), (3200, 1080));
        for edge in [DockPosition::Top, DockPosition::Bottom, DockPosition::Left, DockPosition::Right] {
            let strut = StrutReservation::for_edge(edge, 58, monitor, screen);
            assert_eq!(strut_thickness(&strut, edge_from(edge), monitor, screen), 58);
        }
    }

    #[test]
    fn placed_rect_is_reported_once_the_size_is_confirmed() {
        let (asked, theory) = (PxRect::new(10, 20, 300, 80), PxRect::new(11, 20, 300, 80));
        assert_eq!(reported_geometry(Some(asked), true, theory), asked);
        assert_eq!(reported_geometry(Some(asked), false, theory), theory);
        assert_eq!(reported_geometry(None, true, theory), theory);
    }
}
