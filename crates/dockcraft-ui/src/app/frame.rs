//! Boucle d'image d'eframe : logique hors dessin, dessin, réveils et thème.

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
    /// Logique hors dessin : fenêtre native, événements du bureau, de config.toml et des préférences,
    /// géométrie (placement + struts), layout.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.bind_native_window(frame);
        self.poll_geometry(ctx);
        self.drain_events(ctx);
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

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.paint(ui);
        let ctx = ui.ctx().clone();
        self.show_launcher(&ctx);
        self.show_menu(&ctx);
        self.show_stack(&ctx);
        self.show_preview(&ctx);
        self.show_prefs(&ctx);
    }

    /// Fond totalement transparent : seul ce que `paint` dessine est visible.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
}
