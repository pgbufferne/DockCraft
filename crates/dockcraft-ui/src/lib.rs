//! Interface DockCraft : une fenêtre `eframe`/`egui` transparente, sans bordure, rendue par `wgpu`
//! (ou `glow` avec la fonctionnalité du même nom). Aucun WebView, aucun Electron.

mod app;
mod icons;
mod launcher;
mod render;

pub use app::{RunArgs, UiError, run};
