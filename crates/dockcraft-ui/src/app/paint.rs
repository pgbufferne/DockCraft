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

use dockcraft_core::{
    DockItem, DockPosition, HideMode, PxRect, WindowId,
    config::HoverPreviewMode,
    magnify::{self, MagnifyParams, Span, StripLayout},
    model::Slot,
};
use egui::{Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, vec2};

use crate::{
    preview_ui::{PreviewWindowItem, WindowPreviewPopup},
    render::{Frame, Palette, bounce_offset, palette},
    visibility::{Inputs, Zone},
};

pub(super) use self::intent::HoverIntent;
use self::{hover::draw_label_bubble, strip::Fit};
use super::{BOUNCE_SECONDS, DockApp, menus::MenuTarget, metrics::Metrics};

/// Ce que partagent les étapes du dessin de la bande pendant une image.
struct StripView {
    /// Repère de dessin, décalé par le masquage animé.
    fr: Frame,
    /// Repère au repos.
    base: Frame,
    pal: Palette,
    metrics: Metrics,
    ppp: f32,
    pos: DockPosition,
    stroke_w: f32,
    eff_gap: f32,
    pointer: Option<egui::Pos2>,
    /// Les icônes peuvent servir de cible aux animations de minimisation.
    settled: bool,
    tex_px: u32,
}

/// Ce que l'utilisateur et les animations ont produit pendant le dessin de la bande.
#[derive(Default)]
struct StripEvents {
    hovered: Option<DockItem>,
    clicked: Option<(DockItem, Rect)>,
    label: Option<(String, Rect)>,
    hovered_windows: Vec<WindowId>,
    menu_request: Option<(MenuTarget, egui::Pos2)>,
    first_bounce_done: Vec<String>,
}

/// Début et fin du socle sur l'axe principal.
fn visible_extent(view: &StripView, fit: &Fit, strip: &StripLayout) -> (f32, f32) {
    let margin = view.metrics.margin;
    if fit.max_scroll > 0.0 { (margin, view.base.main_len() - margin) } else { (strip.start - fit.eff_pad, strip.end + fit.eff_pad) }
}

