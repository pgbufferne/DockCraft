//! Aperçu interactif au survol d'une application : liste cliquable ou miniatures visuelles.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use dockcraft_core::{DockPosition, IconRef, WindowId, config::HoverPreviewMode};
use dockcraft_platform::DesktopBackend;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, ViewportBuilder, ViewportId, pos2, vec2};

use crate::{icons::IconLoader, render::palette};

/// Durée pendant laquelle une fenêtre en cours de fermeture reste masquée. Au-delà, si elle existe toujours
/// (confirmation « enregistrer ? », refus de l'application), elle peut réapparaître dans la liste.
const CLOSING_TTL: Duration = Duration::from_secs(2);
/// Après un `✕`, le popup rétrécit et peut se dérober sous le pointeur : délai avant qu'il puisse se fermer.
const AFTER_CLOSE_HOLD: Duration = Duration::from_millis(900);

#[derive(Debug, Clone)]
pub struct PreviewWindowItem {
    pub id: WindowId,
    pub title: String,
    pub minimized: bool,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub enum PreviewOutcome {
    Keep,
    Close,
    /// Fermé par un clic à l'extérieur.
    Dismiss,
    Activate(WindowId),
    CloseWindow(WindowId),
}

pub struct WindowPreviewPopup {
    pub item_key: String,
    /// Surfaces créées par un hôte externe (layer-shell) plutôt que par le gestionnaire de fenêtres.
    pub hosted: bool,
    pub app_label: String,
    pub mode: HoverPreviewMode,
    pub windows: Vec<PreviewWindowItem>,
    pub anchor: Pos2,
    pub edge: DockPosition,
    pub monitor: Rect,
    /// Carte ou ligne survolée pendant la dernière image.
    pub hovered_window: Option<WindowId>,
    /// Fenêtres dont la fermeture est demandée → instant de la demande.
    closing_ids: HashMap<WindowId, Instant>,
    hold_until: Instant,
    last_hovered: Instant,
    styled: bool,
}

impl WindowPreviewPopup {
    pub fn new(item_key: String, app_label: String, mode: HoverPreviewMode, windows: Vec<PreviewWindowItem>, anchor: Pos2, edge: DockPosition, monitor: Rect) -> Self {
        let now = Instant::now();
        Self { item_key, hosted: false, app_label, mode, windows, anchor, edge, monitor, hovered_window: None, closing_ids: HashMap::new(), hold_until: now, last_hovered: now, styled: false }
    }

    pub fn update_target(&mut self, windows: Vec<PreviewWindowItem>, anchor: Pos2) {
        self.windows = windows;
        self.closing_ids.retain(|_, since| since.elapsed() < CLOSING_TTL);
        self.windows.retain(|w| !self.closing_ids.contains_key(&w.id));
        self.anchor = anchor;
    }

    /// Retire immédiatement une fenêtre dont la fermeture vient d'être demandée.
    pub fn close_item(&mut self, id: WindowId) {
        let now = Instant::now();
        self.closing_ids.insert(id, now);
        self.windows.retain(|w| w.id != id);
        self.hovered_window = None;
        self.hold_until = now + AFTER_CLOSE_HOLD;
    }

    /// Retire les fenêtres disparues pendant que le popup est ouvert.
    pub fn retain_existing(&mut self, exists: impl Fn(WindowId) -> bool) {
        self.windows.retain(|w| exists(w.id));
    }

    /// Retarde la fermeture : le pointeur est en route vers l'aperçu.
    pub fn keep_alive(&mut self) {
        self.last_hovered = Instant::now();
    }

    /// Emplacement du popup à l'écran.
    pub fn screen_rect(&self) -> Rect {
        let size = self.size();
        Rect::from_min_size(self.origin(size), size)
    }

    fn size(&self) -> Vec2 {
        let count = self.windows.len().min(5) as f32;
        match self.mode {
            HoverPreviewMode::Off => vec2(120.0, 32.0),
            HoverPreviewMode::List => {
                let h = 34.0 + count * 28.0 + 8.0;
                vec2(270.0, h)
            }
            HoverPreviewMode::Thumbnails => {
                let card_w = 196.0;
                let card_h = 148.0;
                if self.edge.is_horizontal() {
                    let cols = count.max(1.0);
                    vec2(cols * card_w + (cols - 1.0) * 8.0 + 16.0, card_h + 36.0)
                } else {
                    let rows = count.max(1.0);
                    vec2(card_w + 16.0, rows * card_h + (rows - 1.0) * 8.0 + 36.0)
                }
            }
        }
    }

