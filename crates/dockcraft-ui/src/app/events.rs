//! Événements du bureau et commandes reçues (IPC, ligne de commande).

use std::time::Instant;

use dockcraft_core::ipc::Command;
use dockcraft_platform::BackendEvent;

use crate::settings_ui::Tab;

use super::DockApp;

impl DockApp {
    pub(super) fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.backend_rx.try_recv() {
            match ev {
                BackendEvent::Snapshot(s) => {
                    self.active_rect = s.active_geometry;
                    self.model().apply_snapshot_with_background(s.windows, s.active, s.background_apps);
                    self.layout_dirty = true;
                }
                BackendEvent::ActiveGeometry(g) => {
                    self.active_rect = g;
                    ctx.request_repaint(); // le masquage intelligent réévalue le chevauchement
                }
                BackendEvent::ScreenChanged => self.need_place = true,
            }
        }
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            self.apply_command(ctx, cmd);
        }
    }

    fn apply_command(&mut self, ctx: &egui::Context, cmd: Command) {
        match cmd {
            Command::Pin { app } => {
                if self.model().pin(&app) {
                    self.persist_pins(ctx);
                }
            }
            Command::Unpin { app } => {
                if self.model().unpin(&app) {
                    self.persist_pins(ctx);
                }
            }
            Command::Badge { app, count } => self.model().set_badge(&app, count),
            Command::Bounce { app } => {
                self.bounce.insert(app, (Instant::now(), false));
            }
            Command::Reload => self.reload_config(ctx),
            Command::Prefs { tab } => self.open_prefs(ctx, tab.as_deref().and_then(Tab::from_name)),
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Command::State => {} // traité côté IPC
        }
        self.layout_dirty = true;
    }

    // ── menus et préférences ────────────────────────────────────────────────
}
