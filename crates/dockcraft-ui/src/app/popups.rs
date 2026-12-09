//! Fenêtres flottantes : pile de dossier, aperçu des fenêtres et lanceur d'applications.

use std::time::Instant;

use dockcraft_core::config::HoverPreviewMode;
use dockcraft_platform::launch;

use crate::{launcher::Outcome, preview_ui::PreviewOutcome, stack_ui::StackOutcome};

use super::DockApp;

impl DockApp {
    pub(super) fn show_stack(&mut self, ctx: &egui::Context) {
        let Some(mut popup) = self.stack_popup.take() else { return };
        let dark = self.dark_mode(ctx);
        let pointer_down = ctx.input(|i| i.pointer.any_down()) || self.backend.any_pointer_button_down();
        match popup.show(ctx, &*self.backend, &mut self.icons, dark, ctx.pixels_per_point(), pointer_down) {
            StackOutcome::Keep => self.stack_popup = Some(popup),
            StackOutcome::Close => {
                if ctx.input(|i| i.pointer.hover_pos().is_some()) {
                    self.ignore_next_stack_click = true;
                }
            }
            StackOutcome::OpenPath(path) => {
                if let Err(e) = launch::open_path(&path) {
                    tracing::warn!("ouverture depuis la pile « {} »: {e}", path.display());
                }
            }
        }
    }

    pub(super) fn show_preview(&mut self, ctx: &egui::Context) {
        let Some(mut popup) = self.preview_popup.take() else { return };
        if self.menu.is_some() || self.stack_popup.is_some() || self.cfg.dock.hover_window_preview == HoverPreviewMode::Off {
            return;
        }
        let dark = self.dark_mode(ctx);
        let dock_icon_hovered = self.hovered.as_ref().is_some_and(|h| h.key == popup.item_key && !h.windows.is_empty());
        let pointer_down = ctx.input(|i| i.pointer.any_down()) || self.backend.any_pointer_button_down();
        match popup.show(ctx, &*self.backend, &mut self.icons, dark, ctx.pixels_per_point(), dock_icon_hovered, pointer_down) {
            PreviewOutcome::Keep => self.preview_popup = Some(popup),
            PreviewOutcome::Close => {}
            PreviewOutcome::Activate(w) => {
                if let Err(e) = self.backend.activate_window(w) {
                    tracing::warn!("activation de la fenêtre depuis l'aperçu: {e}");
                }
            }
            PreviewOutcome::CloseWindow(w) => {
                if let Err(e) = self.backend.close_window(w) {
                    tracing::warn!("fermeture de la fenêtre depuis l'aperçu: {e}");
                }
            }
        }
    }

    pub(super) fn show_launcher(&mut self, ctx: &egui::Context) {
        let Some(mut launcher) = self.launcher.take() else { return };
        let dark = self.dark_mode(ctx);
        let lang = self.cfg.dock.language;
        match launcher.show(ctx, &*self.backend, &mut self.icons, dark, self.monitor, ctx.pixels_per_point(), lang) {
            Outcome::Keep => self.launcher = Some(launcher),
            Outcome::Close => {
                self.launcher_closed_at = Some(Instant::now());
            }
            Outcome::Launch(entry) => match launch::launch_entry(&entry, None, &[]) {
                Ok(()) => {
                    self.bounce.insert(entry.id.clone(), (Instant::now(), true));
                }
                Err(e) => tracing::warn!("lancement de « {} »: {e}", entry.name),
            },
        }
    }
}
