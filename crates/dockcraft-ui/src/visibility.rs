//! Masquage automatique : machine à états indépendante d'egui (testable avec un horodatage injecté).
//!
//! * `AlwaysVisible` : jamais masqué.
//! * `AutoHide` : masqué dès que le curseur quitte le Dock ; réapparaît quand le curseur reste au
//!   contact du bord de l'écran pendant `reveal_delay`.
//! * `IntelligentDodge` : masqué seulement si la fenêtre active chevauche le Dock (même réapparition).

use std::time::{Duration, Instant};

use dockcraft_core::HideMode;

/// Le curseur doit avoir quitté le Dock depuis ce délai avant qu'il ne se masque (évite le clignotement).
pub const LEAVE_DELAY: Duration = Duration::from_millis(250);
/// Constante de temps de l'animation (secondes).
const TAU: f32 = 0.09;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// Hors du Dock (ou hors de la fenêtre).
    Away,
    /// Au contact du bord de l'écran, Dock masqué.
    Edge,
    /// Sur le Dock visible.
    Dock,
}

pub struct Inputs {
    pub mode: HideMode,
    pub reveal_delay: Duration,
    pub overlaps_active_window: bool,
    pub zone: Zone,
    /// Menu, lanceur… : le Dock reste affiché tant qu'ils sont ouverts.
    pub force_visible: bool,
}

#[derive(Debug)]
pub struct Visibility {
    value: f32,
    target: f32,
    revealed: bool,
    edge_since: Option<Instant>,
    leave_since: Option<Instant>,
}

impl Default for Visibility {
    fn default() -> Self {
        Self { value: 1.0, target: 1.0, revealed: true, edge_since: None, leave_since: None }
    }
}

impl Visibility {
    /// 1 = entièrement visible, 0 = entièrement masqué.
    pub fn value(&self) -> f32 {
        self.value
    }
    pub fn is_revealed(&self) -> bool {
        self.revealed
    }
    pub fn animating(&self) -> bool {
        (self.value - self.target).abs() > f32::EPSILON
    }

    pub fn update(&mut self, now: Instant, dt: f32, i: &Inputs) {
        let must_hide = match i.mode {
            HideMode::AlwaysVisible => false,
            HideMode::AutoHide => true,
            HideMode::IntelligentDodge => i.overlaps_active_window,
        };
        if !must_hide || i.force_visible {
            self.revealed = true;
            self.edge_since = None;
            self.leave_since = None;
        } else {
            match i.zone {
                Zone::Dock => {
                    self.edge_since = None;
                    self.leave_since = None;
                }
                Zone::Edge => {
                    self.leave_since = None;
                    if !self.revealed {
                        let t0 = *self.edge_since.get_or_insert(now);
                        if now.saturating_duration_since(t0) >= i.reveal_delay {
                            self.revealed = true;
                            self.edge_since = None;
                        }
                    }
                }
                Zone::Away => {
                    self.edge_since = None; // un contact interrompu ne compte pas
                    if self.revealed {
                        let t0 = *self.leave_since.get_or_insert(now);
                        if now.saturating_duration_since(t0) >= LEAVE_DELAY {
                            self.revealed = false;
                            self.leave_since = None;
                        }
                    }
                }
            }
        }
        self.target = if self.revealed { 1.0 } else { 0.0 };
        self.value += (self.target - self.value) * (1.0 - (-dt / TAU).exp());
        if (self.target - self.value).abs() < 0.003 {
            self.value = self.target;
        }
    }

    /// Prochain réveil nécessaire (délai de réapparition ou de masquage en cours).
    pub fn next_wake(&self, now: Instant, reveal_delay: Duration) -> Option<Duration> {
        let rem = |since: Option<Instant>, d: Duration| since.map(|t| d.saturating_sub(now.saturating_duration_since(t)) + Duration::from_millis(5));
        rem(self.edge_since, reveal_delay).or_else(|| rem(self.leave_since, LEAVE_DELAY))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DELAY: Duration = Duration::from_millis(150);

    struct Clock(Instant);
    impl Clock {
        fn step(&mut self, v: &mut Visibility, mode: HideMode, zone: Zone, overlaps: bool, force: bool, ms: u64) {
            for _ in 0..ms / 16 {
                self.0 += Duration::from_millis(16);
                v.update(self.0, 0.016, &Inputs { mode, reveal_delay: DELAY, overlaps_active_window: overlaps, zone, force_visible: force });
            }
        }
    }

    fn clock() -> (Visibility, Clock) {
        (Visibility::default(), Clock(Instant::now()))
    }

    #[test]
    fn always_visible_never_hides() {
        let (mut v, mut c) = clock();
        c.step(&mut v, HideMode::AlwaysVisible, Zone::Away, true, false, 2000);
        assert_eq!(v.value(), 1.0);
    }

    #[test]
    fn auto_hide_hides_after_the_cursor_leaves_and_reveals_after_the_delay() {
        let (mut v, mut c) = clock();
        c.step(&mut v, HideMode::AutoHide, Zone::Away, false, false, 160);
        assert!(v.value() > 0.9, "pas de masquage avant le délai de sortie");
        c.step(&mut v, HideMode::AutoHide, Zone::Away, false, false, 1000);
        assert_eq!(v.value(), 0.0);
        assert!(!v.is_revealed());
        c.step(&mut v, HideMode::AutoHide, Zone::Edge, false, false, 100);
        assert_eq!(v.value(), 0.0, "contact trop court (< délai)");
        c.step(&mut v, HideMode::AutoHide, Zone::Edge, false, false, 160);
        assert!(v.is_revealed());
        c.step(&mut v, HideMode::AutoHide, Zone::Dock, false, false, 500);
        assert_eq!(v.value(), 1.0);
    }

    #[test]
    fn interrupted_edge_contact_restarts_the_delay() {
        let (mut v, mut c) = clock();
        c.step(&mut v, HideMode::AutoHide, Zone::Away, false, false, 1200);
        c.step(&mut v, HideMode::AutoHide, Zone::Edge, false, false, 100);
        c.step(&mut v, HideMode::AutoHide, Zone::Away, false, false, 32);
        c.step(&mut v, HideMode::AutoHide, Zone::Edge, false, false, 100);
        assert!(!v.is_revealed());
    }

    #[test]
    fn intelligent_dodge_only_hides_when_a_window_overlaps() {
        let (mut v, mut c) = clock();
        c.step(&mut v, HideMode::IntelligentDodge, Zone::Away, false, false, 1000);
        assert_eq!(v.value(), 1.0);
        c.step(&mut v, HideMode::IntelligentDodge, Zone::Away, true, false, 1000);
        assert_eq!(v.value(), 0.0);
        c.step(&mut v, HideMode::IntelligentDodge, Zone::Away, false, false, 800);
        assert_eq!(v.value(), 1.0, "la fenêtre s'éloigne : le Dock revient seul");
        c.step(&mut v, HideMode::IntelligentDodge, Zone::Away, true, false, 1000);
        c.step(&mut v, HideMode::IntelligentDodge, Zone::Edge, true, false, 200);
        assert!(v.is_revealed(), "le contact avec le bord le révèle même sous une fenêtre");
    }

    #[test]
    fn open_menus_keep_the_dock_visible() {
        let (mut v, mut c) = clock();
        c.step(&mut v, HideMode::AutoHide, Zone::Away, false, true, 2000);
        assert_eq!(v.value(), 1.0);
    }
}
