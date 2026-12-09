//! Dessin du Dock : taille adaptative, masquage, magnification, icônes, aperçu au survol, glisser-déposer.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use dockcraft_core::{
    DockItem, DockPosition, HideMode, ItemKind,
    config::HoverPreviewMode,
    magnify,
    magnify::{MagnifyParams, StripItem},
    model::Slot,
};
use egui::{Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::{
    preview_ui::{PreviewWindowItem, WindowPreviewPopup},
    render::{Frame, bounce_offset, palette},
    stack_ui::StackPopup,
    visibility::{Inputs, Zone},
};

use super::{BOUNCE_SECONDS, DockApp, MAGNIFY_ENTER_MS, MAGNIFY_LEAVE_MS, menus::MenuTarget, metrics::EDGE_PX};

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

        // 1. Calcul adaptatif de la taille (palier 1 : regroupement Zone 3 ; palier 2 : réduction jusqu'à 24 px ; palier 3 : défilement molette).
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

        // 2. Horloge et zone du curseur.
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().min(0.1);
        self.last_tick = now;
        let pointer = ctx.input(|i| i.pointer.hover_pos());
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

        // 3. Masquage : machine à états (délai de réapparition, esquive de la fenêtre active…).
        let overlaps = hide_mode == HideMode::IntelligentDodge && self.active_overlaps_dock(ppp);
        let force = self.launcher.is_some() || self.menu.is_some() || self.stack_popup.is_some() || self.preview_popup.is_some();
        self.visibility.update(now, dt, &Inputs { mode: hide_mode, reveal_delay: Duration::from_millis(self.cfg.dock.reveal_delay_ms), overlaps_active_window: overlaps, zone, force_visible: force });
        if self.visibility.value() <= 0.001 {
            // Entièrement masqué : seule la bande de contact sous le Dock réel reçoit le curseur.
            let (s0, s1) = if self.strip_extent.1 > self.strip_extent.0 { (self.strip_extent.0.max(0.0), self.strip_extent.1.min(base.main_len())) } else { (0.0, base.main_len()) };
            let strip_rect = base.rect((s0, s1), (0.0, EDGE_PX / ppp));
            let was_empty_or_different = self.last_region.as_ref().is_none_or(|r| r.first().is_none_or(|first| first.h > EDGE_PX.ceil() as u32 + 2 && first.w > EDGE_PX.ceil() as u32 + 2));
            self.update_input_region(strip_rect, ppp);
            if was_empty_or_different && let Some(win) = self.native {
                let _ = self.backend.setup_dock_window(win, self.cfg.dock.position);
            }
            self.layout = layout;
            self.schedule_wakes(&ctx, now);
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
        let origin = self.strip_center(ppp, &base) - length / 2.0 + self.scroll_offset;
        self.strip_extent = (origin - eff_pad, origin + length + eff_pad);

        // 5. Magnification gaussienne.
        let params = MagnifyParams {
            max_scale: if self.cfg.dock.magnification_enabled { self.cfg.dock.magnification_scale } else { 1.0 },
            sigma: self.cfg.dock.magnification_sigma * (eff_icon + eff_gap),
            intensity: self.intensity,
        };
        let cursor = (self.intensity > 0.0).then_some(self.last_cursor_main);
        let strip_layout = magnify::layout_strip(&strip, origin, cursor, &params);

        // 6. Socle « verre » (borné à l'écran en cas de défilement).
        let (vis_start, vis_end) = if max_scroll > 0.0 { (m.margin, base.main_len() - m.margin) } else { (strip_layout.start - eff_pad, strip_layout.end + eff_pad) };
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

                    let tint = if is_dragged { Color32::from_white_alpha(200) } else { Color32::WHITE };
                    match self.icons.texture(&item.icon, tex_px) {
                        Some(tex) => {
                            painter.image(tex, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
                        }
                        None => {
                            painter.rect_filled(rect.shrink(rect.width() * 0.06), CornerRadius::from(rect.width() * 0.22), pal.placeholder);
                            let initial = item.label.chars().next().unwrap_or('?').to_uppercase().to_string();
                            painter.text(rect.center(), Align2::CENTER_CENTER, initial, FontId::proportional(rect.width() * 0.5), pal.label_fg);
                        }
                    }

                    // Point lumineux sous l'icône (plus marqué pour l'application active).
                    if item.running && self.cfg.dock.show_active_dots && !is_dragged {
                        let (color, r) = if item.active { (pal.dot_active, 2.6) } else { (pal.dot, 2.0) };
                        painter.circle_filled(fr.pos(span.center(), m.margin + m.pad * 0.5), r, color);
                    }
                    // Pastille de notification.
                    if item.badge > 0 && self.cfg.dock.show_badges {
                        let r = (span.size * 0.2).max(8.0);
                        let c = rect.right_top() + vec2(-r * 0.35, r * 0.35);
                        painter.circle_filled(c, r, pal.badge_bg);
                        painter.text(c, Align2::CENTER_CENTER, item.badge.min(99).to_string(), FontId::proportional(r * 1.15), pal.badge_fg);
                    }

                    // Zone interactive : clic + glisser-déposer pour les applications épinglées.
                    let hit = fr.rect((span.start - eff_gap / 2.0, span.end() + eff_gap / 2.0), (0.0, icon_cross + lift + span.size));
                    let is_pinnable_slot = item.key.starts_with("app:") && item.app_id.is_some();
                    let sense = if is_pinnable_slot { Sense::click_and_drag() } else { Sense::click() };
                    let resp = ui.interact(hit, ui.scope_id().with(&item.key), sense);

                    if is_pinnable_slot {
                        if resp.drag_started() {
                            self.drag_pinned = item.app_id.clone();
                        }
                        if let (Some(drag_id), Some(p)) = (&self.drag_pinned, pointer) {
                            let cursor_main = fr.main_of(p);
                            if cursor_main >= span.start
                                && cursor_main <= span.end()
                                && let Some(target_id) = &item.app_id
                                && drag_id != target_id
                            {
                                let moved = {
                                    let mut model = self.model();
                                    let from = model.pinned.iter().position(|x| x == drag_id);
                                    let to = model.pinned.iter().position(|x| x == target_id);
                                    if let (Some(f), Some(t)) = (from, to) {
                                        model.move_pinned(f, t);
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if moved {
                                    self.layout_dirty = true;
                                }
                            }
                        }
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
        let preview_mode = self.cfg.dock.hover_window_preview;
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
                    let origin = self.win_geom.or(self.wanted_rect).map_or(Vec2::ZERO, |g| vec2(g.x as f32, g.y as f32) / ppp);
                    let inner = m.margin + eff_shelf;
                    let local_anchor = match pos {
                        DockPosition::Top => pos2(rect.center().x, inner),
                        DockPosition::Bottom => pos2(rect.center().x, self.content.y - inner),
                        DockPosition::Left => pos2(inner, rect.center().y),
                        DockPosition::Right => pos2(self.content.x - inner, rect.center().y),
                    };
                    let mon = self.monitor;
                    let monitor = Rect::from_min_size(pos2(mon.x as f32 / ppp, mon.y as f32 / ppp), vec2(mon.w as f32 / ppp, mon.h as f32 / ppp));
                    let anchor = local_anchor + origin;
                    match &mut self.preview_popup {
                        Some(p) if p.item_key == hov.key && p.mode == preview_mode => {
                            p.update_target(items, anchor);
                        }
                        _ => {
                            self.preview_popup = Some(WindowPreviewPopup::new(hov.key.clone(), text, preview_mode, items, anchor, pos, monitor));
                        }
                    }
                }
            } else if self.cfg.dock.show_labels {
                let galley = painter.layout_no_wrap(text, FontId::proportional(13.0), pal.label_fg);
                let size = vec2(galley.size().x + 16.0, galley.size().y + 8.0);
                let anchor = match pos {
                    DockPosition::Top => pos2(rect.center().x, rect.bottom() + 6.0 + size.y / 2.0),
                    DockPosition::Bottom => pos2(rect.center().x, rect.top() - 6.0 - size.y / 2.0),
                    DockPosition::Left => pos2(rect.right() + 8.0 + size.x / 2.0, rect.center().y),
                    DockPosition::Right => pos2(rect.left() - 8.0 - size.x / 2.0, rect.center().y),
                };
                let mut bubble = Rect::from_center_size(anchor, size);
                let dx = (fr.win.left() - bubble.left()).max(0.0) - (bubble.right() - fr.win.right()).max(0.0);
                let dy = (fr.win.top() - bubble.top()).max(0.0) - (bubble.bottom() - fr.win.bottom()).max(0.0);
                bubble = bubble.translate(vec2(dx, dy));
                painter.rect(bubble, CornerRadius::from(7.0), pal.label_bg, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);
                painter.galley(pos2(bubble.left() + 8.0, bubble.top() + 4.0), galley, pal.label_fg);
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
        for app in first_bounce_done {
            self.bounce.remove(&app);
            // Passe au premier plan la fenêtre nouvellement ouverte (contourne l'anti-vol de focus X11/Muffin).
            let target = self.model().windows.iter().find(|w| w.app_id.as_deref() == Some(app.as_str())).map(|w| w.id);
            if let Some(w) = target {
                let _ = self.backend.activate_window(w);
            }
        }

        self.bounce.retain(|_, (t0, _)| t0.elapsed().as_secs_f32() < BOUNCE_SECONDS);

        if !dropped.is_empty() {
            let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) = dropped.into_iter().partition(|p| p.is_dir());
            for dir in dirs {
                self.add_stack_folder(&ctx, dir);
            }
            if !files.is_empty()
                && let Some(item) = self.hovered.clone().filter(|i| i.kind == ItemKind::App)
                && let Some(_id) = item.app_id.as_deref()
                && let Err(e) = self.launch_app(&item, &files)
            {
                tracing::warn!("ouverture de fichiers avec « {} »: {e}", item.label);
            }
        }

        if let Some((item, rect)) = clicked {
            if item.kind == ItemKind::Stack {
                if self.ignore_next_stack_click {
                    self.ignore_next_stack_click = false;
                } else if self.stack_popup.is_some() {
                    self.stack_popup = None;
                } else if let Some(folder) = item.folder.clone() {
                    let origin = self.win_geom.or(self.wanted_rect).map_or(Vec2::ZERO, |g| vec2(g.x as f32, g.y as f32) / ppp);
                    let inner = m.margin + eff_shelf;
                    let local_anchor = match pos {
                        DockPosition::Top => pos2(rect.center().x, inner),
                        DockPosition::Bottom => pos2(rect.center().x, self.content.y - inner),
                        DockPosition::Left => pos2(inner, rect.center().y),
                        DockPosition::Right => pos2(self.content.x - inner, rect.center().y),
                    };

                    let mon = self.monitor;
                    let monitor = Rect::from_min_size(pos2(mon.x as f32 / ppp, mon.y as f32 / ppp), vec2(mon.w as f32 / ppp, mon.h as f32 / ppp));
                    self.stack_popup = Some(StackPopup::new(folder, item.label.clone(), item.stack_display.unwrap_or_default(), local_anchor + origin, pos, monitor, self.cfg.dock.language));
                }
            } else {
                self.click(&ctx, &item);
            }
        }

        if let Some((target, p)) = menu_request {
            self.open_context_menu(ppp, p, target);
        }
        // Fin du glisser-déposer : enregistre immédiatement le nouvel ordre des épingles dans config.toml.
        if self.drag_pinned.is_some() && !ctx.input(|i| i.pointer.primary_down()) {
            self.drag_pinned = None;
            self.persist_pins(&ctx);
            self.flush_config();
        }

        self.hovered = hovered;

        // Animations : repeindre tant que quelque chose bouge.
        if self.intensity > 0.0 && self.intensity < 1.0 || !self.bounce.is_empty() || self.hovered.is_some() {
            ctx.request_repaint_after(Duration::from_millis(8));
        }
        self.schedule_wakes(&ctx, now);
    }
}
