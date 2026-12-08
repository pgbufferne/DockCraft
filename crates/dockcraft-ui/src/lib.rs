//! Interface DockCraft : une fenêtre `eframe`/`egui` transparente, sans bordure, rendue par `glow` (défaut, léger)
//! ou `wgpu` (secours), au choix de `render.backend`. Aucun WebView, aucun Electron.

mod app;
mod icons;
mod launcher;
mod menu_builders;
mod menu_ui;
mod preview_ui;
mod render;
mod settings_ui;
mod stack_ui;
mod visibility;
#[cfg(feature = "wgpu")]
mod wgpu_light;

pub use app::{RunArgs, UiError, run};
