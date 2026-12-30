//! Fenêtres flottantes : pile de dossier, aperçu des fenêtres et lanceur d'applications.

use std::time::Instant;

use dockcraft_core::{WindowId, config::HoverPreviewMode};
use dockcraft_platform::launch;

use crate::{launcher::Outcome, preview_ui::PreviewOutcome, stack_ui::StackOutcome};

use super::{DockApp, peek::Switch};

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
        let Some(mut popup) = self.preview_popup.take() else {
            self.end_peek();
            return;
        };
        if self.menu.is_some() || self.stack_popup.is_some() || self.cfg.dock.hover_window_preview == HoverPreviewMode::Off {
            self.end_peek();
            return;
        }
        {
            let model = self.model();
            popup.retain_existing(|id| model.windows.iter().any(|w| w.id == id));
        }
        let dark = self.dark_mode(ctx);
        let dock_icon_hovered = self.hovered.as_ref().is_some_and(|h| h.key == popup.item_key && !h.windows.is_empty());
        let pointer_down = ctx.input(|i| i.pointer.any_down()) || self.backend.any_pointer_button_down();
        match popup.show(ctx, &*self.backend, &mut self.icons, dark, ctx.pixels_per_point(), dock_icon_hovered, pointer_down) {
            PreviewOutcome::Keep => {
                // Copie : le verrou du modèle est relâché avant d'appeler le gestionnaire de fenêtres.
                let (active, minimized): (_, Vec<WindowId>) = {
                    let model = self.model();
                    (model.active, model.windows.iter().filter(|w| w.minimized).map(|w| w.id).collect())
                };
                // Une carte d'un autre bureau compte comme « rien de survolé » : seul un clic change de bureau.
                let hovered = popup.hovered_window.filter(|id| self.on_active_desktop(*id));
                let stacking = || self.backend.stacking_order().unwrap_or_default();
                let mut switch = self.peek.hover(hovered, active, |id| minimized.contains(&id), stacking, Instant::now());
                switch.restack = switch.restack.filter(|origin| self.can_restore(*origin));
                // Sans carte survolée, `activate` restaure l'origine : mêmes précautions qu'à la fermeture.
                if hovered.is_none() {
                    self.restore_after_peek(switch);
                } else {
                    self.apply_switch(switch);
                }
                self.preview_popup = Some(popup);
            }
            PreviewOutcome::Close | PreviewOutcome::Dismiss => self.end_peek(),
            PreviewOutcome::Activate(w) => {
                let mut switch = self.peek.select(w);
                switch.restack = switch.restack.filter(|origin| self.can_restore(*origin));
                self.apply_switch(switch);
            }
            PreviewOutcome::CloseWindow(w) => {
                match self.backend.close_window(w) {
                    Ok(()) => {
                        self.peek.forget(w);
                        popup.close_item(w);
                    }
                    Err(e) => tracing::warn!("fermeture de la fenêtre depuis l'aperçu: {e}"),
                }
                if popup.windows.is_empty() {
                    self.end_peek();
                } else {
                    self.preview_popup = Some(popup);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn apply_switch(&self, switch: Switch) {
        if let Some(id) = switch.minimize
            && self.model().windows.iter().any(|w| w.id == id)
            && let Err(e) = self.backend.minimize_window(id)
        {
            tracing::warn!("minimisation de la fenêtre après l'aperçu: {e}");
        }
        // Toute la pile d'un coup ; à défaut (Wayland), on réactive seulement l'origine.
        let restack = if switch.stack.is_empty() {
            switch.restack
        } else {
            if let Err(e) = self.backend.restore_stacking(&switch.stack) {
                tracing::warn!("réempilement après l'aperçu: {e}");
            }
            None
        };
        for id in [restack, switch.activate].into_iter().flatten() {
            if let Err(e) = self.backend.activate_window(id) {
                tracing::warn!("activation de la fenêtre depuis l'aperçu: {e}");
            }
        }
    }

    /// `id` est-elle visible sur le bureau de la fenêtre active (ou sur tous, `u32::MAX` sous X11) ? Sans fenêtre active, le bureau courant est
    /// inconnu : on répond non, pour ne jamais risquer d'en changer.
    fn on_active_desktop(&self, id: WindowId) -> bool {
        let model = self.model();
        let find = |id| model.windows.iter().find(|w| w.id == id);
        matches!((model.active.and_then(find), find(id)), (Some(active), Some(w)) if w.desktop == Some(u32::MAX) || active.desktop == w.desktop)
    }

    /// L'origine ne se réactive que si elle existe, n'est pas minimisée et ne fait pas changer de bureau.
    fn can_restore(&self, origin: WindowId) -> bool {
        self.on_active_desktop(origin) && self.model().windows.iter().any(|w| w.id == origin && !w.minimized)
    }

    /// Retour à l'état initial.
    fn restore_after_peek(&self, mut switch: Switch) {
        switch.activate = switch.activate.filter(|origin| self.can_restore(*origin));
        self.apply_switch(switch);
    }

    /// Fin d'un aperçu sans sélection.
    fn end_peek(&mut self) {
        let switch = self.peek.cancel();
        self.restore_after_peek(switch);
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
