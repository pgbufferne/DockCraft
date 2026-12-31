//! Survol d'une icône : ancrage des fenêtres flottantes et bulle d'étiquette.

use std::time::Instant;

use dockcraft_core::{DockItem, DockPosition};
use egui::{CornerRadius, FontId, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::render::Palette;

use super::{
    super::DockApp,
    intent::{Intent, in_upper_part},
};

impl DockApp {
    /// Faut-il garder l'aperçu ouvert malgré le survol d'autre chose (voir [`super::intent`]) ?
    pub(super) fn hold_preview(&mut self, pointer: Option<egui::Pos2>, hovered: Option<&DockItem>, icon: Option<Rect>, ppp: f32, now: Instant) -> bool {
        let Some(popup) = &mut self.preview_popup else {
            self.preview_intent.reset();
            return false;
        };
        if hovered.is_some_and(|h| h.key == popup.item_key) {
            self.preview_intent.restart(pointer); // le trajet vers l'aperçu part d'ici
            return false;
        }
        // L'aperçu est placé en coordonnées d'écran, le pointeur dans la fenêtre du Dock.
        let origin = self.win_geom.or(self.wanted_rect).map_or(Vec2::ZERO, |g| vec2(g.x as f32, g.y as f32) / ppp);
        let preview = popup.screen_rect().translate(-origin);
        let upper = pointer.zip(icon).is_some_and(|(p, icon)| in_upper_part(p, icon, popup.edge));
        let other = hovered.filter(|h| !h.windows.is_empty()).map(|h| (h.key.as_str(), upper));
        let hold = self.preview_intent.step(pointer, other, preview, popup.edge, now) == Intent::Hold;
        if hold {
            popup.keep_alive();
        }
        hold
    }

    /// Ancre d'une fenêtre flottante (pile, aperçu) par rapport à l'icône `icon`, en coordonnées écran (points), et rectangle du moniteur.
    /// `inner` = marge + épaisseur du socle : distance entre le bord de l'écran et le bord intérieur du Dock.
    pub(super) fn popup_anchor(&self, ppp: f32, pos: DockPosition, icon: Rect, inner: f32) -> (egui::Pos2, Rect) {
        let origin = self.win_geom.or(self.wanted_rect).map_or(Vec2::ZERO, |g| vec2(g.x as f32, g.y as f32) / ppp);
        let rect = icon;
        let local_anchor = match pos {
            DockPosition::Top => pos2(rect.center().x, inner),
            DockPosition::Bottom => pos2(rect.center().x, self.content.y - inner),
            DockPosition::Left => pos2(inner, rect.center().y),
            DockPosition::Right => pos2(self.content.x - inner, rect.center().y),
        };
        let mon = self.monitor;
        let monitor = Rect::from_min_size(pos2(mon.x as f32 / ppp, mon.y as f32 / ppp), vec2(mon.w as f32 / ppp, mon.h as f32 / ppp));
        (local_anchor + origin, monitor)
    }
}

/// Bulle d'étiquette macOS sous (ou à côté de) l'icône survolée, ramenée dans la fenêtre si elle déborde.
pub(super) fn draw_label_bubble(painter: &egui::Painter, pal: &Palette, stroke_w: f32, text: String, rect: Rect, pos: DockPosition, window: Rect) {
    let galley = painter.layout_no_wrap(text, FontId::proportional(13.0), pal.label_fg);
    let size = vec2(galley.size().x + 16.0, galley.size().y + 8.0);
    let anchor = match pos {
        DockPosition::Top => pos2(rect.center().x, rect.bottom() + 6.0 + size.y / 2.0),
        DockPosition::Bottom => pos2(rect.center().x, rect.top() - 6.0 - size.y / 2.0),
        DockPosition::Left => pos2(rect.right() + 8.0 + size.x / 2.0, rect.center().y),
        DockPosition::Right => pos2(rect.left() - 8.0 - size.x / 2.0, rect.center().y),
    };
    let mut bubble = Rect::from_center_size(anchor, size);
    let dx = (window.left() - bubble.left()).max(0.0) - (bubble.right() - window.right()).max(0.0);
    let dy = (window.top() - bubble.top()).max(0.0) - (bubble.bottom() - window.bottom()).max(0.0);
    bubble = bubble.translate(vec2(dx, dy));
    painter.rect(bubble, CornerRadius::from(7.0), pal.label_bg, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);
    painter.galley(pos2(bubble.left() + 8.0, bubble.top() + 4.0), galley, pal.label_fg);
}
