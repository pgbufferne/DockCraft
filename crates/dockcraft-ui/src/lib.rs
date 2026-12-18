//! Interface DockCraft : une fenêtre `eframe`/`egui` transparente, sans bordure, rendue par `glow` (défaut, léger)
//! ou `wgpu` (secours), au choix de `render.backend`. Aucun WebView, aucun Electron.
//!
//! Sous Wayland, le Dock est piloté par un hôte externe (`HostedDock`, surface layer-shell) au lieu d'eframe ;
//! les préférences tournent alors dans leur propre processus (`run_prefs`).

mod app;
mod icons;
mod launcher;
mod menu_builders;
mod menu_ui;
mod prefs_app;
mod preview_ui;
mod render;
mod settings_ui;
mod stack_ui;
mod surface;
mod visibility;
#[cfg(feature = "wgpu")]
mod wgpu_light;

pub use app::{
    FileDrop, HostEvent, HostEvents, HostSurfaceSupport, HostedDock, OverlayRequest, PREFS_APP_ID, PopupKind, PopupRequest, RunArgs, SurfaceCommand, SurfaceKind, SurfaceLink, SurfaceRenderer,
    SurfaceRequest, UiError, WindowRequest, hosted_output, place_hosted, run,
};
pub use prefs_app::{PrefsArgs, run_prefs};