    fn origin(&self, size: Vec2) -> Pos2 {
        let raw = match self.edge {
            DockPosition::Top => pos2(self.anchor.x - size.x / 2.0, self.anchor.y + 8.0),
            DockPosition::Bottom => pos2(self.anchor.x - size.x / 2.0, self.anchor.y - size.y - 8.0),
            DockPosition::Left => pos2(self.anchor.x + 8.0, self.anchor.y - size.y / 2.0),
            DockPosition::Right => pos2(self.anchor.x - size.x - 8.0, self.anchor.y - size.y / 2.0),
        };
        pos2(
            raw.x.clamp(self.monitor.left() + 8.0, (self.monitor.right() - size.x - 8.0).max(self.monitor.left() + 8.0)),
            raw.y.clamp(self.monitor.top() + 8.0, (self.monitor.bottom() - size.y - 8.0).max(self.monitor.top() + 8.0)),
        )
    }

    // Fonction de dessin appelée à chaque image : ses paramètres sont tous nécessaires et indépendants.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, ctx: &egui::Context, backend: &dyn DesktopBackend, icons: &mut IconLoader, dark: bool, ppp: f32, dock_icon_hovered: bool, outside_click: bool) -> PreviewOutcome {
        if self.windows.is_empty() {
            return PreviewOutcome::Close;
        }
        let size = self.size();
        let pos = self.origin(size);

        // Hôte Wayland : la surface est placée à son ouverture ; un titre propre à l'icône la fait remplacer quand on passe à
        // une autre. Ailleurs le titre reste fixe, `setup_popup_window_by_title` s'en sert.
        let title = if self.hosted { format!("DockCraft preview {}", self.item_key) } else { "DockCraft preview".to_owned() };
        let builder = ViewportBuilder::default()
            .with_title(title)
            .with_app_id("dockcraft-preview")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_window_type(egui::X11WindowType::PopupMenu)
            .with_inner_size(size)
            .with_position(pos);

