//! Bande d'icônes : taille adaptative (paliers 1 à 3) et animation de la magnification.

use dockcraft_core::{magnify, magnify::StripItem, model::Slot};

use crate::render::Frame;

use super::super::{DockApp, MAGNIFY_ENTER_MS, MAGNIFY_LEAVE_MS};

/// Dimensions effectives du Dock après adaptation à la longueur disponible.
pub(super) struct Fit {
    pub(super) fit_scale: f32,
    pub(super) eff_icon: f32,
    pub(super) eff_gap: f32,
    pub(super) eff_pad: f32,
    pub(super) eff_shelf: f32,
    pub(super) eff_grow: f32,
    /// Éléments de la bande à la taille effective (avant magnification).
    pub(super) strip: Vec<StripItem>,
    /// Longueur de la bande non agrandie.
    pub(super) length: f32,
    /// Débordement restant une fois la taille minimale atteinte (0 = tout tient).
    pub(super) max_scroll: f32,
}

impl DockApp {
    /// Étape 1 : calcul adaptatif de la taille (palier 1 : regroupement Zone 3 ; palier 2 : réduction jusqu'à 24 px ; palier 3 : défilement molette).
    pub(super) fn fit_to_screen(&mut self, ui: &egui::Ui, base: &Frame, slots: &[Slot<'_>]) -> Fit {
        let m = self.metrics;
        const MIN_ICON_SIZE: f32 = 24.0;
        let avail_len = (base.main_len() - 2.0 * m.margin - m.grow).max(64.0);
        let cap = ((avail_len - 2.0 * m.pad) / (m.icon + m.gap)).floor().max(4.0) as usize;
        if self.max_dock_items != Some(cap) {
            self.max_dock_items = Some(cap);
            self.layout_dirty = true;
        }

        let raw_strip: Vec<StripItem> = slots
            .iter()
            .map(|s| match s {
                Slot::Item(_) => StripItem { size: m.icon, gap_after: m.gap },
                Slot::Separator => StripItem { size: 1.0, gap_after: m.gap },
            })
            .collect();
        let raw_shelf_len = magnify::unmagnified_length(&raw_strip) + 2.0 * m.pad;
        let min_scale = (MIN_ICON_SIZE / m.icon.max(MIN_ICON_SIZE)).min(1.0);
        let fit_scale = if raw_shelf_len > avail_len { (avail_len / raw_shelf_len).clamp(min_scale, 1.0) } else { 1.0 };

        let eff_icon = m.icon * fit_scale;
        let eff_gap = m.gap * fit_scale;
        let eff_pad = m.pad * fit_scale;
        let eff_shelf = eff_icon + 2.0 * eff_pad;
        let eff_grow = if self.cfg.dock.magnification_enabled { eff_icon * (self.cfg.dock.magnification_scale - 1.0) } else { 0.0 };

        let strip: Vec<StripItem> = slots
            .iter()
            .map(|s| match s {
                Slot::Item(_) => StripItem { size: eff_icon, gap_after: eff_gap },
                Slot::Separator => StripItem { size: 1.0, gap_after: eff_gap },
            })
            .collect();
        let length = magnify::unmagnified_length(&strip);
        let max_scroll = ((length + 2.0 * eff_pad) - avail_len).max(0.0);
        if max_scroll == 0.0 {
            self.scroll_offset = 0.0;
        }
        if (ui.max_rect().size() - self.content).length() > 0.5 {
            self.content = ui.max_rect().size();
            self.geom_polls = self.geom_polls.max(15);
        }
        Fit { fit_scale, eff_icon, eff_gap, eff_pad, eff_shelf, eff_grow, strip, length, max_scroll }
    }

    /// Étape 4 : intensité animée (montée rapide à l'entrée, descente douce à la sortie), défilement à la molette et origine de la bande.
    /// Retourne l'origine de la bande non agrandie.
    pub(super) fn update_magnification(&mut self, ctx: &egui::Context, ppp: f32, base: &Frame, inside: Option<egui::Pos2>, dt: f32, fit: &Fit) -> f32 {
        let Fit { eff_pad, length, max_scroll, .. } = *fit;
        if inside.is_some() && self.intensity == 0.0 {
            // Entrée du curseur : re-mesure la fenêtre (le WM a pu la déplacer depuis le placement).
            self.geom_polls = self.geom_polls.max(3);
        }
        let target = if inside.is_some() && self.cfg.dock.magnification_enabled { 1.0 } else { 0.0 };
        let tau = if target > self.intensity { MAGNIFY_ENTER_MS } else { MAGNIFY_LEAVE_MS } / 1000.0;
        self.intensity += (target - self.intensity) * (1.0 - (-dt / tau).exp());
        if (target - self.intensity).abs() < 0.004 {
            self.intensity = target;
        }

        // Défilement fluide à la molette si le plancher de 24 px est atteint et que la barre déborde encore.
        if max_scroll > 0.0 && inside.is_some() {
            let wheel = ctx.input(|i| i.smooth_scroll_delta.y + i.smooth_scroll_delta.x);
            if wheel.abs() > 0.0 {
                self.scroll_offset = (self.scroll_offset + wheel).clamp(-max_scroll / 2.0, max_scroll / 2.0);
            }
        }
        let origin = self.strip_center(ppp, base) - length / 2.0 + self.scroll_offset;
        self.strip_extent = (origin - eff_pad, origin + length + eff_pad);
        origin
    }
}
