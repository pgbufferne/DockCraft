//! Métriques du Dock (longueurs en points logiques), choix du moniteur et rectangle de la fenêtre.

use dockcraft_core::{Config, DockPosition, HideMode, PxRect};
use dockcraft_platform::{MonitorInfo, ScreenInfo, StrutReservation};

/// Toutes les longueurs sont en points logiques ; la conversion en pixels se fait au dernier moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Metrics {
    pub(super) icon: f32,
    pub(super) gap: f32,
    pub(super) pad: f32,
    pub(super) margin: f32,
    /// Épaisseur du socle.
    pub(super) shelf: f32,
    /// Dépassement maximal des icônes agrandies au-delà du socle.
    pub(super) grow: f32,
    /// Hauteur réservée aux rebonds et à l'étiquette (liste de fenêtres comprise).
    pub(super) extra: f32,
}

/// Épaisseur de la bande de contact avec le bord de l'écran quand le Dock est masqué.
#[cfg(windows)]
pub(super) const EDGE_PX: f32 = 6.0;
#[cfg(not(windows))]
pub(super) const EDGE_PX: f32 = 2.0;

impl Metrics {
    pub(super) fn new(cfg: &Config) -> Self {
        let d = &cfg.dock;
        let shelf = d.icon_size + 2.0 * d.padding;
        let grow = if d.magnification_enabled { d.icon_size * (d.magnification_scale - 1.0) } else { 0.0 };
        let label = if !d.show_labels {
            0.0
        } else if d.position.is_horizontal() {
            34.0
        } else {
            190.0
        };

        Self { icon: d.icon_size, gap: d.spacing, pad: d.padding, margin: d.margin, shelf, grow, extra: grow + d.icon_size * 0.5 + label }
    }
    /// Épaisseur totale de la fenêtre (distance bord d'écran → bord intérieur).
    fn window_thickness(&self) -> f32 {
        self.margin + self.shelf + self.extra
    }
}

/// Espace réservé au bord de l'écran : seulement en `AlwaysVisible` (sinon `None` libère toute réservation).
/// `StrutReservation::for_edge` remet à zéro les autres bords, donc un changement de position ne laisse rien derrière lui.
pub(super) fn dock_strut(cfg: &Config, m: &Metrics, monitor: PxRect, screen: (u32, u32), ppp: f32) -> Option<StrutReservation> {
    (cfg.dock.hide_mode == HideMode::AlwaysVisible).then(|| {
        let thickness = ((m.margin + m.shelf) * ppp).ceil() as u32;
        StrutReservation::for_edge(cfg.dock.position, thickness, monitor, screen)
    })
}

/// Moniteurs dans l'ordre de `monitor_index` : le principal d'abord, puis de gauche à droite.
pub(super) fn ordered_monitors(screen: &ScreenInfo) -> Vec<&MonitorInfo> {
    let mut v: Vec<&MonitorInfo> = screen.monitors.iter().collect();
    v.sort_by_key(|m| (!m.primary, m.rect.x, m.rect.y));
    v
}

/// Libellés des moniteurs affichés par les préférences, dans l'ordre de `monitor_index`.
pub(crate) fn monitor_labels(screen: &ScreenInfo, lang: &Option<String>) -> Vec<String> {
    let s = dockcraft_core::i18n::strings(lang);
    ordered_monitors(screen)
        .iter()
        .enumerate()
        .map(|(i, m)| {
            format!("{i} — {} ({}×{}){}", if m.name.is_empty() { s.monitor_unnamed } else { &m.name }, m.rect.w, m.rect.h, if m.primary { format!(" · {}", s.monitor_primary) } else { String::new() })
        })
        .collect()
}

pub(super) fn select_monitor(screen: &ScreenInfo, index: usize) -> MonitorInfo {
    let v = ordered_monitors(screen);
    match v.get(index) {
        Some(m) => (*m).clone(),
        None => {
            tracing::warn!("moniteur n°{index} absent ({} détecté(s)) : repli sur le principal", v.len());
            v[0].clone()
        }
    }
}

/// Rectangle de la fenêtre du Dock en pixels, sur le moniteur donné.
pub(super) fn window_rect(pos: DockPosition, m: &Metrics, mon: PxRect, ppp: f32) -> PxRect {
    let t = (m.window_thickness() * ppp).ceil() as u32;
    match pos {
        DockPosition::Top => PxRect::new(mon.x, mon.y, mon.w, t),
        DockPosition::Bottom => PxRect::new(mon.x, mon.y + mon.h as i32 - t as i32, mon.w, t),
        DockPosition::Left => PxRect::new(mon.x, mon.y, t, mon.h),
        DockPosition::Right => PxRect::new(mon.x + mon.w as i32 - t as i32, mon.y, t, mon.h),
    }
}

#[cfg(test)]
mod tests {
    use dockcraft_core::DockConfig;

    use super::*;

    #[test]
    fn monitor_labels_follow_the_monitor_index_order() {
        let mon = |name: &str, x, primary| MonitorInfo { name: name.into(), rect: PxRect::new(x, 0, 1920, 1080), primary };
        let screen = ScreenInfo { size: (3840, 1080), monitors: vec![mon("HDMI-1", 1920, false), mon("", 0, true)] };
        assert_eq!(monitor_labels(&screen, &Some("fr".into())), vec!["0 — écran (1920×1080) · principal".to_string(), "1 — HDMI-1 (1920×1080)".to_string()]);
    }