fn paint_shelf(painter: &egui::Painter, view: &StripView, shelf: Rect, radius: CornerRadius) {
    let (pal, stroke_w) = (&view.pal, view.stroke_w);
    painter.rect(shelf, radius, pal.shelf_fill, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);
    painter.rect_stroke(shelf.shrink(stroke_w * 2.0), radius, Stroke::new(stroke_w, pal.shelf_highlight), StrokeKind::Inside);
}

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
        let Fit { fit_scale, eff_gap, eff_shelf, .. } = fit;

        // 2. Horloge et zone du curseur.
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let zone = self.pointer_zone(pointer, &base, ppp);

        // 3. Masquage.
        let hide_mode = self.update_visibility(now, dt, zone, ppp);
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
        let params = self.magnify_params(&fit);
        let cursor = (self.intensity > 0.0).then_some(self.last_cursor_main);
        let strip_layout = magnify::layout_strip(&fit.strip, origin, cursor, &params);
        let view = StripView { fr, base, pal, metrics: m, ppp, pos, stroke_w, eff_gap, pointer, settled, tex_px: (m.icon * params.max_scale * ppp).ceil() as u32 };

        // 6. Socle « verre » (borné à l'écran en cas de défilement).
        let (vis_start, vis_end) = visible_extent(&view, &fit, &strip_layout);
        if hide_mode == HideMode::IntelligentDodge && self.intensity <= 0.01 {
            self.sync_wayland_dodge_band(ppp, &base, (vis_start, vis_end));
        }
        let radius = CornerRadius::from(self.cfg.dock.corner_radius * fit_scale.max(0.75));
        paint_shelf(ui.painter(), &view, fr.rect((vis_start, vis_end), (m.margin, m.margin + eff_shelf)), radius);

        // 7. Fond du Dock : reçoit le clic droit (marges, socle).
        let bg_rect = fr.rect(((vis_start - eff_gap).max(0.0), (vis_end + eff_gap).min(base.main_len())), (0.0, m.margin + eff_shelf));
        let bg = ui.interact(bg_rect, ui.scope_id().with("dock-bg"), Sense::click());
        let menu_request = bg.secondary_clicked().then(|| bg.interact_pointer_pos()).flatten().map(|p| (MenuTarget::Global, p));

        // 8. Icônes, séparateurs, indicateurs.
        let mut out = StripEvents { menu_request, ..StripEvents::default() };
        self.paint_slots(ui, &view, &slots, &strip_layout.spans, &mut out);

        // 9. Aperçu au survol (Désactivé = étiquette macOS simple ; Liste / Miniatures = popup interactif).
        let inner = m.margin + eff_shelf;
        let label = out.label.take();
        self.update_hover_preview(ui, &view, &out, label, inner, now);

        // 10. Région cliquable : le reste de la fenêtre (transparent) laisse passer les clics.
        self.update_strip_input_region(&view, &fit, inside, (vis_start, vis_end));

        // 11. Fichiers déposés sur une icône → ouverts avec cette application.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());

        // Rendre l'état (le layout a été « emprunté » pendant le dessin).
        self.layout = layout;
        self.apply_strip_events(&ctx, &view, out, dropped, inner);

        // Animations : repeindre tant que quelque chose bouge.
        if self.intensity > 0.0 && self.intensity < 1.0 || !self.bounce.is_empty() || self.hovered.is_some() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
        self.schedule_wakes(&ctx, now);
    }

    /// Machine à états du masquage (délai de réapparition, esquive de la fenêtre active…) ; rend le mode effectif.
    fn update_visibility(&mut self, now: Instant, dt: f32, zone: Zone, ppp: f32) -> HideMode {
        let hide_mode = self.cfg.dock.hide_mode.effective(self.can_position);
        let overlaps = hide_mode == HideMode::IntelligentDodge && self.active_overlaps_dock(ppp);
        let force = self.launcher.is_some() || self.menu.is_some() || self.stack_popup.is_some() || self.preview_popup.is_some();
        self.visibility.update(now, dt, &Inputs { mode: hide_mode, reveal_delay: Duration::from_millis(self.cfg.dock.reveal_delay_ms), overlaps_active_window: overlaps, zone, force_visible: force });
        hide_mode
    }

    fn magnify_params(&self, fit: &Fit) -> MagnifyParams {
        MagnifyParams {
            max_scale: if self.cfg.dock.magnification_enabled { self.cfg.dock.magnification_scale } else { 1.0 },
            sigma: self.cfg.dock.magnification_sigma * (fit.eff_icon + fit.eff_gap),
            intensity: self.intensity,
        }
    }

    fn paint_slots(&mut self, ui: &egui::Ui, view: &StripView, slots: &[Slot<'_>], spans: &[Span], out: &mut StripEvents) {
        let (fr, m) = (&view.fr, view.metrics);
        let icon_cross = m.margin + m.pad;
        let mut separators: Vec<(usize, Rect)> = Vec::new();

        for (si, (slot, span)) in slots.iter().zip(spans).enumerate() {
            match slot {
                Slot::Separator => {
                    let c = span.center();
                    ui.painter().line_segment([fr.pos(c, icon_cross), fr.pos(c, icon_cross + m.icon)], Stroke::new(view.stroke_w, view.pal.separator));
                    separators.push((si, fr.rect((c - 7.0, c + 7.0), (0.0, m.margin + m.shelf))));
                }
                Slot::Item(item) => self.paint_item(ui, view, item, span, out),
            }
        }

        // Séparateurs : ajoutés *après* les icônes pour l'emporter sur leurs zones voisines.
        for (si, rect) in separators {
            let resp = ui.interact(rect, ui.scope_id().with(("sep", si)), Sense::click());
            if resp.secondary_clicked()
                && let Some(p) = resp.interact_pointer_pos()
            {
                out.menu_request = Some((MenuTarget::Global, p)); // trait séparateur : menu global direct
            }
        }
    }

    /// Une icône : dessin, puis interactions.
    fn paint_item(&mut self, ui: &egui::Ui, view: &StripView, item: &DockItem, span: &Span, out: &mut StripEvents) {
        let lift = self.bounce_lift(item, view.metrics.icon, out);
        let rect = self.draw_item(ui.painter(), view, item, span, lift);
        self.interact_item(ui, view, item, span, (lift, rect), out);
    }

    /// Rebond (lancement ou `--bounce`) : hauteur actuelle de l'icône.
    fn bounce_lift(&self, item: &DockItem, icon: f32, out: &mut StripEvents) -> f32 {
        item.app_id.as_ref().and_then(|a| self.bounce.get(a)).map_or(0.0, |(t0, stop_when_running)| {
            let elapsed = t0.elapsed().as_secs_f32();
            if *stop_when_running && item.running && elapsed > 0.4 {
                out.first_bounce_done.push(item.app_id.clone().unwrap_or_default());
                0.0
            } else {
                bounce_offset(elapsed, icon * 0.45, BOUNCE_SECONDS)
            }
        })
    }

    /// Icône, point d'activité et pastille ; rend le rectangle de l'icône.
    fn draw_item(&mut self, painter: &egui::Painter, view: &StripView, item: &DockItem, span: &Span, lift: f32) -> Rect {
        let StripView { fr, pal, metrics: m, pos, pointer, settled, tex_px, .. } = view;
        let (pos, pointer, icon_cross) = (*pos, *pointer, m.margin + m.pad);
        let is_dragged = item.app_id.as_ref().is_some_and(|a| self.drag_pinned.as_deref() == Some(a.as_str()));
        let mut rect = fr.rect((span.start, span.end()), (icon_cross + lift, icon_cross + lift + span.size));
        if is_dragged && let Some(p) = pointer {
            let delta = fr.main_of(p) - span.center();
            rect = if pos.is_horizontal() { rect.translate(vec2(delta, -4.0)) } else { rect.translate(vec2(4.0, delta)) };
        }

        if *settled && !is_dragged && lift == 0.0 {
            self.icon_hints.extend(item.windows.iter().map(|w| (*w, rect)));
        }

        let tint = if is_dragged { Color32::from_white_alpha(200) } else { Color32::WHITE };
        self.draw_item_icon(painter, item, rect, tint, *tex_px, pal);

        // Point lumineux sous l'icône (plus marqué pour l'application active), puis pastille de notification.
        if !is_dragged {
            self.draw_activity_dot(painter, item, span, fr, pal);
        }
        self.draw_badge(painter, item, span, rect, pal);
        rect
    }

    /// Zone interactive : clic, survol, menu et glisser-déposer pour les applications épinglées.
    fn interact_item(&mut self, ui: &egui::Ui, view: &StripView, item: &DockItem, span: &Span, (lift, rect): (f32, Rect), out: &mut StripEvents) {
        let (fr, eff_gap, icon_cross) = (&view.fr, view.eff_gap, view.metrics.margin + view.metrics.pad);
        let hit = fr.rect((span.start - eff_gap / 2.0, span.end() + eff_gap / 2.0), (0.0, icon_cross + lift + span.size));
        let is_pinnable_slot = item.key.starts_with("app:") && item.app_id.is_some();
        let sense = if is_pinnable_slot { Sense::click_and_drag() } else { Sense::click() };
        let resp = ui.interact(hit, ui.scope_id().with(&item.key), sense);

        if is_pinnable_slot {
            self.reorder_dragged(item, &resp, span, fr, view.pointer);
        }

        if resp.hovered() && self.drag_pinned.is_none() {
            out.hovered = Some(item.clone());
            out.label = Some((item.label.clone(), rect));
            out.hovered_windows = item.windows.clone();
        }
        if resp.clicked() && self.drag_pinned.is_none() {
            out.clicked = Some((item.clone(), rect));
        }

        // Clic droit : le menu dépend de l'élément survolé (icône d'app, lanceur, zone 3…).
        if resp.secondary_clicked()
            && self.drag_pinned.is_none()
            && let Some(p) = resp.interact_pointer_pos()
        {
            out.menu_request = Some((MenuTarget::Item(item.clone()), p));
        }
    }

    fn update_hover_preview(&mut self, ui: &egui::Ui, view: &StripView, out: &StripEvents, label: Option<(String, Rect)>, inner: f32, now: Instant) {
        let preview_mode = self.cfg.dock.hover_window_preview;
        let hovered_icon = label.as_ref().map(|(_, rect)| *rect);
        let hold_preview = self.hold_preview(view.pointer, out.hovered.as_ref(), hovered_icon, view.ppp, now);
        if let (true, Some(hov), Some((text, rect))) = (self.menu.is_none() && self.stack_popup.is_none(), out.hovered.as_ref(), label) {
            if preview_mode != HoverPreviewMode::Off && !out.hovered_windows.is_empty() {
                let items = self.preview_items(&out.hovered_windows);
                if !items.is_empty() {
                    let (anchor, monitor) = self.popup_anchor(view.ppp, view.pos, rect, inner);
                    match &mut self.preview_popup {
                        // Le pointeur ne fait que traverser cette icône : l'aperçu en cours reste.
                        Some(_) if hold_preview => {}
                        Some(p) if p.item_key == hov.key && p.mode == preview_mode => {
                            p.update_target(items, anchor);
                        }
                        _ => {
                            let mut popup = WindowPreviewPopup::new(hov.key.clone(), text, preview_mode, items, anchor, view.pos, monitor);
                            popup.hosted = self.is_hosted();
                            self.preview_popup = Some(popup);
                        }
                    }
                }
            } else if self.cfg.dock.show_labels {
                draw_label_bubble(ui.painter(), &view.pal, view.stroke_w, text, rect, view.pos, view.fr.win);
            }
        }
    }

    fn preview_items(&self, windows: &[WindowId]) -> Vec<PreviewWindowItem> {
        let model = self.model();
        windows
            .iter()
            .filter_map(|id| model.windows.iter().find(|w| w.id == *id))
            .map(|w| PreviewWindowItem { id: w.id, title: w.title.clone(), minimized: w.minimized, active: model.active == Some(w.id) })
            .collect()
    }

    fn update_strip_input_region(&mut self, view: &StripView, fit: &Fit, inside: Option<egui::Pos2>, (vis_start, vis_end): (f32, f32)) {
        let (m, fr) = (view.metrics, &view.fr);
        let reach_out = if self.intensity > 0.01 || inside.is_some() { m.margin + fit.eff_shelf + fit.eff_grow + fit.eff_icon * 0.5 } else { m.margin + fit.eff_shelf };
        let region = fr.rect(((vis_start - 4.0).max(0.0), (vis_end + 4.0).min(view.base.main_len())), (0.0, reach_out + fr.offset));
        self.update_input_region(region, view.ppp);
    }

    /// Fin d'image : applique ce que la bande a signalé (rebonds, fichiers déposés, clics, menu, survol).
    fn apply_strip_events(&mut self, ctx: &egui::Context, view: &StripView, out: StripEvents, dropped: Vec<PathBuf>, inner: f32) {
        self.finish_bounces(out.first_bounce_done);

        self.bounce.retain(|_, (t0, _)| t0.elapsed().as_secs_f32() < BOUNCE_SECONDS);

        if !dropped.is_empty() {
            self.open_dropped(ctx, dropped);
        }

        if let Some((item, rect)) = out.clicked {
            self.peek.commit(); // un clic sur le Dock est un choix : ne rien restaurer par-dessus
            self.handle_click(ctx, item, rect, view.ppp, view.pos, inner);
        }

        if let Some((target, p)) = out.menu_request {
            self.open_context_menu(view.ppp, p, target);
        }
        self.end_drag_reorder(ctx);

        self.hovered = out.hovered;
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
