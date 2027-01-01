//! Dessin du Dock : taille adaptative, masquage, magnification, icônes, aperçu au survol, glisser-déposer.
//!
//! `paint` enchaîne les étapes d'une image ; les étapes qui se délimitent proprement sont dans les sous-modules :
//! `strip` (taille adaptative, magnification), `hidden` (zone du curseur, état masqué), `icon` (une icône),
//! `hover` (ancrage des popups, étiquette) et `finish` (fin d'image).

mod finish;
mod hidden;
mod hover;
mod icon;
mod intent;
mod strip;

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use dockcraft_core::{DockItem, DockPosition, HideMode, PxRect, config::HoverPreviewMode, magnify, magnify::MagnifyParams, model::Slot};
use egui::{Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, vec2};

use crate::{
    preview_ui::{PreviewWindowItem, WindowPreviewPopup},
    render::{Frame, bounce_offset, palette},
    visibility::{Inputs, Zone},
};

pub(super) use self::intent::HoverIntent;
use self::{hover::draw_label_bubble, strip::Fit};
use super::{BOUNCE_SECONDS, DockApp, menus::MenuTarget};

impl DockApp {
    pub(super) fn paint(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        let m = self.metrics;
        let pos = self.cfg.dock.position;
        let base = Frame { win: ui.max_rect(), edge: pos, offset: 0.0 };
        let pal = palette(self.dark_mode(&ctx), self.cfg.dock.opacity);
        let stroke_w = 1.0 / ppp.max(1.0);

        let layout = std::mem::take(&mut self.layout);
        let slots = layout.slots(self.cfg.dock.strict_zones);

        let fit = self.fit_to_screen(ui, &base, &slots);
        let Fit { fit_scale, eff_icon, eff_gap, eff_pad, eff_shelf, eff_grow, max_scroll, .. } = fit;

        // 2. Horloge et zone du curseur.
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let zone = self.pointer_zone(pointer, &base, ppp);

        // 3. Masquage : machine à états (délai de réapparition, esquive de la fenêtre active…).
        let hide_mode = self.cfg.dock.hide_mode.effective(self.can_position);
        let overlaps = hide_mode == HideMode::IntelligentDodge && self.active_overlaps_dock(ppp);
        let force = self.launcher.is_some() || self.menu.is_some() || self.stack_popup.is_some() || self.preview_popup.is_some();
        self.visibility.update(now, dt, &Inputs { mode: hide_mode, reveal_delay: Duration::from_millis(self.cfg.dock.reveal_delay_ms), overlaps_active_window: overlaps, zone, force_visible: force });
        if self.visibility.value() <= 0.001 {
            self.paint_hidden(&ctx, &base, layout, ppp, now);
            return;
        }

        let v = self.visibility.value();
        let eased = v * v * (3.0 - 2.0 * v);
        let fr = Frame { offset: (1.0 - eased) * (m.margin + m.shelf + m.grow + 12.0), ..base };

        // 4. Intensité animée : montée rapide à l'entrée, descente douce à la sortie.
        let inside = pointer.filter(|_| zone == Zone::Dock && v > 0.6);
        if let Some(p) = inside {
            self.last_cursor_main = fr.main_of(p);
        }
        let origin = self.update_magnification(&ctx, ppp, &base, inside, dt, &fit);
        // Disposition « stabilisée » (ni magnification ni animation de masquage en cours) : seules ces icônes servent de
        // cible aux animations de minimisation du compositeur (cf. `sync_icon_geometry`).
        let settled = self.is_hosted() && self.intensity <= 0.01 && v >= 0.999;

        // 5. Magnification gaussienne.
        let params = MagnifyParams {
            max_scale: if self.cfg.dock.magnification_enabled { self.cfg.dock.magnification_scale } else { 1.0 },
            sigma: self.cfg.dock.magnification_sigma * (eff_icon + eff_gap),
            intensity: self.intensity,
        };
        let cursor = (self.intensity > 0.0).then_some(self.last_cursor_main);
        let strip_layout = magnify::layout_strip(&fit.strip, origin, cursor, &params);

        // 6. Socle « verre » (borné à l'écran en cas de défilement).
        let (vis_start, vis_end) = if max_scroll > 0.0 { (m.margin, base.main_len() - m.margin) } else { (strip_layout.start - eff_pad, strip_layout.end + eff_pad) };
        if hide_mode == HideMode::IntelligentDodge && self.intensity <= 0.01 {
            self.sync_wayland_dodge_band(ppp, &base, (vis_start, vis_end));
        }

        let shelf = fr.rect((vis_start, vis_end), (m.margin, m.margin + eff_shelf));
        let painter = ui.painter();
        let radius = CornerRadius::from(self.cfg.dock.corner_radius * fit_scale.max(0.75));
        painter.rect(shelf, radius, pal.shelf_fill, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);
        painter.rect_stroke(shelf.shrink(stroke_w * 2.0), radius, Stroke::new(stroke_w, pal.shelf_highlight), StrokeKind::Inside);

        // 7. Fond du Dock : reçoit le clic droit (marges, socle).
        let bg_rect = fr.rect(((vis_start - eff_gap).max(0.0), (vis_end + eff_gap).min(base.main_len())), (0.0, m.margin + eff_shelf));
        let bg = ui.interact(bg_rect, ui.scope_id().with("dock-bg"), Sense::click());
        let mut menu_request: Option<(MenuTarget, egui::Pos2)> = bg.secondary_clicked().then(|| bg.interact_pointer_pos()).flatten().map(|p| (MenuTarget::Global, p));
        // 8. Icônes, séparateurs, indicateurs.
        let icon_cross = m.margin + m.pad;
        let tex_px = (m.icon * params.max_scale * ppp).ceil() as u32;
        let mut hovered: Option<DockItem> = None;
        let mut clicked: Option<(DockItem, Rect)> = None;
        let mut label: Option<(String, Rect)> = None;
        let mut hovered_windows: Vec<dockcraft_core::WindowId> = Vec::new();
        let mut separators: Vec<(usize, Rect)> = Vec::new();
        let mut first_bounce_done: Vec<String> = Vec::new();

        for (si, (slot, span)) in slots.iter().zip(&strip_layout.spans).enumerate() {
            match slot {
                Slot::Separator => {
                    let c = span.center();
                    painter.line_segment([fr.pos(c, icon_cross), fr.pos(c, icon_cross + m.icon)], Stroke::new(stroke_w, pal.separator));
                    separators.push((si, fr.rect((c - 7.0, c + 7.0), (0.0, m.margin + m.shelf))));
                }
                Slot::Item(item) => {
                    // Rebond (lancement ou `--bounce`).
                    let lift = item.app_id.as_ref().and_then(|a| self.bounce.get(a)).map_or(0.0, |(t0, stop_when_running)| {
                        let elapsed = t0.elapsed().as_secs_f32();
                        if *stop_when_running && item.running && elapsed > 0.4 {
                            first_bounce_done.push(item.app_id.clone().unwrap_or_default());
                            0.0
                        } else {
                            bounce_offset(elapsed, m.icon * 0.45, BOUNCE_SECONDS)
                        }
                    });
                    let is_dragged = item.app_id.as_ref().is_some_and(|a| self.drag_pinned.as_deref() == Some(a.as_str()));
                    let mut rect = fr.rect((span.start, span.end()), (icon_cross + lift, icon_cross + lift + span.size));
                    if is_dragged && let Some(p) = pointer {
                        let delta = fr.main_of(p) - span.center();
                        rect = if pos.is_horizontal() { rect.translate(vec2(delta, -4.0)) } else { rect.translate(vec2(4.0, delta)) };
                    }

                    if settled && !is_dragged && lift == 0.0 {
                        self.icon_hints.extend(item.windows.iter().map(|w| (*w, rect)));
                    }

                    let tint = if is_dragged { Color32::from_white_alpha(200) } else { Color32::WHITE };
                    self.draw_item_icon(painter, item, rect, tint, tex_px, &pal);

                    // Point lumineux sous l'icône (plus marqué pour l'application active), puis pastille de notification.
                    if !is_dragged {
                        self.draw_activity_dot(painter, item, span, &fr, &pal);
                    }
                    self.draw_badge(painter, item, span, rect, &pal);

                    // Zone interactive : clic + glisser-déposer pour les applications épinglées.
                    let hit = fr.rect((span.start - eff_gap / 2.0, span.end() + eff_gap / 2.0), (0.0, icon_cross + lift + span.size));
                    let is_pinnable_slot = item.key.starts_with("app:") && item.app_id.is_some();
                    let sense = if is_pinnable_slot { Sense::click_and_drag() } else { Sense::click() };
                    let resp = ui.interact(hit, ui.scope_id().with(&item.key), sense);

                    if is_pinnable_slot {
                        self.reorder_dragged(item, &resp, span, &fr, pointer);
                    }

                    if resp.hovered() && self.drag_pinned.is_none() {
                        hovered = Some((*item).clone());
                        label = Some((item.label.clone(), rect));
                        hovered_windows = item.windows.clone();
                    }
                    if resp.clicked() && self.drag_pinned.is_none() {
                        clicked = Some(((*item).clone(), rect));
                    }

                    // Clic droit : le menu dépend de l'élément survolé (icône d'app, lanceur, zone 3…).
                    if resp.secondary_clicked()
                        && self.drag_pinned.is_none()
                        && let Some(p) = resp.interact_pointer_pos()
                    {
                        menu_request = Some((MenuTarget::Item((*item).clone()), p));
                    }
                }
            }
        }

        // Séparateurs : ajoutés *après* les icônes pour l'emporter sur leurs zones voisines.
        for (si, rect) in separators {
            let resp = ui.interact(rect, ui.scope_id().with(("sep", si)), Sense::click());
            if resp.secondary_clicked()
                && let Some(p) = resp.interact_pointer_pos()
            {
                menu_request = Some((MenuTarget::Global, p)); // trait séparateur : menu global direct
            }
        }

        // 9. Aperçu au survol (Désactivé = étiquette macOS simple ; Liste / Miniatures = popup interactif).
        let inner = m.margin + eff_shelf;

        let preview_mode = self.cfg.dock.hover_window_preview;
        let hovered_icon = label.as_ref().map(|(_, rect)| *rect);
        let hold_preview = self.hold_preview(pointer, hovered.as_ref(), hovered_icon, ppp, now);
        if let (true, Some(hov), Some((text, rect))) = (self.menu.is_none() && self.stack_popup.is_none(), hovered.as_ref(), label) {
            if preview_mode != HoverPreviewMode::Off && !hovered_windows.is_empty() {
                let items: Vec<PreviewWindowItem> = {
                    let model = self.model();
                    hovered_windows
                        .iter()
                        .filter_map(|id| model.windows.iter().find(|w| w.id == *id))
                        .map(|w| PreviewWindowItem { id: w.id, title: w.title.clone(), minimized: w.minimized, active: model.active == Some(w.id) })
                        .collect()
                };
                if !items.is_empty() {
                    let (anchor, monitor) = self.popup_anchor(ppp, pos, rect, inner);
                    match &mut self.preview_popup {
                        // Le pointeur ne fait que traverser cette icône : l'aperçu en cours reste.
                        Some(_) if hold_preview => {}
                        Some(p) if p.item_key == hov.key && p.mode == preview_mode => {
                            p.update_target(items, anchor);
                        }
                        _ => {
                            let mut popup = WindowPreviewPopup::new(hov.key.clone(), text, preview_mode, items, anchor, pos, monitor);
                            popup.hosted = self.is_hosted();
                            self.preview_popup = Some(popup);
                        }
                    }
                }
            } else if self.cfg.dock.show_labels {
                draw_label_bubble(painter, &pal, stroke_w, text, rect, pos, fr.win);
            }
        }

        // 10. Région cliquable : le reste de la fenêtre (transparent) laisse passer les clics.
        let reach_out = if self.intensity > 0.01 || inside.is_some() { m.margin + eff_shelf + eff_grow + eff_icon * 0.5 } else { m.margin + eff_shelf };
        let region = fr.rect(((vis_start - 4.0).max(0.0), (vis_end + 4.0).min(base.main_len())), (0.0, reach_out + fr.offset));
        self.update_input_region(region, ppp);

        // 11. Fichiers déposés sur une icône → ouverts avec cette application.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());

        // Rendre l'état (le layout a été « emprunté » pendant le dessin).
        self.layout = layout;
        self.finish_bounces(first_bounce_done);

        self.bounce.retain(|_, (t0, _)| t0.elapsed().as_secs_f32() < BOUNCE_SECONDS);

        if !dropped.is_empty() {
            self.open_dropped(&ctx, dropped);
        }

        if let Some((item, rect)) = clicked {
            self.peek.commit(); // un clic sur le Dock est un choix : ne rien restaurer par-dessus
            self.handle_click(&ctx, item, rect, ppp, pos, inner);
        }

        if let Some((target, p)) = menu_request {
            self.open_context_menu(ppp, p, target);
        }
        self.end_drag_reorder(&ctx);

        self.hovered = hovered;

        // Animations : repeindre tant que quelque chose bouge.
        if self.intensity > 0.0 && self.intensity < 1.0 || !self.bounce.is_empty() || self.hovered.is_some() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
        self.schedule_wakes(&ctx, now);
    }

