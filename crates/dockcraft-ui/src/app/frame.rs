//! Cycle d'image : logique hors dessin, dessin, réveils et thème. `logic_step` / `ui_step` sont appelés par eframe
//! (`eframe::App`) comme par l'hôte layer-shell (`HostedDock::frame`) : une seule implémentation.

use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use dockcraft_core::ThemeMode;

use crate::settings_ui::PrefsWindow;

use super::DockApp;

impl DockApp {
    pub(super) fn schedule_wakes(&self, ctx: &egui::Context, now: Instant) {
        if self.visibility.animating() {
            ctx.request_repaint_after(Duration::from_millis(8));
        } else if let Some(d) = self.visibility.next_wake(now, Duration::from_millis(self.cfg.dock.reveal_delay_ms)) {
            ctx.request_repaint_after(d);
        }
    }

    /// Le Dock est-il piloté par un hôte externe (Wayland layer-shell) plutôt que par eframe ?
    /// Dans ce cas, il n'y a qu'une seule surface : pas de viewports secondaires (menus, lanceur, piles, aperçus).
    pub(super) fn is_hosted(&self) -> bool {
        self.quit_tx.is_some()
    }

    /// Ferme le Dock : fermeture du viewport sous eframe, message à l'hôte sinon.
    pub(super) fn request_quit(&self, ctx: &egui::Context) {
        match &self.quit_tx {
            Some(tx) => {
                let _ = tx.send(());
            }
            None => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    /// Logique hors dessin : événements du bureau, de config.toml et des préférences, icônes, géométrie
    /// (placement + struts), layout. La fenêtre native doit déjà être liée (`bind_native*`).
    pub(super) fn logic_step(&mut self, ctx: &egui::Context) {
        self.poll_geometry(ctx);
        self.drain_events(ctx);
        self.drain_host_events();
        self.drain_config_events(ctx);
        while let Ok(folder) = self.folder_pick_rx.try_recv() {
            self.add_stack_folder(ctx, folder);
        }

        if let Some(changed) = self.prefs.as_ref().and_then(PrefsWindow::take_changed) {
            self.set_config(ctx, changed, true); // changement fait dans les préférences : appliqué puis sauvegardé
        }
        self.icons.poll(ctx);
        let ppp = ctx.pixels_per_point();
        if self.need_place || (ppp - self.placed_ppp).abs() > f32::EPSILON {
            self.apply_geometry(ctx, ppp);
        }
        if self.trash_refresh.swap(false, Ordering::AcqRel) {
            self.layout_dirty = true;
        }
        if self.layout_dirty {
            self.layout_dirty = false;
            let live_ids: std::collections::HashSet<_> = self.model().windows.iter().map(|w| w.id).collect();
            self.icons.retain_windows(&live_ids);
            self.model().trash_full = !dockcraft_platform::trash::is_empty();
            let lang = self.cfg.dock.language;
            let layout = self.model().build_layout_with_capacity(&self.cfg, &*self.index, self.max_dock_items, lang);
            self.layout = layout;
        }
    }

    /// Dessin du Dock, puis fenêtres flottantes. Sous un hôte layer-shell, les fenêtres flottantes (menu, lanceur, pile,
    /// aperçu) ne peuvent pas vivre dans la surface du Dock (elles y seraient rognées) : elles deviennent des surfaces
    /// secondaires de l'hôte (`sync_surfaces`) ; sans hôte capable de les ouvrir, leurs demandes sont abandonnées.
    pub(super) fn ui_step(&mut self, ui: &mut egui::Ui) {
        self.paint(ui);
        let ctx = ui.ctx().clone();
        if self.surfaces_enabled() {
            self.sync_surfaces();
        } else if self.is_hosted() {
            self.launcher = None;
            self.menu = None;
            self.stack_popup = None;
            self.preview_popup = None;
        } else {
            self.show_launcher(&ctx);
            self.show_menu(&ctx);
            self.show_stack(&ctx);
            self.show_preview(&ctx);
        }
        self.show_prefs(&ctx);
    }

    // ── dessin ──────────────────────────────────────────────────────────────

    pub(super) fn dark_mode(&self, ctx: &egui::Context) -> bool {
        match self.cfg.dock.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::Auto => ctx.theme() == egui::Theme::Dark,
        }
    }
}

impl eframe::App for DockApp {
    /// Logique hors dessin : fenêtre native, puis `logic_step`.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.bind_native_window(frame);
        self.logic_step(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.ui_step(ui);
    }

    /// Fond totalement transparent : seul ce que `paint` dessine est visible.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}
