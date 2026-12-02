//! Interface DockCraft : une fenêtre `eframe`/`egui` transparente, sans bordure, rendue par `wgpu`
//! (ou `glow` avec la fonctionnalité du même nom). Aucun WebView, aucun Electron.

mod app;
mod icons;
mod launcher;
mod menu_builders;
mod menu_ui;
mod render;
mod preview_ui;
mod settings_ui;
mod visibility;
mod stack_ui;


pub use app::{RunArgs, UiError, run};
