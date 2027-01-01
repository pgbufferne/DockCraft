//! Réglages des fenêtres du Dock qui dépendent du système.

use crate::DesktopBackend;

/// Épaisseur (pixels physiques) de la bande de contact avec le bord de l'écran quand le Dock est masqué.
#[cfg(windows)]
pub const EDGE_PX: f32 = 6.0;
#[cfg(not(windows))]
pub const EDGE_PX: f32 = 2.0;

/// Applique au lanceur, repéré par son titre, le style de popup. Sans effet hors de Windows, où les indications données
/// à la création de la fenêtre suffisent.
pub fn style_launcher_popup(backend: &dyn DesktopBackend, title: &str) {
    #[cfg(windows)]
    {
        let _ = backend.setup_popup_window_by_title(title);
    }
    #[cfg(not(windows))]
    {
        let _ = (backend, title);
    }
}
