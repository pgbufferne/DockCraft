//! Palette « verre » et petits utilitaires de dessin.

use egui::{Color32, Pos2, Rect};

pub struct Palette {
    pub shelf_fill: Color32,
    pub shelf_border: Color32,
    pub shelf_highlight: Color32,
    pub separator: Color32,
    pub dot: Color32,
    pub dot_active: Color32,
    pub label_bg: Color32,
    pub label_fg: Color32,
    pub badge_bg: Color32,
    pub badge_fg: Color32,
    pub placeholder: Color32,
}

/// `opacity` : opacité configurée du socle (0–1). Le vrai flou d'arrière-plan dépend du compositeur
/// (KWin, par exemple) ; sous Muffin on simule le verre par translucidité + liseré clair.
pub fn palette(dark: bool, opacity: f32) -> Palette {
    let a = (opacity.clamp(0.0, 1.0) * 255.0) as u8;
    if dark {
        Palette {
            shelf_fill: Color32::from_rgba_unmultiplied(28, 30, 36, a),
            shelf_border: Color32::from_rgba_unmultiplied(255, 255, 255, 46),
            shelf_highlight: Color32::from_rgba_unmultiplied(255, 255, 255, 38),
            separator: Color32::from_rgba_unmultiplied(255, 255, 255, 70),
            dot: Color32::from_rgba_unmultiplied(235, 235, 240, 190),
            dot_active: Color32::from_rgb(255, 255, 255),
            label_bg: Color32::from_rgba_unmultiplied(20, 20, 24, 225),
            label_fg: Color32::from_rgb(240, 240, 245),
            badge_bg: Color32::from_rgb(235, 64, 52),
            badge_fg: Color32::WHITE,
            placeholder: Color32::from_rgb(70, 76, 92),
        }
    } else {
        Palette {
            shelf_fill: Color32::from_rgba_unmultiplied(246, 247, 250, a),
            shelf_border: Color32::from_rgba_unmultiplied(0, 0, 0, 40),
            shelf_highlight: Color32::from_rgba_unmultiplied(255, 255, 255, 170),
            separator: Color32::from_rgba_unmultiplied(0, 0, 0, 55),
            dot: Color32::from_rgba_unmultiplied(40, 40, 46, 170),
            dot_active: Color32::from_rgb(20, 20, 24),
            label_bg: Color32::from_rgba_unmultiplied(250, 250, 252, 235),
            label_fg: Color32::from_rgb(28, 28, 32),
            badge_bg: Color32::from_rgb(235, 64, 52),
            badge_fg: Color32::WHITE,
            placeholder: Color32::from_rgb(190, 196, 210),
        }
    }
}

/// Rebond façon macOS : paraboles successives qui s'amortissent sur `duration` secondes.
pub fn bounce_offset(elapsed: f32, height: f32, duration: f32) -> f32 {
    if !(0.0..duration).contains(&elapsed) {
        return 0.0;
    }
    let phase = (elapsed * 1.6).fract();
    4.0 * phase * (1.0 - phase) * height * (1.0 - elapsed / duration)
}

/// Coordonnées d'un point défini par (axe principal, distance depuis le bord de l'écran),
/// quelle que soit la position du Dock.
#[derive(Clone, Copy)]
pub struct Frame {
    pub win: Rect,
    pub edge: dockcraft_core::DockPosition,
    /// Décalage vers l'extérieur de l'écran (masquage animé) : tout se dessine `offset` points plus près du bord.
    pub offset: f32,
}

impl Frame {
    pub fn pos(&self, main: f32, cross: f32) -> Pos2 {
        use dockcraft_core::DockPosition::*;
        let cross = cross - self.offset;
        match self.edge {
            Top => Pos2::new(main, self.win.top() + cross),
            Bottom => Pos2::new(main, self.win.bottom() - cross),
            Left => Pos2::new(self.win.left() + cross, main),
            Right => Pos2::new(self.win.right() - cross, main),
        }
    }
    pub fn rect(&self, main: (f32, f32), cross: (f32, f32)) -> Rect {
        Rect::from_two_pos(self.pos(main.0, cross.0), self.pos(main.1, cross.1))
    }
    pub fn main_of(&self, p: Pos2) -> f32 {
        if self.edge.is_horizontal() { p.x } else { p.y }
    }
    pub fn cross_of(&self, p: Pos2) -> f32 {
        use dockcraft_core::DockPosition::*;
        match self.edge {
            Top => p.y - self.win.top(),
            Bottom => self.win.bottom() - p.y,
            Left => p.x - self.win.left(),
            Right => self.win.right() - p.x,
        }
    }
    pub fn main_len(&self) -> f32 {
        if self.edge.is_horizontal() { self.win.width() } else { self.win.height() }
    }
}

