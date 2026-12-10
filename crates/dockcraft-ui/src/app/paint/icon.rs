//! Une icône du Dock : image ou initiale, point d'activité, pastille, et réordonnancement par glisser-déposer.

use dockcraft_core::{DockItem, magnify::Span};
use egui::{Align2, Color32, CornerRadius, FontId, Rect, pos2, vec2};

use crate::render::{Frame, Palette};

use super::super::DockApp;

impl DockApp {
    /// Texture de l'icône, ou carré arrondi portant l'initiale si elle n'est pas (encore) disponible.
    pub(super) fn draw_item_icon(&mut self, painter: &egui::Painter, item: &DockItem, rect: Rect, tint: Color32, tex_px: u32, pal: &Palette) {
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
    }

    /// Point lumineux sous l'icône (plus marqué pour l'application active).
    pub(super) fn draw_activity_dot(&self, painter: &egui::Painter, item: &DockItem, span: &Span, fr: &Frame, pal: &Palette) {
        let m = self.metrics;
        if item.running && self.cfg.dock.show_active_dots {
            let (color, r) = if item.active { (pal.dot_active, 2.6) } else { (pal.dot, 2.0) };
            painter.circle_filled(fr.pos(span.center(), m.margin + m.pad * 0.5), r, color);
        }
    }

    /// Pastille de notification.
    pub(super) fn draw_badge(&self, painter: &egui::Painter, item: &DockItem, span: &Span, rect: Rect, pal: &Palette) {
        if item.badge > 0 && self.cfg.dock.show_badges {
            let r = (span.size * 0.2).max(8.0);
            let c = rect.right_top() + vec2(-r * 0.35, r * 0.35);
            painter.circle_filled(c, r, pal.badge_bg);
            painter.text(c, Align2::CENTER_CENTER, item.badge.min(99).to_string(), FontId::proportional(r * 1.15), pal.badge_fg);
        }
    }

    /// Glisser-déposer d'une application épinglée : démarre le geste, et réordonne les épingles quand le curseur passe sur une autre icône.
    pub(super) fn reorder_dragged(&mut self, item: &DockItem, resp: &egui::Response, span: &Span, fr: &Frame, pointer: Option<egui::Pos2>) {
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
}