    fn config(f: impl FnOnce(&mut DockConfig)) -> Config {
        let mut dock = DockConfig {
            icon_size: 48.0,
            padding: 8.0,
            spacing: 6.0,
            margin: 6.0,
            magnification_enabled: true,
            magnification_scale: 1.5,
            show_labels: true,
            position: DockPosition::Bottom,
            ..DockConfig::default()
        };
        f(&mut dock);
        Config { dock, ..Config::default() }
    }

    fn monitor(name: &str, x: i32, y: i32, primary: bool) -> MonitorInfo {
        MonitorInfo { name: name.into(), rect: PxRect::new(x, y, 1920, 1080), primary }
    }

    fn screen(monitors: Vec<MonitorInfo>) -> ScreenInfo {
        ScreenInfo { size: (5760, 1080), monitors }
    }

    #[test]
    fn metrics_follow_the_configuration() {
        // Socle = icône + 2 × marge intérieure ; agrandissement = icône × (échelle − 1) ; étiquette de 34 pt en horizontal.
        let m = Metrics::new(&config(|_| {}));
        assert_eq!((m.icon, m.gap, m.pad, m.margin), (48.0, 6.0, 8.0, 6.0));
        assert_eq!(m.shelf, 48.0 + 2.0 * 8.0);
        assert_eq!(m.grow, 48.0 * 0.5);
        assert_eq!(m.extra, m.grow + 48.0 * 0.5 + 34.0);
    }

    #[test]
    fn metrics_reserve_room_for_labels_only_when_shown_and_more_when_vertical() {
        let vertical = Metrics::new(&config(|d| d.position = DockPosition::Left));
        assert_eq!(vertical.extra, vertical.grow + 24.0 + 190.0, "liste de fenêtres : étiquette large en vertical");
        let no_labels = Metrics::new(&config(|d| d.show_labels = false));
        assert_eq!(no_labels.extra, no_labels.grow + 24.0);
        let flat = Metrics::new(&config(|d| d.magnification_enabled = false));
        assert_eq!(flat.grow, 0.0, "sans magnification, aucun dépassement");
        assert_eq!(flat.extra, 24.0 + 34.0);
    }

    #[test]
    fn the_window_hugs_the_chosen_screen_edge() {
        // Épaisseur = marge + socle + zone réservée = 6 + 64 + 82 = 152 pt (1 pt = 1 px ici).
        let m = Metrics::new(&config(|_| {}));
        assert_eq!(m.margin + m.shelf + m.extra, 152.0);
        let mon = PxRect::new(100, 50, 1920, 1080);
        assert_eq!(window_rect(DockPosition::Top, &m, mon, 1.0), PxRect::new(100, 50, 1920, 152));
        assert_eq!(window_rect(DockPosition::Bottom, &m, mon, 1.0), PxRect::new(100, 50 + 1080 - 152, 1920, 152));
        assert_eq!(window_rect(DockPosition::Left, &m, mon, 1.0), PxRect::new(100, 50, 152, 1080));
        assert_eq!(window_rect(DockPosition::Right, &m, mon, 1.0), PxRect::new(100 + 1920 - 152, 50, 152, 1080));
    }

    #[test]
    fn the_window_is_never_smaller_than_needed_on_scaled_screens() {
        let m = Metrics::new(&config(|_| {}));
        // 152 pt × 1,25 = 190 px exactement ; × 1,5 = 228 px.
        assert_eq!(window_rect(DockPosition::Bottom, &m, PxRect::new(0, 0, 1000, 1000), 1.25).h, 190);
        assert_eq!(window_rect(DockPosition::Bottom, &m, PxRect::new(0, 0, 1000, 1000), 1.5).h, 228);
        // Arrondi vers le haut : 152 pt × 1,001 = 152,15 px → 153 px.
        assert_eq!(window_rect(DockPosition::Bottom, &m, PxRect::new(0, 0, 1000, 1000), 1.001).h, 153);
    }

    #[test]
    fn monitors_are_ordered_primary_first_then_left_to_right() {
        let s = screen(vec![monitor("droite", 3840, 0, false), monitor("principal", 1920, 0, true), monitor("gauche", 0, 0, false)]);
        let names: Vec<&str> = ordered_monitors(&s).iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["principal", "gauche", "droite"]);
        assert_eq!(select_monitor(&s, 0).name, "principal");
        assert_eq!(select_monitor(&s, 1).name, "gauche");
        assert_eq!(select_monitor(&s, 2).name, "droite");
    }

    #[test]
    fn an_unknown_monitor_index_falls_back_to_the_primary() {
        let s = screen(vec![monitor("gauche", 0, 0, false), monitor("principal", 1920, 0, true)]);
        assert_eq!(select_monitor(&s, 7).name, "principal");
        // Sans écran principal déclaré, le premier de l'ordre (le plus à gauche) sert de repli.
        let s = screen(vec![monitor("b", 1920, 0, false), monitor("a", 0, 0, false)]);
        assert_eq!(select_monitor(&s, 9).name, "a");
    }
}