        let mut outcome = PreviewOutcome::Keep;
        let mut popup_hovered = false;
        let mut hovered_window = None;
        let mut escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));

        ctx.show_viewport_immediate(ViewportId::from_hash_of("dockcraft-preview"), builder, |ui, _class| {
            let vctx = ui.ctx().clone();
            if !self.styled && backend.setup_popup_window_by_title("DockCraft preview").unwrap_or(false) {
                self.styled = true;
            }
            popup_hovered = vctx.input(|i| i.pointer.hover_pos().is_some());
            escape |= vctx.input(|i| i.key_pressed(egui::Key::Escape));
            (outcome, hovered_window) = self.draw(ui, icons, dark, ppp);
        });
        self.hovered_window = hovered_window.filter(|_| popup_hovered);

        if matches!(outcome, PreviewOutcome::Activate(_) | PreviewOutcome::CloseWindow(_) | PreviewOutcome::Close) {
            return outcome;
        }
        if escape {
            return PreviewOutcome::Close;
        }

        let now = Instant::now();
        if dock_icon_hovered || popup_hovered {
            self.last_hovered = now;
        } else if outside_click {
            return PreviewOutcome::Dismiss;
        } else if now >= self.hold_until && now.duration_since(self.last_hovered) > Duration::from_millis(240) {
            return PreviewOutcome::Close;
        }

        ctx.request_repaint_after(Duration::from_millis(40));
        PreviewOutcome::Keep
    }

    fn draw(&self, ui: &mut egui::Ui, icons: &mut IconLoader, dark: bool, ppp: f32) -> (PreviewOutcome, Option<WindowId>) {
        let pal = palette(dark, 0.94);
        let stroke_w = 1.0 / ppp.max(1.0);
        let rect = ui.max_rect();
        let painter = ui.painter();

        painter.rect(rect, CornerRadius::from(11.0), pal.label_bg, Stroke::new(stroke_w, pal.shelf_border), StrokeKind::Inside);

        // En-tête : nom de l'application
        painter.text(pos2(rect.left() + 12.0, rect.top() + 14.0), Align2::LEFT_CENTER, &self.app_label, FontId::proportional(13.0), pal.label_fg);

        let mut out = PreviewOutcome::Keep;
        let mut hovered = None;
        let shown: Vec<&PreviewWindowItem> = self.windows.iter().take(5).collect();

        match self.mode {
            HoverPreviewMode::Off => {}
            HoverPreviewMode::List => {
                let mut y = rect.top() + 28.0;
                for w in shown {
                    let row = Rect::from_min_size(pos2(rect.left() + 6.0, y), vec2(rect.width() - 12.0, 26.0));
                    let close_rect = Rect::from_min_size(pos2(row.right() - 24.0, row.top() + 3.0), vec2(20.0, 20.0));
                    let text_rect = Rect::from_min_max(row.min, pos2(close_rect.left() - 4.0, row.max.y));

                    let resp = ui.interact(text_rect, ui.scope_id().with(("prev-row", w.id.0)), Sense::click());
                    let close_resp = ui.interact(close_rect, ui.scope_id().with(("prev-close", w.id.0)), Sense::click());

                    if resp.hovered() || close_resp.hovered() {
                        hovered = Some(w.id);
                        painter.rect_filled(row, CornerRadius::from(6.0), pal.label_fg.gamma_multiply(0.12));
                    }
                    let bullet = if w.active {
                        "● "
                    } else if w.minimized {
                        "◌ "
                    } else {
                        "• "
                    };
                    let title = truncate(&w.title, 30);
                    painter.text(
                        pos2(row.left() + 8.0, row.center().y),
                        Align2::LEFT_CENTER,
                        format!("{bullet}{title}"),
                        FontId::proportional(12.0),
                        if w.minimized { pal.label_fg.gamma_multiply(0.65) } else { pal.label_fg },
                    );

                    if close_resp.hovered() {
                        painter.rect_filled(close_rect, CornerRadius::from(5.0), Color32::from_rgba_unmultiplied(220, 60, 60, 210));
                    }
                    painter.text(close_rect.center(), Align2::CENTER_CENTER, "×", FontId::proportional(14.0), if close_resp.hovered() { Color32::WHITE } else { pal.label_fg.gamma_multiply(0.75) });

                    if close_resp.clicked() {
                        out = PreviewOutcome::CloseWindow(w.id);
                    } else if resp.clicked() {
                        out = PreviewOutcome::Activate(w.id);
                    }
                    y += 28.0;
                }
            }
            HoverPreviewMode::Thumbnails => {
                let card_w = 196.0;
                let card_h = 148.0;
                for (i, w) in shown.iter().enumerate() {
                    let (cx, cy) =
                        if self.edge.is_horizontal() { (rect.left() + 8.0 + i as f32 * (card_w + 8.0), rect.top() + 28.0) } else { (rect.left() + 8.0, rect.top() + 28.0 + i as f32 * (card_h + 8.0)) };
                    let card = Rect::from_min_size(pos2(cx, cy), vec2(card_w, card_h));
                    let header = Rect::from_min_size(card.min, vec2(card_w, 24.0));
                    let close_rect = Rect::from_min_size(pos2(header.right() - 22.0, header.top() + 2.0), vec2(18.0, 18.0));
                    let body = Rect::from_min_max(pos2(card.left() + 6.0, header.bottom() + 2.0), pos2(card.right() - 6.0, card.bottom() - 6.0));

                    let card_resp = ui.interact(card, ui.scope_id().with(("thumb-card", w.id.0)), Sense::click());
                    let close_resp = ui.interact(close_rect, ui.scope_id().with(("thumb-close", w.id.0)), Sense::click());

                    if card_resp.hovered() || close_resp.hovered() {
                        hovered = Some(w.id);
                    }
                    let bg = if card_resp.hovered() || close_resp.hovered() { pal.label_fg.gamma_multiply(0.14) } else { pal.label_fg.gamma_multiply(0.06) };
                    let border = if w.active { pal.dot_active } else { pal.shelf_border };
                    painter.rect(card, CornerRadius::from(8.0), bg, Stroke::new(stroke_w, border), StrokeKind::Inside);

                    painter.text(pos2(header.left() + 8.0, header.center().y), Align2::LEFT_CENTER, truncate(&w.title, 22), FontId::proportional(11.5), pal.label_fg);

                    if close_resp.hovered() {
                        painter.rect_filled(close_rect, CornerRadius::from(4.0), Color32::from_rgba_unmultiplied(220, 60, 60, 210));
                    }
                    painter.text(close_rect.center(), Align2::CENTER_CENTER, "×", FontId::proportional(13.0), if close_resp.hovered() { Color32::WHITE } else { pal.label_fg.gamma_multiply(0.75) });
                    // Miniature live si disponible, sinon icône de la fenêtre centrée
                    if let Some((tex_id, tex_size)) = icons.thumbnail(w.id) {
                        let scale = (body.width() / tex_size.x.max(1.0)).min(body.height() / tex_size.y.max(1.0)).min(1.0);
                        let dst = Rect::from_center_size(body.center(), tex_size * scale);
                        painter.image(tex_id, dst, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    } else if let Some(icon_tex) = icons.texture(&IconRef::Window(w.id), (48.0 * ppp).ceil() as u32) {
                        let dst = Rect::from_center_size(body.center(), vec2(44.0, 44.0));
                        painter.image(icon_tex, dst, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    if close_resp.clicked() {
                        out = PreviewOutcome::CloseWindow(w.id);
                    } else if card_resp.clicked() {
                        out = PreviewOutcome::Activate(w.id);
                    }
                }
            }
        }
        (out, hovered)
    }
}
fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars { s.chars().take(max_chars.saturating_sub(1)).collect::<String>() + "…" } else { s.to_owned() }
}