    /// Transmet au backend la bande exacte au repos (identique à `active_overlaps_dock`). Seul Wayland s'en sert
    /// (`dockcraft_dock_v1`) ; ailleurs, `set_dodge_rect` ne fait rien (implémentation par défaut du trait).
    fn sync_wayland_dodge_band(&mut self, ppp: f32, base: &Frame, extent: (f32, f32)) {
        let win = self.native.unwrap_or(0);
        let w = (base.win.width() * ppp).round() as i32;
        let h = (base.win.height() * ppp).round() as i32;
        let m = &self.metrics;
        let t = ((m.margin + m.shelf) * ppp).ceil() as i32;
        let (s0, s1) = ((extent.0 * ppp) as i32, (extent.1 * ppp) as i32);
        let len = (s1 - s0).max(0) as u32;
        let band = match self.cfg.dock.position {
            DockPosition::Top => PxRect::new(s0, 0, len, t as u32),
            DockPosition::Bottom => PxRect::new(s0, h - t, len, t as u32),
            DockPosition::Left => PxRect::new(0, s0, t as u32, len),
            DockPosition::Right => PxRect::new(w - t, s0, t as u32, len),
        };
        if self.last_dodge_band != Some(band) {
            self.last_dodge_band = Some(band);
            let _ = self.backend.set_dodge_rect(win, Some(band));
        }
    }
}
