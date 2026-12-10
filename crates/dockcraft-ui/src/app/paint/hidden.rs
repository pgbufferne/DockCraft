//! Masquage : zone du curseur et dessin minimal quand le Dock est entièrement masqué.

use std::time::Instant;

use dockcraft_core::HideMode;

use crate::{render::Frame, visibility::Zone};

use super::super::{DockApp, metrics::EDGE_PX};

impl DockApp {
    /// Étape 2 : zone du curseur (dans le Dock, sur le bord de contact, ailleurs).
    pub(super) fn pointer_zone(&mut self, pointer: Option<egui::Pos2>, base: &Frame, ppp: f32) -> Zone {
        let m = self.metrics;
        let reach = m.margin + m.shelf + m.grow;
        let hide_mode = self.cfg.dock.hide_mode;
        let dock_open = hide_mode == HideMode::AlwaysVisible || self.visibility.is_revealed() || self.visibility.value() > 0.02;
        let zone = match pointer {
            Some(p) if dock_open => {
                if base.cross_of(p) <= reach {
                    Zone::Dock
                } else {
                    Zone::Away
                }
            }
            Some(p) if base.cross_of(p) <= EDGE_PX / ppp => Zone::Edge,
            _ => Zone::Away,
        };

        if tracing::enabled!(tracing::Level::DEBUG) && pointer.is_some() != self.last_pointer_seen {
            self.last_pointer_seen = pointer.is_some();
            tracing::debug!("curseur {} la fenêtre du Dock (zone {zone:?}, visibilité {:.2})", if pointer.is_some() { "entre dans" } else { "quitte" }, self.visibility.value());
        }
        zone
    }

    /// Dock entièrement masqué : seule la bande de contact sous le Dock réel reçoit le curseur.
    pub(super) fn paint_hidden(&mut self, ctx: &egui::Context, base: &Frame, layout: dockcraft_core::DockLayout, ppp: f32, now: Instant) {
        // Entièrement masqué : seule la bande de contact sous le Dock réel reçoit le curseur.
        let (s0, s1) = if self.strip_extent.1 > self.strip_extent.0 { (self.strip_extent.0.max(0.0), self.strip_extent.1.min(base.main_len())) } else { (0.0, base.main_len()) };
        let strip_rect = base.rect((s0, s1), (0.0, EDGE_PX / ppp));
        let was_empty_or_different = self.last_region.as_ref().is_none_or(|r| r.first().is_none_or(|first| first.h > EDGE_PX.ceil() as u32 + 2 && first.w > EDGE_PX.ceil() as u32 + 2));
        self.update_input_region(strip_rect, ppp);
        if was_empty_or_different && let Some(win) = self.native {
            let _ = self.backend.setup_dock_window(win, self.cfg.dock.position);
        }
        self.layout = layout;
        self.schedule_wakes(ctx, now);
    }
}
